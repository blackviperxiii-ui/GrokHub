//! The shell's scheduler (cross-platform Phase 3b). It fires the jobs in
//! `automations.json` while the window is open or in the tray, but only when
//! the cabin is not running: the cabin beats `scheduler-lease.json` from its
//! pulse, and the shell defers while that beat is fresh.
//!
//! A due job with a condition or event-stream wait
//! ([`nyx_core::automation_wait`]) is evaluated before a claim; a
//! non-match polls again soon with no model call. A due job gated by a check
//! command runs that command first; only a passing check is claimed and fired,
//! and the model gets what it printed ([`nyx_core::automation_check`]).
//! Under "only when it changes" an unchanged output waits with no model call,
//! and a "without AI" job's run is the output alone. Other due jobs are
//! claimed first (last run, count and next run saved), then run unattended
//! under your Approvals, as Run now does: Ask stays read-only, and anything
//! that would need an answer is skipped.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nyx_agent::check_decide::Decision;
use nyx_agent::ModelClient;
use nyx_core::automation_check::{check_step, CheckStep};
use nyx_core::automation_preflight::{check_failure, missing_command};
use nyx_core::automation_wait::{wait_prompt, wait_step, WaitStep};
use nyx_core::scheduler_lease::{
    headless_may_fire, keep_fresh, read_lease, shell_may_fire, write_lease, LeaseOwner, RunLock,
    SchedulerLease, LEASE_BEAT_MS,
};
use nyx_core::{Automation, LocalClock};
use serde::Serialize;

use crate::automations::{self, Clock, RunResult};

/// The event the UI hears when a scheduled run ends.
pub const RAN_EVENT: &str = "automations://ran";
/// The stop reason of a run that was the check's output alone ("without AI").
pub const SCRIPT_ONLY: &str = automations::SCRIPT_ONLY;
/// The stop reason of a run the decision step ended: the change didn't call
/// for action.
pub const DECIDED_NO: &str = "decided_no";
/// The stop reason when preflight blocked the job before a claim or model call.
pub const PREFLIGHT: &str = nyx_core::PREFLIGHT_STOP;
/// How often the scheduler looks for due jobs.
const TICK: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fired {
    pub id: String,
    pub name: String,
    pub result: RunResult,
}

impl Fired {
    /// Whether the run is worth a desktop notification. A check that found
    /// nothing to do is not: a watcher that polls every few minutes would
    /// raise one each time. Nor is a run you stopped.
    pub fn worth_a_notification(&self) -> bool {
        self.result.stop != DECIDED_NO && !self.result.stopped()
    }
}

/// Minutes east of UTC, from the window's clock. Until the window reports
/// (the app may start in the tray), the scheduler uses the OS clock instead.
static UTC_OFFSET: Mutex<Option<i32>> = Mutex::new(None);
/// The OS offset when the window last reported. A hidden window stops
/// reporting, so later changes in the OS offset carry the window's along.
static OS_AT_REPORT: Mutex<Option<i32>> = Mutex::new(None);

/// The window reports its wall clock at start and every few minutes while
/// it shows.
pub fn note_ui_clock(clock: Clock, now_ms: u64) {
    note_clock_at(clock, now_ms, os_offset());
}

fn note_clock_at(clock: Clock, now_ms: u64, os: i32) {
    let mut ui = UTC_OFFSET.lock().unwrap_or_else(|e| e.into_inner());
    *ui = Some(offset_of(clock, now_ms));
    *OS_AT_REPORT.lock().unwrap_or_else(|e| e.into_inner()) = Some(os);
}

/// Hour and minute alone leave a day open (22:00 local at 08:00 UTC is
/// UTC-10 or UTC+14), so the weekday picks the offset, in 15-minute steps.
fn offset_of(clock: Clock, now_ms: u64) -> i32 {
    let guess = nyx_core::pulse_writer::utc_offset_min(clock.hour, clock.minute, now_ms);
    [guess, guess - 1440, guess + 1440]
        .into_iter()
        .filter(|o| (-720..=840).contains(o))
        .find(|&o| local_clock(now_ms, o).weekday == clock.weekday % 7)
        .unwrap_or(guess)
}

/// The offset the window last reported, moved by however far the OS offset
/// has moved since (daylight saving, travel). `None` before it has reported.
pub fn utc_offset() -> Option<i32> {
    utc_offset_at(os_offset)
}

fn utc_offset_at(os: impl FnOnce() -> i32) -> Option<i32> {
    let ui = UTC_OFFSET.lock().unwrap_or_else(|e| e.into_inner());
    let reported = (*ui)?;
    let then = *OS_AT_REPORT.lock().unwrap_or_else(|e| e.into_inner());
    Some(then.map_or(reported, |then| reported + (os() - then)))
}

/// Hands the window's offset on to learning and Pulse when it changed since
/// `shared`. The window's own reports do this only while it shows.
fn share_offset(config_dir: &Path, shared: &mut Option<i32>, offset: Option<i32>) {
    let Some(offset) = offset else {
        return;
    };
    if *shared != Some(offset) {
        crate::situational::note_clock(offset);
        let _ = crate::pulse_feed::note_offset_min(config_dir, offset);
        *shared = Some(offset);
    }
}

/// Minutes east of UTC, from the OS time zone.
pub(crate) fn os_offset() -> i32 {
    chrono::Local::now().offset().local_minus_utc() / 60
}

/// The offset scheduled jobs run on: the window's once it reports, else the
/// OS time zone.
fn tick_offset() -> i32 {
    utc_offset().unwrap_or_else(os_offset)
}

/// The local wall clock at `now_ms` for a UTC offset. 1 Jan 1970 was a Thursday.
pub fn local_clock(now_ms: u64, offset_min: i32) -> LocalClock {
    LocalClock::at_offset(now_ms, offset_min)
}

/// One look for due jobs. With the lease, each due job is claimed and then
/// handed to `run`, one at a time, at most once per tick. The lease is checked
/// again before each claim, so a cabin that opens mid-tick takes over. Jobs
/// with a check command run that check first via `check`; a failing receipt
/// advances the next run without firing. `run` gets the job as saved, which
/// decides whose words the run goes on, and the words it asks: the job's,
/// or them with the lines its check printed or its wait found.
pub fn tick(
    config_dir: &Path,
    clock: &dyn Fn() -> LocalClock,
    pid: u32,
    run: &mut dyn FnMut(&Automation, &str) -> RunResult,
) -> Result<Vec<Fired>, String> {
    tick_with_check(config_dir, clock, pid, run, &mut |cmd| {
        nyx_core::run_night_check_command(cmd)
    })
}

/// `tick`, with a custom check-command runner (for tests). Nothing is
/// judged before a run.
pub fn tick_with_check(
    config_dir: &Path,
    clock: &dyn Fn() -> LocalClock,
    pid: u32,
    run: &mut dyn FnMut(&Automation, &str) -> RunResult,
    check: &mut dyn FnMut(&str) -> String,
) -> Result<Vec<Fired>, String> {
    tick_deciding(config_dir, clock, pid, run, check, &mut |_, _| None)
}

/// `tick_with_check`, with the decision step: for an "only when it changes"
/// job whose output changed, `decide(job, new lines)` is asked first. A no
/// ends the run with the reason and no agent turn; a yes runs the job with
/// only the lines the judge picked. `None` (the judge failed) runs the job
/// with every new line.
pub fn tick_deciding(
    config_dir: &Path,
    clock: &dyn Fn() -> LocalClock,
    pid: u32,
    run: &mut dyn FnMut(&Automation, &str) -> RunResult,
    check: &mut dyn FnMut(&str) -> String,
    decide: &mut dyn FnMut(&Automation, &str) -> Option<Decision>,
) -> Result<Vec<Fired>, String> {
    tick_as(
        LeaseOwner::Shell,
        config_dir,
        clock,
        pid,
        run,
        check,
        decide,
        &mut |_, _| None,
    )
}

/// `tick_deciding` for the lease `owner`: the open app as `Shell`, or the
/// headless run as `Headless`, which yields to an open app.
/// `preflight(job, script_only)` returns a block reason before claim/decide.
pub fn tick_as(
    owner: LeaseOwner,
    config_dir: &Path,
    clock: &dyn Fn() -> LocalClock,
    pid: u32,
    run: &mut dyn FnMut(&Automation, &str) -> RunResult,
    check: &mut dyn FnMut(&str) -> String,
    decide: &mut dyn FnMut(&Automation, &str) -> Option<Decision>,
    preflight: &mut dyn FnMut(&Automation, bool) -> Option<String>,
) -> Result<Vec<Fired>, String> {
    let may_fire = match owner {
        LeaseOwner::Headless => headless_may_fire,
        _ => shell_may_fire,
    };
    let mut fired = Vec::new();
    let mut seen = HashSet::new();
    let mut moved_back = false;
    loop {
        let now = clock();
        if !may_fire(read_lease(config_dir).as_ref(), pid, now.now_ms) {
            return Ok(fired);
        }
        let beat = SchedulerLease {
            owner,
            pid,
            beat_ms: now.now_ms,
        };
        write_lease(config_dir, &beat)?;
        // Late an hour because the clock went forward since its next run
        // was set: it runs at its slot instead.
        if !moved_back {
            automations::move_back_to_slots(config_dir, now)?;
            moved_back = true;
        }
        if crate::night::halted(config_dir, now.now_ms) {
            return Ok(fired);
        }
        // Condition / event-stream waits, then check-gated jobs: evaluate
        // before claiming a run. A non-match polls again with no model call.
        let mut step = None;
        // id, new_cursor, context
        let mut wait_ready: Option<(String, String, String)> = None;
        let Some(pending) = automations::next_due(config_dir, now, &seen)? else {
            return Ok(fired);
        };
        // Due an hour early because the clock went back since its next
        // run was set: it fires when its slot comes.
        if nyx_core::automation::due_before_its_slot(&pending, now) {
            seen.insert(pending.id);
            continue;
        }
        match wait_step(&pending.wait, config_dir) {
            WaitStep::Wait => {
                automations::settle_wait(config_dir, &pending.id, now)?;
                seen.insert(pending.id);
                continue;
            }
            WaitStep::Ready {
                context,
                new_cursor,
            } => {
                wait_ready = Some((pending.id.clone(), new_cursor, context));
            }
            WaitStep::None => {}
        }
        if let Some(cmd) = nyx_core::night_check_command(&pending.check_command) {
            let mut receipt = String::new();
            let mut refused = automations::check_command_block(config_dir, &pending, cmd);
            if refused.is_none() {
                receipt = check(cmd);
                refused = missing_command(&receipt).map(|b| b.line());
            }
            if let Some(why) = refused {
                automations::settle_preflight(config_dir, &pending.id, &why, now)?;
                seen.insert(pending.id.clone());
                fired.push(Fired {
                    id: pending.id,
                    name: pending.name,
                    result: RunResult {
                        text: String::new(),
                        error: why,
                        stop: PREFLIGHT.into(),
                        delivery: nyx_core::Delivery::NoDestination,
                    },
                });
                continue;
            }
            let next = check_step(&pending.gate, &receipt);
            if next.waits() {
                let why = check_failure(&receipt);
                automations::settle_skip(config_dir, &pending.id, now, why.as_deref())?;
                seen.insert(pending.id);
                continue;
            }
            step = Some((pending.id.clone(), next));
        }
        let script_only = matches!(
            step.as_ref().map(|(_, s)| s),
            Some(CheckStep::ScriptOnly { .. })
        );
        if let Some(why) = preflight(&pending, script_only) {
            automations::settle_preflight(config_dir, &pending.id, &why, now)?;
            seen.insert(pending.id.clone());
            fired.push(Fired {
                id: pending.id,
                name: pending.name,
                result: RunResult {
                    text: String::new(),
                    error: why,
                    stop: PREFLIGHT.into(),
                    delivery: nyx_core::Delivery::NoDestination,
                },
            });
            continue;
        }
        // Claim only the job whose wait and check just ran, with a fresh clock.
        let Some(job) = automations::claim_by_id(config_dir, clock(), &pending.id)? else {
            seen.insert(pending.id);
            continue;
        };
        // Held until the run settles, so no other process starts this job.
        let Some(_lock) = RunLock::take(config_dir, &job.id) else {
            seen.insert(job.id);
            continue;
        };
        seen.insert(job.id.clone());
        let step = step.filter(|(id, _)| *id == job.id).map(|(_, s)| s);
        let (wait_cursor, wait_context) = match wait_ready {
            Some((id, cursor, context)) if id == job.id => (Some(cursor), Some(context)),
            _ => (None, None),
        };
        let result = match automations::Running::claim(&job.id) {
            Ok(_held) => match &step {
                Some(CheckStep::ScriptOnly { output }) => RunResult::script_only(output),
                Some(CheckStep::Ask { shown, .. }) => {
                    let decision = if job.gate.on_change {
                        decide(&job, shown)
                    } else {
                        None
                    };
                    match decision {
                        Some(d) if !d.act => RunResult {
                            text: format!("Checked, nothing to do: {}", d.why),
                            error: String::new(),
                            stop: DECIDED_NO.into(),
                            delivery: nyx_core::Delivery::NoDestination,
                        },
                        d => {
                            let picked = d.map(|d| d.items.join("\n")).unwrap_or_default();
                            let shown = if picked.trim().is_empty() {
                                shown.as_str()
                            } else {
                                picked.as_str()
                            };
                            let mut instructions = nyx_core::automation_check::check_prompt(
                                &job.instructions,
                                &job.check_command,
                                shown,
                                job.gate.on_change,
                            );
                            if let Some(ctx) = &wait_context {
                                instructions = wait_prompt(&instructions, ctx);
                            }
                            run(&job, &instructions)
                        }
                    }
                }
                _ => {
                    if let Some(ctx) = &wait_context {
                        run(&job, &wait_prompt(&job.instructions, ctx))
                    } else {
                        run(&job, &job.instructions)
                    }
                }
            },
            // A Run now of it started after the claim; that run counts.
            Err(_) => continue,
        };
        // The output that ran is the next diff's base. A failed or stopped
        // model run keeps the old one, so the change is shown again next time.
        if let Some(CheckStep::ScriptOnly { output } | CheckStep::Ask { output, .. }) = &step {
            if result.finished() {
                let _ = automations::remember_check(config_dir, &job.id, output);
            }
        }
        if let Some(cursor) = wait_cursor {
            if result.finished() {
                let _ = automations::remember_wait_cursor(config_dir, &job.id, &cursor);
            }
        }
        // The job may have been removed while it ran.
        let _ = automations::settle_run(config_dir, &job.id, &result);
        fired.push(Fired {
            id: job.id,
            name: job.name,
            result,
        });
    }
}

/// What a scheduled run needs: the model client, model, work folder and gate
/// from the current settings, or why there is none (no API key).
pub type Route = (
    Arc<dyn ModelClient + Send + Sync>,
    String,
    PathBuf,
    crate::unattended::RunGate,
);

/// The background thread: a tick every 30 seconds, and once right after a
/// laptop wakes, since the sleep ends then. Missed slots fire once.
pub fn start(
    config_dir: PathBuf,
    route: impl Fn() -> Result<Route, String> + Send + 'static,
    emit: impl Fn(&Fired) + Send + 'static,
) {
    // KB-03: runs this shell left in Doing when it last quit are Interrupted.
    automations::interrupt_board_orphans(&config_dir);
    std::thread::spawn(move || {
        // Repairs a unit an older build left pointing into an AppImage mount.
        if cfg!(target_os = "linux") {
            let _ = crate::headless_service::installed();
        }
        let mut last_err: Option<String> = None;
        let mut shared = None;
        loop {
            std::thread::sleep(TICK);
            share_offset(&config_dir, &mut shared, utc_offset());
            match tick_live(LeaseOwner::Shell, &config_dir, tick_offset(), &route) {
                Ok(fired) => {
                    last_err = None;
                    for f in &fired {
                        emit(f);
                    }
                }
                Err(err) if last_err.as_deref() != Some(err.as_str()) => {
                    eprintln!("scheduler tick failed: {err}");
                    last_err = Some(err);
                }
                Err(_) => {}
            }
        }
    });
}

/// `grokhub-shell --automations`: the same ticks with no window, for when
/// the app is closed (a login service runs it). The local clock comes from
/// the OS, since there is no window to report it. An open app takes the
/// lease, and this waits until its beat goes stale. Never returns.
pub fn run_headless(
    config_dir: &Path,
    route: impl Fn() -> Result<Route, String>,
    report: impl Fn(&Fired),
) -> ! {
    let mut last_err: Option<String> = None;
    loop {
        match tick_headless(config_dir, &route) {
            Ok(fired) => {
                last_err = None;
                for f in &fired {
                    report(f);
                }
            }
            Err(err) if last_err.as_deref() != Some(err.as_str()) => {
                eprintln!("scheduler tick failed: {err}");
                last_err = Some(err);
            }
            Err(_) => {}
        }
        std::thread::sleep(TICK);
    }
}

/// One headless tick. This process outlives app sessions, so what the app
/// set up at its start is read again before each tick and each run.
fn tick_headless(
    config_dir: &Path,
    route: &dyn Fn() -> Result<Route, String>,
) -> Result<Vec<Fired>, String> {
    let lease = read_lease(config_dir);
    if headless_may_fire(lease.as_ref(), std::process::id(), nyx_core::now_ms()) {
        automations::interrupt_dead_runs(config_dir);
        set_up_headless(config_dir);
    } else {
        // The open app drives the Matter controller now.
        crate::home_matter::unregister();
        crate::bot_screen::release();
    }
    tick_live(LeaseOwner::Headless, config_dir, os_offset(), &|| {
        set_up_headless(config_dir);
        route()
    })
}

fn set_up_headless(config_dir: &Path) {
    let settings = crate::settings::load(config_dir);
    automations::apply_run_settings(&settings);
    crate::bot_screen::follow(config_dir, settings.bot_desktop);
    automations::wire_home_tools(config_dir);
}

/// One tick with the live route, the real check runner and the decision step.
fn tick_live(
    owner: LeaseOwner,
    config_dir: &Path,
    offset: i32,
    route: &dyn Fn() -> Result<Route, String>,
) -> Result<Vec<Fired>, String> {
    let _renewal = keep_fresh(config_dir, owner, Duration::from_millis(LEASE_BEAT_MS));
    let clock = || local_clock(nyx_core::now_ms(), offset);
    let mut run = |job: &Automation, asked: &str| match route() {
        Ok((client, model, workspace, gate)) => {
            automations::execute_asking(config_dir, job, asked, client, &model, workspace, gate)
        }
        Err(error) => RunResult {
            text: String::new(),
            error,
            stop: "error".into(),
            delivery: nyx_core::Delivery::NoDestination,
        },
    };
    // The decision step uses the same route as the run, with no tools.
    let mut decide = |job: &Automation, shown: &str| {
        let (client, model, _, _) = route().ok()?;
        let _config = nyx_agent::perm::ConfigGuard::set(config_dir);
        nyx_agent::check_decide::decide(
            client.as_ref(),
            &nyx_agent::CancelToken::new(),
            &model,
            &format!("shell-auto-{}-decide", job.id),
            &job.instructions,
            &job.check_command,
            shown,
        )
    };
    let mut preflight = |job: &Automation, script_only: bool| {
        live_preflight_block(config_dir, job, script_only, route)
    };
    let mut fired = tick_as(
        owner,
        config_dir,
        &clock,
        std::process::id(),
        &mut run,
        &mut |cmd| nyx_core::run_night_check_command(cmd),
        &mut decide,
        &mut preflight,
    )?;
    // Routines' timer and file triggers, under the same lease.
    // Catch-up sync suppresses routine triggers so a flood of applied items
    // does not fire automations mid-import.
    if !crate::hub_join::catchup_suppressing() {
        fired.extend(crate::routine_runs::tick(owner, config_dir, clock(), route));
    }
    Ok(fired)
}

/// Build a preflight block from the live route and configured connectors.
fn live_preflight_block(
    config_dir: &Path,
    job: &Automation,
    script_only: bool,
    route: &dyn Fn() -> Result<Route, String>,
) -> Option<String> {
    if !nyx_core::needs_model_route(&job.gate, script_only) {
        return None;
    }
    let (route_ready, route_error, workspace) = match route() {
        Ok((_, _, workspace, _)) => (true, String::new(), workspace),
        Err(e) => (false, e, config_dir.to_path_buf()),
    };
    let rows = crate::connectors::list(&workspace);
    let mut ready = Vec::new();
    let mut blocked = Vec::new();
    let mut configured = Vec::new();
    for row in &rows {
        configured.push(row.name.clone());
        match row.blocked() {
            Some(detail) => blocked.push((row.name.clone(), detail)),
            None => ready.push(row.name.clone()),
        }
    }
    let ctx = nyx_core::PreflightCtx {
        route_ready,
        route_error: &route_error,
        ready_connectors: &ready,
        blocked_connectors: &blocked,
        configured_connectors: &configured,
    };
    nyx_core::preflight(job, script_only, &ctx).map(|b| b.line())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_agent::{
        CancelToken, ClientError, FunctionCall, InputItem, ResponsesRequest, StreamEvent,
        TurnOutput,
    };
    use std::cell::RefCell;

    /// Friday 15 January 2027, 08:00 UTC.
    const FRI_8AM: u64 = 1_800_000_000_000;
    const HOUR: u64 = 3_600_000;
    const PID: u32 = 4242;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-sched-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn at(ms: u64) -> impl Fn() -> LocalClock {
        move || local_clock(ms, 0)
    }

    fn ok(text: &str) -> RunResult {
        RunResult {
            text: text.into(),
            error: String::new(),
            stop: "end_turn".into(),
            delivery: nyx_core::Delivery::Landed,
        }
    }

    /// A daily 9am job added at Friday 8am: next run Friday 9am.
    fn nine_am_job(name: &str) -> (PathBuf, String) {
        let dir = temp_dir(name);
        let list = automations::add(
            &dir,
            "every day at 9am summarize my inbox",
            local_clock(FRI_8AM, 0),
        )
        .expect("added");
        assert_eq!(list[0].next_run, Some(FRI_8AM + HOUR));
        (dir, list[0].id.clone())
    }

    #[test]
    fn the_clock_follows_the_window_offset() {
        let utc = local_clock(FRI_8AM, 0);
        assert_eq!((utc.weekday, utc.hour, utc.minute), (5, 8, 0));
        let hawaii = local_clock(FRI_8AM, -600);
        assert_eq!((hawaii.weekday, hawaii.hour, hawaii.minute), (4, 22, 0));
        let india = local_clock(FRI_8AM + 59_000, 330);
        assert_eq!((india.weekday, india.hour, india.minute), (5, 13, 30));
        note_ui_clock(
            Clock {
                weekday: 4,
                hour: 22,
                minute: 0,
            },
            FRI_8AM,
        );
        assert_eq!(utc_offset(), Some(-600));
        // The same 22:00 on Friday is a day ahead: UTC+14.
        let kiribati = Clock {
            weekday: 5,
            hour: 22,
            minute: 0,
        };
        assert_eq!(offset_of(kiribati, FRI_8AM), 840);
        let india = Clock {
            weekday: 5,
            hour: 13,
            minute: 30,
        };
        assert_eq!(offset_of(india, FRI_8AM), 330);
    }

    #[test]
    fn before_the_window_reports_jobs_run_on_the_os_clock() {
        let set = |offset| *UTC_OFFSET.lock().unwrap_or_else(|e| e.into_inner()) = offset;
        let before = utc_offset();
        set(None);
        let os = chrono::Local::now();
        let ticks = local_clock(os.timestamp_millis() as u64, tick_offset());
        assert_eq!(
            (ticks.hour, ticks.minute),
            (chrono::Timelike::hour(&os), chrono::Timelike::minute(&os))
        );

        // An offset no OS time zone has, so it can only be the window's.
        set(Some(-601));
        assert_eq!(tick_offset(), -601);
        set(before);
    }

    #[test]
    fn a_due_job_is_claimed_before_it_runs_and_fires_once() {
        let (dir, id) = nine_am_job("once");
        let nine = FRI_8AM + HOUR;
        let seen = RefCell::new(Vec::new());
        let mut run = |job: &Automation, _: &str| {
            let row = automations::load(&dir).expect("load")[0].clone();
            seen.borrow_mut()
                .push((job.id.clone(), row.run_count, row.last_run, row.next_run));
            ok("3 new mails.")
        };
        let fired = tick(&dir, &at(nine), PID, &mut run).expect("tick");
        assert_eq!(
            *seen.borrow(),
            vec![(id.clone(), 1, Some(nine), Some(nine + 24 * HOUR))]
        );
        assert_eq!(
            fired,
            vec![Fired {
                id: id.clone(),
                name: "summarize my inbox".into(),
                result: ok("3 new mails."),
            }]
        );

        // The next tick, 30 s on, finds nothing due.
        let fired = tick(&dir, &at(nine + 30_000), PID, &mut run).expect("second tick");
        assert_eq!(fired, Vec::new());
        assert_eq!(seen.borrow().len(), 1);
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.run_count, 1);
        assert_eq!(row.health.outcome, nyx_core::AutoOutcome::Ok);
        assert_eq!(
            read_lease(&dir),
            Some(SchedulerLease {
                owner: LeaseOwner::Shell,
                pid: PID,
                beat_ms: nine + 30_000,
            })
        );
    }

    #[test]
    fn a_fresh_cabin_lease_holds_every_job() {
        let (dir, _id) = nine_am_job("cabin");
        let nine = FRI_8AM + HOUR;
        let cabin = SchedulerLease {
            owner: LeaseOwner::Cabin,
            pid: 7,
            beat_ms: nine - 60_000,
        };
        write_lease(&dir, &cabin).expect("lease");
        let before = std::fs::read_to_string(automations::path(&dir)).expect("before");
        let mut calls = 0;
        let fired = tick(&dir, &at(nine), PID, &mut |_, _| {
            calls += 1;
            ok("")
        })
        .expect("tick");
        assert_eq!((fired, calls), (Vec::new(), 0));
        assert_eq!(
            std::fs::read_to_string(automations::path(&dir)).expect("after"),
            before
        );
        assert_eq!(read_lease(&dir), Some(cabin));

        // Another shell process's fresh lease holds them too.
        let other = SchedulerLease {
            owner: LeaseOwner::Shell,
            pid: PID + 1,
            beat_ms: nine,
        };
        write_lease(&dir, &other).expect("other");
        assert_eq!(
            tick(&dir, &at(nine), PID, &mut |_, _| ok("")).expect("tick"),
            Vec::new()
        );
    }

    #[test]
    fn a_stale_cabin_lease_lets_the_shell_fire() {
        let (dir, id) = nine_am_job("stale");
        let nine = FRI_8AM + HOUR;
        write_lease(
            &dir,
            &SchedulerLease {
                owner: LeaseOwner::Cabin,
                pid: 7,
                beat_ms: nine - 90_000,
            },
        )
        .expect("lease");
        let fired = tick(&dir, &at(nine), PID, &mut |_, _| ok("done")).expect("tick");
        assert_eq!(
            fired.iter().map(|f| f.id.clone()).collect::<Vec<_>>(),
            vec![id]
        );
        assert_eq!(
            read_lease(&dir).map(|l| (l.owner, l.pid)),
            Some((LeaseOwner::Shell, PID))
        );
    }

    #[test]
    fn missed_slots_after_a_sleep_fire_once() {
        let (dir, _id) = nine_am_job("sleep");
        // Asleep from Friday 8am to Monday 11am: three 9am slots went by.
        let monday_11 = FRI_8AM + (3 * 24 + 3) * HOUR;
        let mut calls = 0;
        tick(&dir, &at(monday_11), PID, &mut |_, _| {
            calls += 1;
            ok("")
        })
        .expect("tick");
        assert_eq!(calls, 1);
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.run_count, 1);
        // Tuesday 9am, the next slot to come.
        assert_eq!(row.next_run, Some(monday_11 + 22 * HOUR));
    }

    #[test]
    fn a_failing_check_command_skips_without_firing() {
        let dir = temp_dir("check-skip");
        let nine = FRI_8AM + HOUR;
        std::fs::write(
            automations::path(&dir),
            format!(
                r#"[{{"id":"auto-gated","name":"tidy","schedule":"daily","time":"09:00","instructions":"tidy downloads","checkCommand":"git status --porcelain","enabled":true,"nextRun":{nine}}}]"#
            ),
        )
        .expect("seed");
        let mut runs = 0;
        let fired = tick_with_check(
            &dir,
            &at(nine),
            PID,
            &mut |_, _| {
                runs += 1;
                ok("should not run")
            },
            &mut |_cmd| "$ git status --porcelain\nexit 0 · 3ms\n".into(),
        )
        .expect("tick");
        assert_eq!(fired, Vec::new());
        assert_eq!(runs, 0);
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.run_count, 0);
        assert!(row.next_run.unwrap() > nine);
    }

    #[test]
    fn a_passing_check_command_lets_the_shell_fire() {
        let dir = temp_dir("check-pass");
        let nine = FRI_8AM + HOUR;
        std::fs::write(
            automations::path(&dir),
            format!(
                r#"[{{"id":"auto-gated","name":"tidy","schedule":"daily","time":"09:00","instructions":"tidy downloads","checkCommand":"git status --porcelain","enabled":true,"nextRun":{nine}}}]"#
            ),
        )
        .expect("seed");
        let mut checks = Vec::new();
        let fired = tick_with_check(
            &dir,
            &at(nine),
            PID,
            &mut |_, _| ok("cleaned"),
            &mut |cmd| {
                checks.push(cmd.to_string());
                "$ git status --porcelain\nexit 0 · 3ms\n M downloads\n".into()
            },
        )
        .expect("tick");
        assert_eq!(checks, vec!["git status --porcelain".to_string()]);
        assert_eq!(
            fired.iter().map(|f| f.id.clone()).collect::<Vec<_>>(),
            vec!["auto-gated".to_string()]
        );
        assert_eq!(fired[0].result.text, "cleaned");
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.run_count, 1);
    }

    #[test]
    fn a_condition_wait_skips_without_firing_until_true() {
        let dir = temp_dir("wait-cond");
        let nine = FRI_8AM + HOUR;
        let marker = dir.join("ready.flag");
        let source = format!("file:{}", marker.display());
        let seed = serde_json::json!([{
            "id": "auto-wait",
            "name": "when ready",
            "schedule": "daily",
            "time": "09:00",
            "instructions": "go",
            "enabled": true,
            "nextRun": nine,
            "wait": { "kind": "condition", "source": source },
        }]);
        std::fs::write(automations::path(&dir), seed.to_string()).expect("seed");
        let mut runs = 0;
        let fired = tick(&dir, &at(nine), PID, &mut |_, _| {
            runs += 1;
            ok("should not")
        })
        .expect("tick");
        assert_eq!(fired, Vec::new());
        assert_eq!(runs, 0);
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.run_count, 0);
        assert_eq!(
            row.next_run,
            Some(nine + nyx_core::WAIT_POLL_MS),
            "wait polls again soon"
        );

        std::fs::write(&marker, b"1").expect("marker");
        let later = nine + nyx_core::WAIT_POLL_MS;
        let fired = tick(&dir, &at(later), PID, &mut |_, asked| {
            runs += 1;
            assert!(asked.contains("Saved condition"), "{asked}");
            ok("ran")
        })
        .expect("tick ready");
        assert_eq!(runs, 1);
        assert_eq!(fired.len(), 1);
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.run_count, 1);
        assert_eq!(row.lifecycle.run, nyx_core::LifePhase::Ok);
        assert_eq!(row.lifecycle.delivery, nyx_core::LifePhase::Ok);
        assert_eq!(row.lifecycle.completion, nyx_core::LifePhase::Ok);
    }

    #[test]
    fn an_event_stream_wait_fires_on_new_match_and_advances_cursor() {
        let dir = temp_dir("wait-stream");
        let nine = FRI_8AM + HOUR;
        std::fs::write(
            automations::path(&dir),
            format!(
                r#"[{{"id":"auto-stream","name":"disk watch","schedule":"daily","time":"09:00","instructions":"alert me","enabled":true,"nextRun":{nine},"wait":{{"kind":"event_stream","source":"disk","matchText":"alert"}}}}]"#
            ),
        )
        .expect("seed");
        let mut runs = 0;
        let fired = tick(&dir, &at(nine), PID, &mut |_, _| {
            runs += 1;
            ok("no")
        })
        .expect("empty stream");
        assert_eq!(fired, Vec::new());
        assert_eq!(runs, 0);

        nyx_core::append_stream_event(&dir, "disk", "e1", "disk alert now").expect("event");
        let later = nine + nyx_core::WAIT_POLL_MS;
        let fired = tick(&dir, &at(later), PID, &mut |_, asked| {
            runs += 1;
            assert!(asked.contains("disk alert now"));
            ok("noted")
        })
        .expect("match");
        assert_eq!(runs, 1);
        assert_eq!(fired.len(), 1);
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.wait.cursor, "e1");
        assert_eq!(row.run_count, 1);

        // Same event must not fire again.
        let again = later + nyx_core::WAIT_POLL_MS;
        // Make it due again via the on-disk row (cursor already e1).
        let mut list = automations::load(&dir).expect("load");
        list[0].next_run = Some(again);
        std::fs::write(
            automations::path(&dir),
            serde_json::to_string(&list).expect("json"),
        )
        .expect("rewrite");
        let fired = tick(&dir, &at(again), PID, &mut |_, _| {
            runs += 1;
            ok("again")
        })
        .expect("no rematch");
        assert_eq!(fired, Vec::new());
        assert_eq!(runs, 1);
    }

    #[test]
    fn a_failed_run_marks_the_row() {
        let (dir, _id) = nine_am_job("fail");
        let fired = tick(&dir, &at(FRI_8AM + HOUR), PID, &mut |_, _| RunResult {
            text: String::new(),
            error: "Add an xAI API key in Settings first.".into(),
            stop: "error".into(),
            delivery: nyx_core::Delivery::NoDestination,
        })
        .expect("tick");
        assert_eq!(fired.len(), 1);
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(
            nyx_core::automation_health_line(row).as_deref(),
            Some("Last run failed — Add an xAI API key in Settings first.")
        );
        assert_eq!(row.run_count, 1);
    }

    const REFUSED: &str = "read-only in this phase: `write` is not available. \
         Use read_file, list_dir, grep, glob, web search or a read-only connector tool.";

    /// Asks to write a file, then answers with text.
    struct WantsToWrite {
        requests: Mutex<Vec<ResponsesRequest>>,
    }

    impl ModelClient for WantsToWrite {
        fn stream(
            &self,
            req: &ResponsesRequest,
            _cancel: &CancelToken,
            sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            let mut requests = self.requests.lock().expect("requests");
            requests.push(req.clone());
            if requests.len() == 1 {
                return Ok(TurnOutput {
                    calls: vec![FunctionCall {
                        call_id: "w".into(),
                        name: "write".into(),
                        arguments: r#"{"path":"out.txt","content":"x"}"#.into(),
                    }],
                    ..TurnOutput::default()
                });
            }
            sink(StreamEvent::TextDelta("Could not write.".into()));
            Ok(TurnOutput {
                text: "Could not write.".into(),
                ..TurnOutput::default()
            })
        }
    }

    #[test]
    fn a_scheduled_run_cannot_write_even_with_an_allow_rule() {
        let (dir, _id) = nine_am_job("write");
        std::fs::write(
            dir.join("permission-rules.json"),
            r#"{"allow":["Edit(**)","Write(**)"]}"#,
        )
        .expect("rules");
        let workspace = temp_dir("write-ws");
        let client = Arc::new(WantsToWrite {
            requests: Mutex::new(Vec::new()),
        });
        let fired = tick(&dir, &at(FRI_8AM + HOUR), PID, &mut |job, _| {
            // A read-only run (as a resumed `ask` card is) writes nothing.
            let ask = crate::unattended::RunGate::BACKGROUND;
            automations::execute(
                &dir,
                job,
                client.clone(),
                "grok-4.7",
                workspace.clone(),
                ask,
            )
        })
        .expect("tick");
        assert!(!workspace.join("out.txt").exists());
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].result.stop, "end_turn");
        assert!(
            fired[0].result.text.contains("Could not write."),
            "{}",
            fired[0].result.text
        );
        let requests = client.requests.lock().expect("requests");
        let refusal = requests[1].input.iter().find_map(|item| match item {
            InputItem::FunctionCallOutput { output, .. } => Some(output.clone()),
            _ => None,
        });
        assert_eq!(refusal.as_deref(), Some(REFUSED));
    }

    const DAY: u64 = 24 * HOUR;

    fn gated_job(name: &str, gate: &str) -> (PathBuf, u64) {
        let dir = temp_dir(name);
        let nine = FRI_8AM + HOUR;
        std::fs::write(
            automations::path(&dir),
            format!(
                r#"[{{"id":"auto-disk","name":"disk","schedule":"daily","time":"09:00","instructions":"Tell me if a disk is nearly full.","checkCommand":"df -h","gate":{gate},"enabled":true,"nextRun":{nine}}}]"#
            ),
        )
        .expect("seed");
        (dir, nine)
    }

    fn receipt(lines: &str) -> String {
        format!("$ df -h\nexit 0 · 4ms\n{lines}\n")
    }

    #[test]
    fn only_when_it_changes_wakes_the_model_with_the_new_lines_and_not_again_for_the_same() {
        let (dir, nine) = gated_job("on-change", r#"{"onChange":true}"#);
        let mut asks = Vec::new();
        let mut run = |_: &Automation, asked: &str| {
            asks.push(asked.to_string());
            ok("noted")
        };
        let first = tick_with_check(&dir, &at(nine), PID, &mut run, &mut |_| {
            receipt("/dev/sda1 80%\n/dev/sdb1 12%")
        })
        .expect("tick");
        assert_eq!(first.len(), 1);
        let same = tick_with_check(&dir, &at(nine + DAY), PID, &mut run, &mut |_| {
            receipt("/dev/sda1 80%\n/dev/sdb1 12%")
        })
        .expect("tick");
        assert_eq!(same, Vec::new());
        let moved = tick_with_check(&dir, &at(nine + 2 * DAY), PID, &mut run, &mut |_| {
            receipt("/dev/sda1 91%\n/dev/sdb1 12%")
        })
        .expect("tick");
        assert_eq!(moved.len(), 1);
        assert_eq!(
            asks,
            vec![
                "Tell me if a disk is nearly full.\n\nThe check command `df -h` printed these new lines since the last run:\n```\n/dev/sda1 80%\n/dev/sdb1 12%\n```".to_string(),
                "Tell me if a disk is nearly full.\n\nThe check command `df -h` printed these new lines since the last run:\n```\n/dev/sda1 91%\n```".to_string(),
            ]
        );
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.run_count, 2);
        assert_eq!(row.gate.last_output, "/dev/sda1 91%\n/dev/sdb1 12%");
        assert!(row.gate.on_change);
    }

    #[test]
    fn a_failed_model_run_keeps_the_old_output_so_the_change_shows_again() {
        let (dir, nine) = gated_job("on-change-fail", r#"{"onChange":true}"#);
        let mut run = |_: &Automation, _: &str| RunResult {
            text: String::new(),
            error: "busy".into(),
            stop: "error".into(),
            delivery: nyx_core::Delivery::NoDestination,
        };
        tick_with_check(&dir, &at(nine), PID, &mut run, &mut |_| {
            receipt("/dev/sda1 91%")
        })
        .expect("tick");
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.gate.last_output, "");
        assert_eq!(row.gate.last_hash, "");
    }

    #[test]
    fn a_without_ai_job_records_the_output_and_wakes_no_model() {
        let (dir, nine) = gated_job("no-agent", r#"{"noAgent":true}"#);
        let mut runs = 0;
        let fired = tick_with_check(
            &dir,
            &at(nine),
            PID,
            &mut |_, _| {
                runs += 1;
                ok("should not run")
            },
            &mut |_| receipt("backed up 3 files"),
        )
        .expect("tick");
        assert_eq!(runs, 0);
        assert_eq!(
            fired,
            vec![Fired {
                id: "auto-disk".into(),
                name: "disk".into(),
                result: RunResult {
                    text: "backed up 3 files".into(),
                    error: String::new(),
                    stop: SCRIPT_ONLY.into(),
                    delivery: nyx_core::Delivery::NoDestination,
                },
            }]
        );
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.run_count, 1);
        assert_eq!(row.health.outcome, nyx_core::AutoOutcome::Ok);
        assert_eq!(row.gate.last_output, "backed up 3 files");
        assert_eq!(row.lifecycle.delivery, nyx_core::LifePhase::None);
        assert_eq!(row.lifecycle.completion, nyx_core::LifePhase::Ok);
    }

    #[test]
    fn the_decision_step_ends_a_no_with_its_reason_and_runs_a_yes_on_the_picked_lines() {
        let (dir, nine) = gated_job("decide", r#"{"onChange":true}"#);
        let mut asks = Vec::new();
        let mut judged = Vec::new();
        let mut answers = vec![
            Some(Decision {
                act: true,
                why: "sda1 is nearly full.".into(),
                items: vec!["/dev/sda1 91%".into()],
            }),
            Some(Decision {
                act: false,
                why: "Every disk has room.".into(),
                items: Vec::new(),
            }),
        ]
        .into_iter();
        let mut run = |_: &Automation, asked: &str| {
            asks.push(asked.to_string());
            ok("warned")
        };
        let mut decide = |job: &Automation, shown: &str| {
            judged.push((job.id.clone(), shown.to_string()));
            answers.next().flatten()
        };
        let yes = tick_deciding(
            &dir,
            &at(nine),
            PID,
            &mut run,
            &mut |_| receipt("/dev/sda1 91%\n/dev/sdb1 12%"),
            &mut decide,
        )
        .expect("tick");
        assert_eq!(yes[0].result.text, "warned");
        assert!(yes[0].worth_a_notification());
        let no = tick_deciding(
            &dir,
            &at(nine + DAY),
            PID,
            &mut run,
            &mut |_| receipt("/dev/sda1 91%\n/dev/sdb1 13%"),
            &mut decide,
        )
        .expect("tick");
        assert_eq!(
            no[0].result,
            RunResult {
                text: "Checked, nothing to do: Every disk has room.".into(),
                error: String::new(),
                stop: DECIDED_NO.into(),
                delivery: nyx_core::Delivery::NoDestination,
            }
        );
        assert!(!no[0].worth_a_notification());
        assert_eq!(
            judged,
            vec![
                (
                    "auto-disk".to_string(),
                    "/dev/sda1 91%\n/dev/sdb1 12%".to_string()
                ),
                ("auto-disk".to_string(), "/dev/sdb1 13%".to_string()),
            ]
        );
        assert_eq!(
            asks,
            vec!["Tell me if a disk is nearly full.\n\nThe check command `df -h` printed these new lines since the last run:\n```\n/dev/sda1 91%\n```".to_string()]
        );
        // A judged no still moves the diff base, so the same lines aren't judged again.
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.gate.last_output, "/dev/sda1 91%\n/dev/sdb1 13%");
        assert_eq!(row.health.outcome, nyx_core::AutoOutcome::Ok);
    }

    #[test]
    fn a_failed_judge_runs_the_job_on_every_new_line_and_a_plain_check_is_never_judged() {
        let (dir, nine) = gated_job("judge-down", r#"{"onChange":true}"#);
        let mut asks = Vec::new();
        let fired = tick_deciding(
            &dir,
            &at(nine),
            PID,
            &mut |_, asked| {
                asks.push(asked.to_string());
                ok("ran")
            },
            &mut |_| receipt("/dev/sda1 91%"),
            &mut |_, _| None,
        )
        .expect("tick");
        assert_eq!(fired[0].result.text, "ran");
        assert!(asks[0].ends_with("```\n/dev/sda1 91%\n```"), "{}", asks[0]);
        let (plain, nine) = gated_job("plain", "{}");
        let mut judged = 0;
        tick_deciding(
            &plain,
            &at(nine),
            PID,
            &mut |_, _| ok("ran"),
            &mut |_| receipt("/dev/sda1 91%"),
            &mut |_, _| {
                judged += 1;
                None
            },
        )
        .expect("tick");
        assert_eq!(judged, 0);
    }

    /// Says "noted" and keeps what it was asked.
    #[derive(Default)]
    struct Notes {
        requests: Mutex<Vec<ResponsesRequest>>,
    }

    impl ModelClient for Notes {
        fn stream(
            &self,
            req: &ResponsesRequest,
            _cancel: &CancelToken,
            sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            self.requests.lock().expect("requests").push(req.clone());
            sink(StreamEvent::TextDelta("noted".into()));
            Ok(TurnOutput {
                text: "noted".into(),
                ..TurnOutput::default()
            })
        }
    }

    /// A job a paired browser wrote runs without the desktop, and once the
    /// person saves its words again here, with it, also when its run asks
    /// them with its check's or its wait's lines added: the run is the saved
    /// job's, whatever lines it adds. A check command the browser's words
    /// set is the browser's until the person's words say it.
    #[test]
    fn a_saved_job_runs_as_saved_with_its_checks_or_its_waits_lines() {
        use automations::RunOrigin;
        let on = crate::unattended::RunGate::scheduled(nyx_agent::PermMode::Always, true, None);
        let clock = local_clock(FRI_8AM, 0);
        let words = "every day at 9am Tell me if a disk is nearly full.";
        // What each run was asked, and whether its model was given the
        // desktop.
        let runs = |dir: &Path, at_ms: u64, check: &mut dyn FnMut(&str) -> String| {
            let mut seen = Vec::new();
            let mut run = |job: &Automation, asked: &str| {
                let model = Arc::new(Notes::default());
                let ws = temp_dir("saved-ws");
                let ran = automations::execute_asking(dir, job, asked, model.clone(), "m", ws, on);
                let input = format!("{:?}", model.requests.lock().expect("requests")[0].input);
                // The run's prompt ends with what it was asked.
                let tail = format!("{asked:?}");
                assert!(input.contains(&tail[1..]), "{input}");
                let desktop = input.contains(nyx_core::cabin_rules::DESKTOP_CABIN_LINE);
                seen.push((asked.to_string(), desktop));
                ran
            };
            tick_with_check(dir, &at(at_ms), PID, &mut run, check).expect("tick");
            seen
        };

        let blocked = |dir: &Path, at_ms: u64| {
            let fired = tick_with_check(
                dir,
                &at(at_ms),
                PID,
                &mut |_, _| panic!("browser-origin job must not invoke the model"),
                &mut |_| panic!("browser-origin check must not run"),
            )
            .expect("tick");
            assert_eq!(fired.len(), 1);
            assert_eq!(fired[0].result.stop, PREFLIGHT);
            assert!(fired[0].result.error.contains("paired browser"));
        };

        let (dir, nine) = gated_job("saved-check", "{}");
        let checked = "every day at 9am check `df -h` and tell me if a disk is nearly full.";
        let asked = |words: &str| {
            format!("{words}\n\nThe check command `df -h` printed this:\n```\n/dev/sda1 91%\n```")
        };
        let mut df = |_: &str| receipt("/dev/sda1 91%");
        // The browser rewrites the words of a job made here and leaves its
        // check; the person saves the words again.
        automations::edit_by(&dir, "auto-disk", words, clock, RunOrigin::Browser).expect("web");
        blocked(&dir, nine);
        automations::edit(&dir, "auto-disk", words, clock).expect("saved here");
        assert_eq!(runs(&dir, nine + DAY, &mut df), [(asked(words), true)]);
        // The browser's words set the check; the person's must say it.
        automations::edit_by(&dir, "auto-disk", checked, clock, RunOrigin::Browser).expect("web");
        blocked(&dir, nine + 2 * DAY);
        automations::edit(&dir, "auto-disk", words, clock).expect("check unsaid here");
        blocked(&dir, nine + 3 * DAY);
        automations::edit(&dir, "auto-disk", checked, clock).expect("check said here");
        assert_eq!(
            runs(&dir, nine + 4 * DAY, &mut df),
            [(asked(checked), true)]
        );

        let dir = temp_dir("saved-wait");
        let marker = dir.join("ready.flag");
        std::fs::write(&marker, b"1").expect("marker");
        let source = format!("file:{}", marker.display());
        let seed = serde_json::json!([{
            "id": "auto-wait",
            "name": "disk",
            "schedule": "daily",
            "time": "09:00",
            "instructions": "Tell me if a disk is nearly full.",
            "enabled": true,
            "nextRun": nine,
            "wait": { "kind": "condition", "source": source },
        }]);
        std::fs::write(automations::path(&dir), seed.to_string()).expect("seed");
        automations::edit_by(&dir, "auto-wait", words, clock, RunOrigin::Browser).expect("web");
        let asked = format!("{words}\n\nSaved condition `{source}` is true.");
        let mut no_check = |_: &str| String::new();
        assert_eq!(runs(&dir, nine, &mut no_check), [(asked.clone(), false)]);
        automations::edit(&dir, "auto-wait", words, clock).expect("saved here");
        assert_eq!(runs(&dir, nine + DAY, &mut no_check), [(asked, true)]);
    }

    #[test]
    fn a_headless_tick_yields_to_an_open_app_and_the_app_takes_over_from_it() {
        let (dir, _id) = nine_am_job("headless");
        let nine = FRI_8AM + HOUR;
        let app = SchedulerLease {
            owner: LeaseOwner::Shell,
            pid: PID,
            beat_ms: nine - 10_000,
        };
        write_lease(&dir, &app).expect("app beat");
        let mut runs = 0;
        let fired = tick_as(
            LeaseOwner::Headless,
            &dir,
            &at(nine),
            PID + 1,
            &mut |_, _| {
                runs += 1;
                ok("headless ran")
            },
            &mut |_| String::new(),
            &mut |_, _| None,
            &mut |_, _| None,
        )
        .expect("tick");
        assert_eq!((fired.len(), runs), (0, 0));
        // The app's beat goes stale: the headless run fires and beats as headless.
        let fired = tick_as(
            LeaseOwner::Headless,
            &dir,
            &at(nine + 90_000),
            PID + 1,
            &mut |_, _| ok("headless ran"),
            &mut |_| String::new(),
            &mut |_, _| None,
            &mut |_, _| None,
        )
        .expect("tick");
        assert_eq!(fired.len(), 1);
        assert_eq!(
            read_lease(&dir),
            Some(SchedulerLease {
                owner: LeaseOwner::Headless,
                pid: PID + 1,
                beat_ms: nine + 90_000,
            })
        );
        // An app that opens now is not held off by the headless beat.
        tick(&dir, &at(nine + 100_000), PID, &mut |_, _| ok("app ran")).expect("tick");
        assert_eq!(read_lease(&dir).map(|l| l.owner), Some(LeaseOwner::Shell));
    }

    #[test]
    fn preflight_blocks_before_claim_and_decide() {
        let (dir, _id) = nine_am_job("preflight");
        let nine = FRI_8AM + HOUR;
        let mut runs = 0;
        let mut decides = 0;
        let fired = tick_as(
            LeaseOwner::Shell,
            &dir,
            &at(nine),
            PID,
            &mut |_, _| {
                runs += 1;
                ok("should not run")
            },
            &mut |_| String::new(),
            &mut |_, _| {
                decides += 1;
                None
            },
            &mut |_, _| Some("Preflight: Sign in with Grok or add an API key.".into()),
        )
        .expect("tick");
        assert_eq!(runs, 0);
        assert_eq!(decides, 0);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].result.stop, PREFLIGHT);
        assert!(fired[0].result.error.contains("Sign in with Grok"));
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.run_count, 0);
        assert!(
            nyx_core::automation_health_line(row)
                .unwrap()
                .contains("Preflight"),
            "{:?}",
            row.health
        );
        assert!(row.next_run.unwrap() > nine);
    }

    /// A Run now that takes one gated job while its check runs leaves the
    /// other gated job to its own check: it never runs unchecked.
    #[test]
    fn a_run_now_during_a_check_leaves_the_other_job_to_its_own_check() {
        let dir = temp_dir("race");
        let nine = FRI_8AM + HOUR;
        let row = |id: &str, cmd: &str| {
            format!(
                r#"{{"id":"{id}","name":"{id}","schedule":"daily","time":"09:00","instructions":"Report on {id}.","checkCommand":"{cmd}","enabled":true,"nextRun":{nine}}}"#
            )
        };
        std::fs::write(
            automations::path(&dir),
            format!(
                "[{},{}]",
                row("race-a", "check-a"),
                row("race-b", "check-b")
            ),
        )
        .expect("seed");
        let held = RefCell::new(None);
        let checks = RefCell::new(Vec::new());
        let mut asked = Vec::new();
        let fired = tick_with_check(
            &dir,
            &at(nine),
            PID,
            &mut |job, words| {
                asked.push((job.id.clone(), words.to_string()));
                ok("done")
            },
            &mut |cmd| {
                checks.borrow_mut().push(cmd.to_string());
                if cmd == "check-a" {
                    // A Run now of race-a starts while its check runs.
                    *held.borrow_mut() = automations::Running::claim("race-a").ok();
                }
                format!("$ {cmd}\nexit 0 · 4ms\n{cmd} is fine\n")
            },
        )
        .expect("tick");
        assert_eq!(
            checks.into_inner(),
            vec!["check-a".to_string(), "check-b".to_string()]
        );
        assert_eq!(
            fired.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
            vec!["race-b"]
        );
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].0, "race-b");
        assert!(asked[0].1.contains("check-b is fine"), "{}", asked[0].1);
        drop(held);
    }

    /// Sunday 7 November 2027, 02:00 UTC: Saturday 21:00 in US Central
    /// daylight time (UTC-5). Clocks go back to UTC-6 at 02:00 local.
    const SAT_9PM_CDT: u64 = 1_825_552_800_000;

    #[test]
    fn a_daily_9am_job_fires_at_9am_on_the_day_daylight_saving_ends() {
        let dir = temp_dir("dst");
        let list = automations::add(
            &dir,
            "every day at 9am summarize my inbox",
            local_clock(SAT_9PM_CDT, -300),
        )
        .expect("added");
        let nine_cdt = SAT_9PM_CDT + 12 * HOUR;
        assert_eq!(list[0].next_run, Some(nine_cdt));
        let mut asked = Vec::new();
        let mut run = |_: &Automation, words: &str| {
            asked.push(words.to_string());
            ok("done")
        };
        // 14:00 UTC reads 08:00 on the window's clock once it is UTC-6.
        let cst = |ms: u64| move || local_clock(ms, -360);
        let early = tick(&dir, &cst(nine_cdt), PID, &mut run).expect("tick");
        assert_eq!(early, Vec::new());
        let half = tick(&dir, &cst(nine_cdt + HOUR / 2), PID, &mut run).expect("tick");
        assert_eq!(half, Vec::new());
        let nine = tick(&dir, &cst(nine_cdt + HOUR), PID, &mut run).expect("tick");
        assert_eq!(nine.len(), 1);
        assert_eq!(
            asked,
            vec!["every day at 9am summarize my inbox".to_string()]
        );
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.next_run, Some(nine_cdt + HOUR + 24 * HOUR));
    }

    /// Sunday 14 March 2027, 03:00 UTC: Saturday 21:00 in US Central
    /// standard time (UTC-6). Clocks go forward to UTC-5 at 02:00 local.
    const SAT_9PM_CST: u64 = 1_804_993_200_000;

    #[test]
    fn a_daily_9am_job_fires_at_9am_on_the_day_daylight_saving_starts() {
        let dir = temp_dir("dst-start");
        let list = automations::add(
            &dir,
            "every day at 9am summarize my inbox",
            local_clock(SAT_9PM_CST, -360),
        )
        .expect("added");
        let nine_cst = SAT_9PM_CST + 12 * HOUR;
        assert_eq!(list[0].next_run, Some(nine_cst));
        let mut asked = 0;
        let mut run = |_: &Automation, _: &str| {
            asked += 1;
            ok("done")
        };
        // 14:00 UTC reads 09:00 on the window's clock once it is UTC-5.
        let cdt = |ms: u64| move || local_clock(ms, -300);
        let nine_cdt = nine_cst - HOUR;
        let early = tick(&dir, &cdt(nine_cdt - HOUR / 2), PID, &mut run).expect("tick");
        assert_eq!(early, Vec::new());
        let nine = tick(&dir, &cdt(nine_cdt), PID, &mut run).expect("tick");
        assert_eq!(nine.len(), 1);
        let ten = tick(&dir, &cdt(nine_cst), PID, &mut run).expect("tick");
        assert_eq!(ten, Vec::new());
        assert_eq!(asked, 1);
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.next_run, Some(nine_cdt + 24 * HOUR));
    }

    #[test]
    fn hard_class_check_command_is_refused_unattended() {
        let dir = temp_dir("check-hard");
        let nine = FRI_8AM + HOUR;
        std::fs::write(
            automations::path(&dir),
            format!(
                r#"[{{"id":"auto-hard","name":"hard-check","schedule":"daily","time":"09:00","instructions":"Report.","checkCommand":"rm -rf /tmp/example-dir","enabled":true,"nextRun":{nine}}}]"#
            ),
        )
        .expect("seed");
        let mut checks = 0;
        let mut runs = 0;
        let fired = tick_with_check(
            &dir,
            &at(nine),
            PID,
            &mut |_, _| {
                runs += 1;
                ok("should not run")
            },
            &mut |_| {
                checks += 1;
                "$ rm\nexit 0 · 1ms\nok\n".into()
            },
        )
        .expect("tick");
        assert_eq!((checks, runs), (0, 0));
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].result.stop, PREFLIGHT);
        assert!(
            fired[0].result.error.contains("Blocked check command"),
            "{}",
            fired[0].result.error
        );
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.run_count, 0);
        assert!(row.next_run.unwrap() > nine);
    }

    #[test]
    fn browser_origin_check_command_is_refused_unattended() {
        let dir = temp_dir("check-browser");
        let nine = FRI_8AM + HOUR;
        std::fs::write(
            automations::path(&dir),
            format!(
                r#"[{{"id":"auto-web","name":"web-check","schedule":"daily","time":"09:00","instructions":"Report.","checkCommand":"git status --porcelain","enabled":true,"nextRun":{nine}}}]"#
            ),
        )
        .expect("seed");
        nyx_agent::web_origin::mark_job_check(&dir, "auto-web").expect("mark browser check");
        let mut checks = 0;
        let mut runs = 0;
        let fired = tick_with_check(
            &dir,
            &at(nine),
            PID,
            &mut |_, _| {
                runs += 1;
                ok("should not run")
            },
            &mut |_| {
                checks += 1;
                "$ git status\nexit 0 · 1ms\nM a\n".into()
            },
        )
        .expect("tick");
        assert_eq!((checks, runs), (0, 0));
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].result.stop, PREFLIGHT);
        assert!(
            fired[0].result.error.contains("paired browser"),
            "{}",
            fired[0].result.error
        );
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.run_count, 0);
        assert!(row.next_run.unwrap() > nine);
    }

    #[test]
    fn halted_scheduler_skips_check_command() {
        let dir = temp_dir("check-halt");
        let nine = FRI_8AM + HOUR;
        std::fs::write(
            automations::path(&dir),
            format!(
                r#"[{{"id":"auto-halt","name":"halt-check","schedule":"daily","time":"09:00","instructions":"Report.","checkCommand":"git status --porcelain","enabled":true,"nextRun":{nine}}}]"#
            ),
        )
        .expect("seed");
        std::fs::write(
            dir.join(nyx_core::desktop_mcp::HALT_STAMP_FILE),
            (nine - 60_000).to_string(),
        )
        .expect("halt stamp");
        let mut checks = 0;
        let mut runs = 0;
        let fired = tick_with_check(
            &dir,
            &at(nine),
            PID,
            &mut |_, _| {
                runs += 1;
                ok("should not run")
            },
            &mut |_| {
                checks += 1;
                "$ git status\nexit 0 · 1ms\nM a\n".into()
            },
        )
        .expect("tick");
        assert!(fired.is_empty(), "{fired:?}");
        assert_eq!((checks, runs), (0, 0));
    }

    #[test]
    fn a_later_os_offset_change_moves_the_windows_offset() {
        let dir = temp_dir("dst-tray");
        // 03:00 local at 08:00 UTC: UTC-5.
        let clock = Clock {
            weekday: 5,
            hour: 3,
            minute: 0,
        };
        note_clock_at(clock, FRI_8AM, -300);
        let mut shared = None;
        share_offset(&dir, &mut shared, utc_offset_at(|| -300));
        assert_eq!(utc_offset_at(|| -300), Some(-300));

        // Daylight saving ends while the window is hidden.
        assert_eq!(utc_offset_at(|| -360), Some(-360));
        share_offset(&dir, &mut shared, utc_offset_at(|| -360));
        assert_eq!(nyx_core::learn::hub::utc_offset_min(), -360);
        assert_eq!(crate::pulse_feed::state(&dir).utc_offset_min, Some(-360));
    }

    #[test]
    fn a_stopped_run_settles_as_stopped_and_keeps_the_old_output() {
        let (dir, nine) = gated_job("on-change-stop", r#"{"onChange":true}"#);
        tick_with_check(&dir, &at(nine), PID, &mut |_, _| ok("noted"), &mut |_| {
            receipt("/dev/sda1 80%")
        })
        .expect("tick");
        let mut run = |_: &Automation, _: &str| RunResult {
            text: String::new(),
            error: String::new(),
            stop: "cancelled".into(),
            delivery: nyx_core::Delivery::Landed,
        };
        let fired = tick_with_check(&dir, &at(nine + DAY), PID, &mut run, &mut |_| {
            receipt("/dev/sda1 91%")
        })
        .expect("tick");
        assert_eq!(fired.len(), 1);
        assert!(!fired[0].worth_a_notification());
        let row = &automations::load(&dir).expect("reload")[0];
        assert_eq!(row.health.outcome, nyx_core::AutoOutcome::Stopped);
        assert_eq!(row.gate.last_output, "/dev/sda1 80%");
    }

    #[test]
    fn a_job_another_process_runs_is_not_started_again() {
        let (dir, id) = nine_am_job("elsewhere");
        let nine = FRI_8AM + HOUR;
        let elsewhere = RunLock::take(&dir, &id).expect("free");
        let mut calls = 0;
        let mut run = |_: &Automation, _: &str| {
            calls += 1;
            assert!(nyx_core::scheduler_lease::run_held(&dir, &id));
            ok("done")
        };
        assert_eq!(tick(&dir, &at(nine), PID, &mut run).expect("tick"), vec![]);
        assert_eq!(automations::load(&dir).expect("load")[0].run_count, 0);
        drop(elsewhere);
        assert_eq!(tick(&dir, &at(nine), PID, &mut run).expect("tick").len(), 1);
        assert_eq!(calls, 1);
        assert!(!nyx_core::scheduler_lease::run_held(&dir, &id));
    }

    #[test]
    fn the_headless_service_applies_saved_settings_and_home_tools() {
        use nyx_agent::providers::grok_cli_proxy;
        use nyx_agent::route::refusal_retry;
        let dir = temp_dir("headless-setup");
        let mut settings = crate::settings::load(&dir);
        settings.grok_cli_proxy = false;
        settings.retry_refused_locally = false;
        crate::settings::save(&dir, &settings).expect("save");
        crate::home_assistant::set_config(&dir, true, Some("http://127.0.0.1:8123".into()))
            .expect("config");
        crate::home_assistant::set_token(&dir, "sk-abcdefghijklmnopqrstuv".into()).expect("token");
        // As a fresh process starts.
        nyx_agent::clear_home_assistant_host();
        crate::home_matter::unregister();
        grok_cli_proxy::set_enabled(true);
        refusal_retry::set_enabled(true);
        assert!(!nyx_agent::home_assistant_available());

        let no_route = || Err("no key".to_string());
        tick_headless(&dir, &no_route).expect("tick");
        assert!(!grok_cli_proxy::is_enabled());
        assert!(!refusal_retry::enabled());
        assert!(nyx_agent::home_matter_available());
        // Without Matter, only the Home Assistant host is left.
        crate::home_matter::unregister();
        assert!(nyx_agent::home_assistant_available());

        // A change made since is read before the next run.
        settings.grok_cli_proxy = true;
        crate::settings::save(&dir, &settings).expect("save");
        let earlier = local_clock(nyx_core::now_ms() - 2 * HOUR, os_offset());
        automations::add(&dir, "heartbeat every 30 min check the build", earlier).expect("add");
        let seen = RefCell::new(Vec::new());
        tick_headless(&dir, &|| {
            seen.borrow_mut().push(grok_cli_proxy::is_enabled());
            Err("no key".to_string())
        })
        .expect("tick");
        assert_eq!(seen.borrow().first(), Some(&true));

        // An open app takes over the Matter controller.
        let app = SchedulerLease {
            owner: LeaseOwner::Shell,
            pid: std::process::id() + 1,
            beat_ms: nyx_core::now_ms(),
        };
        write_lease(&dir, &app).expect("lease");
        tick_headless(&dir, &no_route).expect("tick");
        assert!(!nyx_agent::home_matter_available());

        crate::home_assistant::set_token(&dir, String::new()).expect("clear");
        refusal_retry::set_enabled(true);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_headless_service_keeps_desktop_steps_on_the_bot_desktop() {
        use nyx_desktop::bot_desktop;
        // Short, so the screen's socket path fits.
        let dir = std::env::temp_dir().join(format!("hb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let mut settings = crate::settings::load(&dir);
        settings.bot_desktop = true;
        crate::settings::save(&dir, &settings).expect("save");
        let no_route = || Err("no key".to_string());

        // A file where the screen's folder goes: the step fails closed.
        let own = crate::bot_screen::dir(&dir).join("service");
        std::fs::create_dir_all(crate::bot_screen::dir(&dir)).expect("dir");
        std::fs::write(&own, "").expect("block");
        tick_headless(&dir, &no_route).expect("tick");
        let step =
            crate::agent::native_desktop().call("move", &serde_json::json!({"x": 5, "y": 5}));
        assert!(step.failed);
        assert!(
            step.text.contains("Bot Desktop isn't running"),
            "{}",
            step.text
        );
        std::fs::remove_file(&own).expect("unblock");

        if bot_desktop::Server::installed().is_some() {
            settings.bot_desktop = false;
            crate::settings::save(&dir, &settings).expect("save");
            tick_headless(&dir, &no_route).expect("tick");
            assert_eq!(bot_desktop::wanted_shared().map(|d| d.is_some()), Ok(false));
            // Turned on since: the next run reads it.
            settings.bot_desktop = true;
            crate::settings::save(&dir, &settings).expect("save");
            let earlier = local_clock(nyx_core::now_ms() - 2 * HOUR, os_offset());
            automations::add(&dir, "heartbeat every 30 min check the build", earlier).expect("add");
            let seen = RefCell::new(Vec::new());
            tick_headless(&dir, &|| {
                seen.borrow_mut()
                    .push(bot_desktop::wanted_shared().map(|d| d.is_some()));
                Err("no key".to_string())
            })
            .expect("tick");
            assert_eq!(seen.borrow().first(), Some(&Ok(true)));
            let desk = bot_desktop::shared().expect("running");
            assert!(desk.xauthority().starts_with(&own));
            assert!(!crate::bot_screen::dir(&dir)
                .join(bot_desktop::CURRENT)
                .exists());

            // An open app takes over: the service's screen stops.
            let app = SchedulerLease {
                owner: LeaseOwner::Shell,
                pid: std::process::id() + 1,
                beat_ms: nyx_core::now_ms(),
            };
            write_lease(&dir, &app).expect("lease");
            tick_headless(&dir, &no_route).expect("tick");
            assert!(bot_desktop::shared().is_none());
            assert!(!desk.xauthority().exists());
        }
        bot_desktop::stop_shared();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn live_job(name: &str, words: &str) -> PathBuf {
        let dir = temp_dir(name);
        let earlier = local_clock(nyx_core::now_ms() - 2 * DAY, 0);
        automations::add(&dir, words, earlier).expect("add");
        dir
    }

    #[test]
    fn shell_syntax_runs_and_only_a_missing_command_blocks() {
        let no_route = || Err("no key".to_string());
        let cmd = if cfg!(windows) {
            "Set-Location $env:TEMP; Write-Output from-shell"
        } else {
            "cd /tmp && echo from-shell"
        };
        let dir = live_job(
            "shell-syntax",
            &format!("heartbeat every 30 min run `{cmd}` without AI"),
        );
        let fired = tick_live(LeaseOwner::Shell, &dir, 0, &no_route).expect("tick");
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].result.text, "from-shell", "{fired:?}");

        let dir = live_job(
            "no-command",
            "heartbeat every 30 min run `echo hi | definitely-not-a-real-bin-961` without AI",
        );
        let fired = tick_live(LeaseOwner::Shell, &dir, 0, &no_route).expect("tick");
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].result.stop, PREFLIGHT);
        assert!(
            fired[0]
                .result
                .error
                .starts_with("Preflight: command not found: ")
                && fired[0]
                    .result
                    .error
                    .contains("definitely-not-a-real-bin-961"),
            "{fired:?}"
        );
        let row = &automations::load(&dir).expect("load")[0];
        assert_eq!(row.run_count, 0);
        assert!(row.health.failing());
    }

    #[test]
    fn a_failed_check_shows_on_the_row_until_one_passes() {
        let (dir, nine) = gated_job("check-error", "{}");
        let tick_on = |day: u64, receipt: &str| {
            tick_with_check(
                &dir,
                &at(nine + day * DAY),
                PID,
                &mut |_, _| ok("done"),
                &mut |_| receipt.to_string(),
            )
            .expect("tick")
        };
        let health = || {
            let list = automations::load(&dir).expect("load");
            automations::rows(&list, local_clock(nine, 0))[0]
                .health
                .clone()
        };
        let failed = "$ df -h\nexit 128 · 4ms\n[stderr]\nfatal: not a git repository\n";
        assert_eq!(tick_on(0, failed), vec![]);
        assert_eq!(
            health().as_deref(),
            Some("Last check failed — exit 128: fatal: not a git repository")
        );
        // A check that exits non-zero and says nothing is a plain "not now".
        assert_eq!(tick_on(1, "$ df -h\nexit 1 · 4ms\n"), vec![]);
        assert_eq!(health(), None);
        tick_on(2, failed);
        assert!(health().is_some());
        tick_on(3, "$ df -h\nexit 0 · 4ms\n");
        assert_eq!(health(), None);
    }
}
