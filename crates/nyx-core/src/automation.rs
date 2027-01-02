//! Night-shift automations. Inherit chat YOLO / supervised. No cron language product.

use serde::{Deserialize, Serialize};

use crate::attach::bound_scan;
use crate::grok_loop::parse_loop_line;
use crate::organs::{hm_min, LocalClock};
use crate::rewind::is_rewind_copy_cmd;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Automation {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub schedule: String,
    pub time: String,
    #[serde(default)]
    pub times: Vec<String>,
    pub instructions: String,
    #[serde(default)]
    pub heartbeat_every_min: u32,
    #[serde(default)]
    pub check_command: String,
    /// How the check command's output is used ([`crate::automation_check`]).
    #[serde(
        default,
        skip_serializing_if = "crate::automation_check::CheckGate::is_plain"
    )]
    pub gate: crate::automation_check::CheckGate,
    /// Saved condition or event-stream wait ([`crate::automation_wait`]).
    #[serde(
        default,
        skip_serializing_if = "crate::automation_wait::WaitTrigger::is_plain"
    )]
    pub wait: crate::automation_wait::WaitTrigger,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub last_run: Option<u64>,
    #[serde(default)]
    pub next_run: Option<u64>,
    #[serde(default)]
    pub run_count: u32,
    /// How the last run ended. Older `automations.json` files load as clear.
    #[serde(default, skip_serializing_if = "AutoHealth::is_clear")]
    pub health: AutoHealth,
    /// Delivery, run, and completion tracked separately from [`AutoOutcome`].
    #[serde(
        default,
        skip_serializing_if = "crate::automation_wait::AutoLifecycle::is_clear"
    )]
    pub lifecycle: crate::automation_wait::AutoLifecycle,
    /// The newest run's reply, or its error when it failed, clipped to
    /// [`AUTO_REPLY_CHARS`]. Kept off [`AutoHealth`], which each run replaces.
    /// Older `automations.json` files load with none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_reply: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AutoOutcome {
    #[default]
    None,
    /// The turn started and has not reported back (or the cabin quit mid-run).
    Started,
    Ok,
    Failed,
    /// You halted it. Not a failure.
    Stopped,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AutoHealth {
    #[serde(default)]
    pub outcome: AutoOutcome,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// Failed runs in a row. A good run resets it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fail_streak: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl AutoHealth {
    pub fn is_clear(&self) -> bool {
        *self == Self::default()
    }

    pub fn failing(&self) -> bool {
        self.outcome == AutoOutcome::Failed
    }
}

/// Error text kept on the job. One line, clipped, secrets are not expected here
/// (it is the stream error, not the transcript).
pub const AUTO_ERROR_CHARS: usize = 160;

fn clip_error(why: &str) -> String {
    let line = why
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .trim_start_matches("Error:")
        .trim();
    if line.chars().count() <= AUTO_ERROR_CHARS {
        return line.to_string();
    }
    let mut out: String = line.chars().take(AUTO_ERROR_CHARS - 1).collect();
    out.push('…');
    out
}

/// Characters of a run's reply kept on the job for the Automations card.
pub const AUTO_REPLY_CHARS: usize = 500;

/// Keeps `reply` as the job's last reply, trimmed and clipped. A run that ended
/// with no words leaves the previous reply in place.
pub fn keep_automation_reply(mut a: Automation, reply: &str) -> Automation {
    let reply = reply.trim();
    if reply.is_empty() {
        return a;
    }
    a.last_reply = if reply.chars().count() <= AUTO_REPLY_CHARS {
        reply.to_string()
    } else {
        let mut out: String = reply.chars().take(AUTO_REPLY_CHARS - 1).collect();
        out.push('…');
        out
    };
    a
}

/// The scheduled turn finished with a reply. `delivery` is whether the place
/// its result goes (the job's board card) took it, or that it had none.
pub fn mark_automation_ok(
    mut a: Automation,
    delivery: crate::automation_wait::Delivery,
) -> Automation {
    a.health = AutoHealth {
        outcome: AutoOutcome::Ok,
        error: String::new(),
        fail_streak: 0,
    };
    a.lifecycle = crate::automation_wait::AutoLifecycle::settled(true, delivery);
    a
}

/// The run did not happen or errored. `why` is what the user needs to fix.
pub fn mark_automation_failed(mut a: Automation, why: &str) -> Automation {
    a.health.outcome = AutoOutcome::Failed;
    a.health.error = clip_error(why);
    if a.health.error.is_empty() {
        a.health.error = "Run failed".into();
    }
    a.health.fail_streak = a.health.fail_streak.saturating_add(1);
    // Error text was still delivered to the row / Fired event.
    a.lifecycle = crate::automation_wait::AutoLifecycle::settled(
        false,
        crate::automation_wait::Delivery::Landed,
    );
    a
}

/// You halted the run. The streak stays where it was.
pub fn mark_automation_stopped(mut a: Automation) -> Automation {
    a.health.outcome = AutoOutcome::Stopped;
    a.health.error.clear();
    a.lifecycle = crate::automation_wait::AutoLifecycle {
        delivery: crate::automation_wait::LifePhase::Ok,
        run: crate::automation_wait::LifePhase::Stopped,
        completion: crate::automation_wait::LifePhase::Stopped,
    };
    a
}

/// Notes why the job's last check failed, or clears that note with `None`.
/// The run outcome stays: a check may fail on purpose, so this raises no
/// alert. A failed run's own error is kept.
pub fn note_check_failure(mut a: Automation, why: Option<&str>) -> Automation {
    if !a.health.failing() {
        if a.health.outcome == AutoOutcome::Started {
            a.health.outcome = AutoOutcome::None;
        }
        a.health.error = why.map(clip_error).unwrap_or_default();
    }
    a
}

/// Red line under a job on Automations. `None` while healthy.
pub fn automation_health_line(a: &Automation) -> Option<String> {
    if !a.health.failing() {
        return (!a.health.error.is_empty())
            .then(|| format!("Last check failed — {}", a.health.error));
    }
    let why = if a.health.error.is_empty() {
        "Run failed"
    } else {
        a.health.error.as_str()
    };
    Some(if a.health.fail_streak > 1 {
        format!("Failed {} times in a row — {why}", a.health.fail_streak)
    } else {
        format!("Last run failed — {why}")
    })
}

/// A failing automation by name: what its Pulse card is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomationAlert {
    /// The job's id, empty on rows saved before ids existed.
    pub id: String,
    /// Whether the job still runs. Only a running job can be paused.
    pub enabled: bool,
    pub name: String,
    pub fail_streak: u32,
    pub error: String,
}

/// `None` while healthy. A nameless job reads as "An automation".
pub fn automation_alert(a: &Automation) -> Option<AutomationAlert> {
    if !a.health.failing() {
        return None;
    }
    let error = if a.health.error.is_empty() {
        "Run failed".to_string()
    } else {
        a.health.error.clone()
    };
    Some(AutomationAlert {
        id: a.id.clone(),
        enabled: a.enabled,
        name: a.name.trim().to_string(),
        fail_streak: a.health.fail_streak.max(1),
        error,
    })
}

fn default_enabled() -> bool {
    true
}

pub fn normalize_times(time: &str, times: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for t in times
        .iter()
        .map(|s| s.as_str())
        .chain(std::iter::once(time))
    {
        let Some(min) = hm_min(t) else {
            continue;
        };
        let key = format!("{:02}:{:02}", min / 60, min % 60);
        if seen.insert(key.clone()) {
            out.push(key);
        }
    }
    if out.is_empty() {
        out.push("09:00".into());
    }
    out.sort();
    out
}

/// Longest heartbeat gap. The next run, the due check, and the label all use it.
const HEARTBEAT_MAX_MIN: u32 = 24 * 60;

pub fn compute_next_run(a: &Automation, clock: LocalClock) -> u64 {
    if a.schedule == "heartbeat" {
        let mins = a.heartbeat_every_min.clamp(1, HEARTBEAT_MAX_MIN);
        let gap = mins as u64 * 60_000;
        return match a.last_run {
            Some(last) if clock.now_ms.saturating_sub(last) < gap => last + gap,
            _ => clock.now_ms,
        };
    }
    let slots = normalize_times(&a.time, &a.times);
    let mut best = u64::MAX;
    for slot in &slots {
        let t = next_for_slot(&a.schedule, slot, clock);
        if t < best {
            best = t;
        }
    }
    if best == u64::MAX {
        clock.now_ms + 24 * 3_600_000
    } else {
        best
    }
}

fn next_for_slot(schedule: &str, time: &str, clock: LocalClock) -> u64 {
    let tgt = hm_min(time).unwrap_or(9 * 60);
    let now = clock.hour * 60 + clock.minute;
    match schedule {
        "once" => {
            if tgt > now {
                clock.now_ms + (tgt - now) as u64 * 60_000
            } else {
                clock.now_ms + 365 * 24 * 3_600_000
            }
        }
        "weekdays" => next_matching_day(clock, tgt, now, |wd| (1..=5).contains(&wd)),
        "weekly" => next_matching_day(clock, tgt, now, |wd| wd == 1),
        "monthly" => {
            if tgt > now {
                clock.now_ms + (tgt - now) as u64 * 60_000
            } else {
                clock.now_ms + 30 * 24 * 3_600_000
            }
        }
        _ => {
            let delta = if tgt > now {
                tgt - now
            } else {
                24 * 60 - now + tgt
            };
            clock.now_ms + delta as u64 * 60_000
        }
    }
}

fn next_matching_day(clock: LocalClock, tgt: u32, now: u32, ok: impl Fn(u8) -> bool) -> u64 {
    if tgt > now && ok(clock.weekday) {
        return clock.now_ms + (tgt - now) as u64 * 60_000;
    }
    for ahead in 1..=8u32 {
        let wd = (clock.weekday as u32 + ahead) % 7;
        if ok(wd as u8) {
            let mins = ahead * 24 * 60 - now + tgt;
            return clock.now_ms + mins as u64 * 60_000;
        }
    }
    clock.now_ms + 24 * 3_600_000
}

pub fn ensure_automation_schedule(mut a: Automation, clock: LocalClock) -> Automation {
    let times = normalize_times(&a.time, &a.times);
    a.time = times.first().cloned().unwrap_or_else(|| "09:00".into());
    a.times = times;
    if !a.enabled {
        a.next_run = None;
        return a;
    }
    if a.schedule == "heartbeat" {
        a.next_run = Some(compute_next_run(&a, clock));
        return a;
    }
    if a.next_run.map(|t| t > clock.now_ms).unwrap_or(false) {
        return a;
    }
    a.next_run = Some(compute_next_run(&a, clock));
    a
}

pub fn due_automations(list: &[Automation], now_ms: u64) -> Vec<Automation> {
    list.iter()
        .filter(|a| {
            if !a.enabled || a.next_run.map(|t| t > now_ms).unwrap_or(true) {
                return false;
            }
            if a.schedule == "once" {
                return a.run_count == 0;
            }
            if a.schedule == "heartbeat" {
                // Same cap as `compute_next_run`, or a "heartbeat every 5000 min" job sat
                // overdue for days after its next run came up.
                let mins = a.heartbeat_every_min.clamp(1, HEARTBEAT_MAX_MIN);
                if let Some(last) = a.last_run {
                    if now_ms.saturating_sub(last) < mins as u64 * 60_000 - 5_000 {
                        return false;
                    }
                }
            }
            true
        })
        .cloned()
        .collect()
}

/// Most a UTC offset moves at once (daylight saving, a trip): how far ahead
/// a slot may be for [`due_before_its_slot`] to hold a due job back.
const OFFSET_SHIFT_MAX_MS: u64 = 2 * 3_600_000;

/// A clock job is due, but no slot of it has come since its next run, and
/// one is just ahead on `clock`. Its next run was worked out before the UTC
/// offset changed (daylight saving ended overnight): it waits for the slot
/// instead of firing an hour early. A late or missed slot still fires.
pub fn due_before_its_slot(a: &Automation, clock: LocalClock) -> bool {
    if a.wait.active() {
        return false;
    }
    let Some(next) = a.next_run else {
        return false;
    };
    let now = clock.now_ms;
    if now < next {
        return false;
    }
    let slots = clock_slots(a, clock);
    let came = slots.iter().any(|&at| at + 60_000 >= next && at <= now);
    let ahead = slots
        .iter()
        .any(|&at| at > now && at - now <= OFFSET_SHIFT_MAX_MS);
    !came && ahead
}

/// A clock job whose next run was worked out before the UTC offset moved
/// forward (daylight saving started overnight) sits up to two hours past its
/// slot on `clock`. Its slot there, to run at instead, or `None` when the job
/// is on its slot. The offset moving back is [`due_before_its_slot`]'s.
pub fn slot_moved_earlier(a: &Automation, clock: LocalClock) -> Option<u64> {
    if !a.enabled || a.wait.active() {
        return None;
    }
    let next = a.next_run?;
    if next <= clock.now_ms {
        return None;
    }
    // Offsets move in steps of 30 minutes or more; seconds of drift are not one.
    const SHIFT_MIN_MS: u64 = 15 * 60_000;
    clock_slots(a, clock)
        .into_iter()
        .find(|&at| next > at && (SHIFT_MIN_MS..=OFFSET_SHIFT_MAX_MS).contains(&(next - at)))
}

/// A slot job's times on `clock`'s yesterday, today and tomorrow. Jobs not
/// tied to a daily slot have none.
fn clock_slots(a: &Automation, clock: LocalClock) -> Vec<u64> {
    if matches!(a.schedule.as_str(), "heartbeat" | "once" | "monthly") {
        return Vec::new();
    }
    const DAY_MS: u64 = 24 * 3_600_000;
    let now = clock.now_ms;
    let into_day = u64::from(clock.hour * 60 + clock.minute) * 60_000 + now % 60_000;
    let Some(today) = now.checked_sub(into_day) else {
        return Vec::new();
    };
    normalize_times(&a.time, &a.times)
        .iter()
        .filter_map(|t| hm_min(t))
        .flat_map(|min| {
            let at = today + u64::from(min) * 60_000;
            [at.checked_sub(DAY_MS), Some(at), Some(at + DAY_MS)]
        })
        .flatten()
        .collect()
}

pub fn automation_blocked_by_policy(quiet: bool, destructive: bool, autonomy: u8) -> bool {
    destructive && (quiet || autonomy == 0)
}

/// Replay that did not start must not consume the night slot.
pub fn night_counts_run(replay_started: Option<bool>) -> bool {
    !matches!(replay_started, Some(false))
}

/// A finished night check must not halt a live chat/update job.
pub fn night_check_may_fire(running: bool) -> bool {
    !running
}

/// `replay last` or `every day at 21, replay last` — night runs the saved recipe, not a chat hop.
pub fn replay_automation_target(instructions: &str) -> Option<&str> {
    let t = instructions.trim();
    let lower = t.to_ascii_lowercase();
    let idx = lower.find("replay ")?;
    let rest = t[idx + "replay ".len()..].trim();
    if rest.is_empty() {
        None
    } else {
        Some(rest)
    }
}

pub fn mark_automation_ran(mut a: Automation, now_ms: u64) -> Automation {
    a.last_run = Some(now_ms);
    a.run_count = a.run_count.saturating_add(1);
    a.health.outcome = AutoOutcome::Started;
    a.health.error.clear();
    a.lifecycle = crate::automation_wait::AutoLifecycle::started();
    if a.schedule == "once" {
        a.enabled = false;
        a.next_run = None;
    }
    a
}

/// Policy/quiet skip: leave the due set without counting a successful run.
pub fn mark_automation_skipped(mut a: Automation, now_ms: u64, clock: LocalClock) -> Automation {
    a.last_run = Some(now_ms);
    a.next_run = Some(compute_next_run(&a, clock).max(now_ms.saturating_add(60_000)));
    a
}

/// Night compose and an explicit "remind me / schedule / automation" ask.
pub fn user_asked_to_schedule(user: &str) -> bool {
    let t = user.to_ascii_lowercase();
    [
        "every day",
        "every weekday",
        "heartbeat every",
        "remind me",
        "schedule",
        "automat",
        "night job",
        "nightly",
    ]
    .iter()
    .any(|p| t.contains(p))
}

/// Chat must not turn advice ("you could heartbeat every 15 min") into a live job.
pub fn chat_may_save_automation(user: &str, assistant: &str) -> bool {
    user_asked_to_schedule(user) && parse_nl_automation(assistant).is_some()
}

/// Reads a schedule from words. A time or interval that can't be read falls
/// back to 9:00 or 15 minutes, so jobs saved that way still read.
pub fn parse_nl_automation(text: &str) -> Option<Automation> {
    parse_schedule(&bound_scan(text), false)
}

/// [`parse_nl_automation`] for words about to be saved: `None` when the time
/// or interval can't be read, or the interval is one a heartbeat can't keep.
pub fn parse_nl_automation_strict(text: &str) -> Option<Automation> {
    parse_schedule(&bound_scan(text), true)
}

fn parse_schedule(text: &str, strict: bool) -> Option<Automation> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(rest) = t.to_ascii_lowercase().find("heartbeat every ") {
        let after = &t[rest + "heartbeat every ".len()..];
        let mins = match read_interval(after) {
            Some((mins, _)) if !strict || (1..=HEARTBEAT_MAX_MIN).contains(&mins) => mins.max(1),
            _ if strict => return None,
            _ => 15,
        };
        let name = t
            .replace("heartbeat every ", "")
            .replace("Heartbeat every ", "");
        return Some(Automation {
            last_reply: String::new(),
            id: String::new(),
            name: name.trim().to_string(),
            schedule: "heartbeat".into(),
            time: "00:00".into(),
            times: vec![],
            instructions: t.to_string(),
            heartbeat_every_min: mins,
            check_command: String::new(),
            gate: Default::default(),
            wait: Default::default(),
            enabled: true,
            last_run: None,
            next_run: None,
            run_count: 0,
            health: AutoHealth::default(),
            lifecycle: Default::default(),
        });
    }
    let lower = t.to_ascii_lowercase();
    let weekday = lower.contains("every weekday at ");
    let daily = lower.contains("every day at ");
    if !weekday && !daily {
        return None;
    }
    let needle = if weekday {
        "every weekday at "
    } else {
        "every day at "
    };
    let idx = lower.find(needle)?;
    let clock_src = &t[idx + needle.len()..];
    let (hh, mm) = match read_clock(clock_src) {
        Some((at, _)) => at,
        None if strict => return None,
        None => (9, 0),
    };
    let clock = format!("{hh:02}:{mm:02}");
    Some(Automation {
        last_reply: String::new(),
        id: String::new(),
        name: schedule_name(&t[..idx], clock_src),
        schedule: if weekday { "weekdays" } else { "daily" }.into(),
        time: clock,
        times: vec![],
        instructions: t.to_string(),
        heartbeat_every_min: 0,
        check_command: String::new(),
        gate: Default::default(),
        wait: Default::default(),
        enabled: true,
        last_run: None,
        next_run: None,
        run_count: 0,
        health: AutoHealth::default(),
        lifecycle: Default::default(),
    })
}

/// A schedule word without the punctuation around it.
fn bare(word: &str) -> String {
    word.trim_end_matches([',', ';', ':', '.', '!', '?', ')'])
        .trim_start_matches('(')
        .to_lowercase()
}

/// Minutes in one of `unit`.
fn unit_minutes(unit: &str) -> Option<u32> {
    match unit {
        "m" | "min" | "mins" | "minute" | "minutes" => Some(1),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(60),
        "d" | "day" | "days" => Some(24 * 60),
        _ => None,
    }
}

/// A unit a heartbeat can't keep, so "30 seconds" is never read as minutes.
fn other_unit(unit: &str) -> bool {
    matches!(
        unit,
        "s" | "sec"
            | "secs"
            | "second"
            | "seconds"
            | "w"
            | "wk"
            | "wks"
            | "week"
            | "weeks"
            | "month"
            | "months"
    )
}

fn count_word(word: &str) -> Option<f64> {
    const WORDS: [&str; 12] = [
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
        "twelve",
    ];
    if let Some(at) = WORDS.iter().position(|w| *w == word) {
        return Some((at + 1) as f64);
    }
    match word {
        "a" | "an" => Some(1.0),
        "fifteen" => Some(15.0),
        "twenty" => Some(20.0),
        "thirty" => Some(30.0),
        _ if word.starts_with(|c: char| c.is_ascii_digit()) => word.parse().ok(),
        _ => None,
    }
}

/// "90", "2h", "1h30m": minutes, and whether a unit was named.
fn joined_interval(word: &str) -> Option<(f64, bool)> {
    let mut rest = word;
    let mut total = 0.0;
    loop {
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let count: f64 = rest[..end].parse().ok()?;
        rest = &rest[end..];
        if rest.is_empty() {
            return (total == 0.0).then_some((count, false));
        }
        let end = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        total += count * f64::from(unit_minutes(rest[..end].trim_start_matches('-'))?);
        rest = &rest[end..];
        if rest.is_empty() {
            return Some((total, true));
        }
    }
}

/// One count and unit at the start of `words`: its minutes and words used.
fn interval_part(words: &[String]) -> Option<(f64, usize)> {
    let first = words.first()?.as_str();
    let second = words.get(1).map_or("", String::as_str);
    match (first, second) {
        ("half", "hour") => return Some((30.0, 2)),
        ("half", "an") if words.get(2).is_some_and(|w| w == "hour") => return Some((30.0, 3)),
        ("half-hour", _) => return Some((30.0, 1)),
        ("quarter", "hour") => return Some((15.0, 2)),
        ("minute" | "hour" | "day", _) => return Some((f64::from(unit_minutes(first)?), 1)),
        _ => {}
    }
    if other_unit(second) {
        return None;
    }
    if let Some((count, unit)) = count_word(first).zip(unit_minutes(second)) {
        return Some((count * f64::from(unit), 2));
    }
    joined_interval(first).map(|(mins, _)| (mins, 1))
}

/// The interval after "heartbeat every": its minutes and how many words say
/// it. A bare number is minutes.
fn read_interval(after: &str) -> Option<(u32, usize)> {
    let raw: Vec<&str> = after.split_whitespace().take(8).collect();
    let words: Vec<String> = raw.iter().map(|w| bare(w)).collect();
    let (mut total, mut used) = interval_part(&words)?;
    let closed = |n: usize| raw[n - 1].ends_with([',', ';', ':', '.']);
    // "1 hour 30 minutes", "1 hour and 30 min".
    while !closed(used) && total >= 60.0 {
        let skip = usize::from(words.get(used).is_some_and(|w| w == "and"));
        let rest = &words[used + skip..];
        let named = match rest.first() {
            Some(w) if w.starts_with(|c: char| c.is_ascii_digit()) => {
                joined_interval(w).is_some_and(|(_, unit)| unit)
                    || rest.get(1).is_some_and(|u| unit_minutes(u).is_some())
            }
            _ => false,
        };
        match interval_part(rest).filter(|_| named) {
            Some((more, n)) => {
                total += more;
                used += skip + n;
            }
            None => break,
        }
    }
    Some((total.round() as u32, used))
}

/// "am" or "pm", however it is dotted.
fn half_word(word: &str) -> Option<&'static str> {
    match word {
        "am" | "a.m" => Some("am"),
        "pm" | "p.m" => Some("pm"),
        _ => None,
    }
}

/// The clock time after "every day at", and how many words say it.
fn read_clock(after: &str) -> Option<((u32, u32), usize)> {
    let raw: Vec<&str> = after.split_whitespace().take(6).collect();
    let words: Vec<String> = raw.iter().map(|w| bare(w)).collect();
    let first = words.first()?.as_str();
    let (mut hour, minute) = parse_clock_token(first)?;
    if !first.starts_with(|c: char| c.is_ascii_digit()) {
        return Some(((hour, minute), 1));
    }
    let mut used = 1;
    let mut has_half = first.ends_with(|c: char| c.is_alphabetic());
    let open = |n: usize| !raw[n - 1].ends_with([',', ';', ':']);
    let next = |n: usize| {
        if open(n) {
            words.get(n).map_or("", String::as_str)
        } else {
            ""
        }
    };
    if !has_half {
        if matches!(next(used), "o'clock" | "o’clock" | "oclock") {
            used += 1;
        }
        if let Some(half) = half_word(next(used)) {
            hour = parse_clock_token(&format!("{hour}{half}"))?.0;
            has_half = true;
            used += 1;
        }
    }
    if !has_half && (1..=12).contains(&hour) {
        let part = match (next(used), next(used + 1), next(used + 2)) {
            ("in", "the", part @ ("morning" | "afternoon" | "evening")) => Some((part, 3)),
            ("at", "night", _) => Some(("night", 2)),
            _ => None,
        };
        if let Some((part, n)) = part {
            hour = match part {
                "morning" => hour % 12,
                "night" if hour == 12 => 0,
                "night" if hour < 5 => hour,
                _ => hour % 12 + 12,
            };
            used += n;
        }
    }
    Some(((hour, minute), used))
}

/// The page label for a clock job: the ask with the schedule words taken out, so a row
/// reads "summarize the workboard", not "9, summarize the workboard".
fn schedule_name(before: &str, after_needle: &str) -> String {
    let tail = after_needle
        .split_whitespace()
        .skip(read_clock(after_needle).map_or(0, |(_, used)| used))
        .skip_while(|w| {
            let w = w.trim_end_matches(',').to_ascii_lowercase();
            w == "am" || w == "pm" || parse_clock_token(&w).is_some()
        })
        .collect::<Vec<_>>()
        .join(" ");
    let trim = |s: &str| {
        s.trim()
            .trim_start_matches([',', '-', ':', '.'])
            .trim()
            .to_string()
    };
    let head = trim(before);
    let tail = trim(&tail);
    let joined = match (head.is_empty(), tail.is_empty()) {
        (true, true) => after_needle.trim().to_string(),
        (true, false) => tail,
        (false, true) => head,
        (false, false) => format!("{head} {tail}"),
    };
    joined.trim().to_string()
}

/// The plain words [`parse_nl_automation`] reads back into this job's schedule,
/// for an edit box: "every weekday at 9am summarize my inbox". A job made from
/// such words gets them back as typed. `None` when the words cannot say the
/// schedule (weekly, monthly, once, or more than one time a day).
pub fn describe_automation(a: &Automation) -> Option<String> {
    let when = describe_when(a)?;
    let ask = a.instructions.trim();
    let Some(parsed) = parse_nl_automation(ask) else {
        let ask = if ask.is_empty() { a.name.trim() } else { ask };
        return Some(format!("{when} {ask}").trim().to_string());
    };
    if describe_when(&parsed).as_deref() == Some(when.as_str())
        && parse_nl_automation_strict(ask).is_some()
    {
        return Some(ask.to_string());
    }
    // The words say another schedule than the job keeps (it was changed in the
    // cabin): keep the ask, swap the when.
    let rest = if parsed.schedule == "heartbeat" {
        drop_interval(&parsed.name)
    } else {
        parsed.name.clone()
    };
    Some(format!("{when} {rest}").trim().to_string())
}

fn describe_when(a: &Automation) -> Option<String> {
    if a.schedule == "heartbeat" {
        return Some(format!(
            "heartbeat every {} min",
            a.heartbeat_every_min.clamp(1, HEARTBEAT_MAX_MIN)
        ));
    }
    let word = match a.schedule.as_str() {
        "weekdays" => "every weekday at",
        "daily" => "every day at",
        _ => return None,
    };
    let times = normalize_times(&a.time, &a.times);
    let [slot] = times.as_slice() else {
        return None;
    };
    Some(format!("{word} {}", short_clock(hm_min(slot)?)))
}

/// "9am", "9:30pm", "12pm": what someone types, and what [`parse_clock_token`] reads.
fn short_clock(tod_min: u32) -> String {
    let (h24, m) = (tod_min / 60, tod_min % 60);
    let half = if h24 < 12 { "am" } else { "pm" };
    let h12 = match h24 % 12 {
        0 => 12,
        h => h,
    };
    if m == 0 {
        format!("{h12}{half}")
    } else {
        format!("{h12}:{m:02}{half}")
    }
}

/// A heartbeat's name keeps its interval ("30 min check the build"); the ask is the rest.
fn drop_interval(name: &str) -> String {
    let used = read_interval(name).map_or(0, |(_, used)| used);
    name.split_whitespace()
        .skip(used)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Which scheduler owns a scheduling ask.
///
/// A clock time ("every weekday at 9") is a cabin automation in `automations.json`; the
/// Grok Build `/loop` list only understands intervals, and reading "every day at 9" as a
/// `1d` loop drops the hour and leaves "at 9," glued to the prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleRoute {
    Clock(Box<Automation>),
    Interval { interval: String, prompt: String },
}

/// Teach one routine into the scheduler that already accepts "every weekday at 9"
/// and `/loop`. A job exists only when the ask names a schedule. Watched steps
/// ride along as the prompt. Follow-along by itself is not a clock.
pub fn teach_routine(schedule_ask: &str, watched_steps: &[String]) -> Option<ScheduleRoute> {
    // The line the user typed has to name a schedule this door already accepts
    // (`every weekday at 9`, `/loop`, `every 2h`). "Follow along" does not.
    let route = route_schedule(schedule_ask)?;
    Some(attach_watched_steps(route, watched_steps))
}

/// Commands worth teaching. The internal rewind snapshot `run_cmds` prepends
/// is not part of the routine, so it is not stored, shown, or sent later.
pub fn teachable_steps(steps: &[String]) -> Vec<String> {
    steps
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !is_rewind_copy_cmd(s))
        .map(|s| s.to_string())
        .collect()
}

fn attach_watched_steps(route: ScheduleRoute, steps: &[String]) -> ScheduleRoute {
    let steps = teachable_steps(steps);
    if steps.is_empty() {
        return route;
    }
    let block = steps.join("\n");
    match route {
        ScheduleRoute::Clock(mut a) => {
            a.instructions = format!("{}\n\nFollow along:\n{block}", a.instructions.trim());
            ScheduleRoute::Clock(a)
        }
        ScheduleRoute::Interval { interval, prompt } => ScheduleRoute::Interval {
            interval,
            prompt: format!("{}\n\nFollow along:\n{block}", prompt.trim()),
        },
    }
}

/// Follow-along is a page flag. Closing the lid runs nothing unless that
/// routine was already saved on the Automations list.
pub fn watch_once_keeps_running(saved_on_list: bool) -> bool {
    saved_on_list
}

pub fn route_schedule(text: &str) -> Option<ScheduleRoute> {
    if let Some(a) = parse_nl_automation(text) {
        if a.schedule != "heartbeat" {
            return Some(ScheduleRoute::Clock(Box::new(a)));
        }
        return Some(ScheduleRoute::Interval {
            interval: format!("{}m", a.heartbeat_every_min.max(1)),
            prompt: a.instructions,
        });
    }
    parse_loop_line(text).map(|(interval, prompt)| ScheduleRoute::Interval { interval, prompt })
}

/// "weekdays at 09:00" / "every 15m" — how a job repeats, without the next-run clock.
pub fn automation_schedule_label(a: &Automation) -> String {
    if a.schedule == "heartbeat" {
        return format!(
            "every {}",
            minutes_label(a.heartbeat_every_min.clamp(1, HEARTBEAT_MAX_MIN))
        );
    }
    let slots = normalize_times(&a.time, &a.times).join(", ");
    let word = match a.schedule.as_str() {
        "weekdays" => "weekdays",
        "weekly" => "weekly",
        "monthly" => "monthly",
        "once" => "once",
        _ => "daily",
    };
    format!("{word} at {slots}")
}

/// The line under an automation on the Automations page.
/// Next run is a local wall time: "today 7:30 AM" or "Tue 9:00 AM".
pub fn automation_summary_line(a: &Automation, clock: LocalClock) -> String {
    let mut bits = vec![automation_schedule_label(a)];
    if !a.enabled {
        bits.push("paused".into());
    } else if let Some(next) = a.next_run {
        bits.push(format!("next {}", relative_when(next, clock)));
    }
    if let Some(words) = last_result_words(a.health.outcome) {
        bits.push(words.into());
    }
    if a.run_count > 0 {
        bits.push(runs_label(a.run_count));
    }
    bits.join(" · ")
}

/// How the last run went, in plain words. A failure gets the red line under
/// the row instead, and a run that never reported back says nothing.
fn last_result_words(outcome: AutoOutcome) -> Option<&'static str> {
    match outcome {
        AutoOutcome::Ok => Some("last run went fine"),
        AutoOutcome::Stopped => Some("you stopped the last run"),
        AutoOutcome::None | AutoOutcome::Started | AutoOutcome::Failed => None,
    }
}

fn runs_label(count: u32) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} run{plural}")
}

/// The line under a repeating job: "every 30m · next today 9:30 AM · 3 runs".
/// A job that is off says "paused" and no next run.
pub fn loop_summary_line(l: &crate::grok_loop::GrokLoop, clock: LocalClock) -> String {
    let mut bits = vec![format!("every {}", l.interval)];
    if !l.enabled {
        bits.push("paused".into());
    } else if let Some(next) = l.next_run {
        bits.push(format!("next {}", relative_when(next, clock)));
    }
    if l.run_count > 0 {
        bits.push(runs_label(l.run_count));
    }
    bits.join(" · ")
}

fn minutes_label(mins: u32) -> String {
    if mins.is_multiple_of(60) && mins >= 60 {
        let h = mins / 60;
        return if h == 24 {
            "24h".into()
        } else {
            format!("{h}h")
        };
    }
    format!("{mins}m")
}

/// `date +%w`: 0 = Sunday.
const WEEKDAY_ABBREV: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// Local wall time of a future run. Same day is "today 7:30 AM".
/// A later day is "Tue 9:00 AM". Due or past is "now".
///
/// The minute is the unix minute `then_ms` falls in, labeled from `clock`
/// (which names the unix minute of `clock.now_ms`). That stays on the clock
/// time even when the timestamp still carries leftover seconds.
fn relative_when(then_ms: u64, clock: LocalClock) -> String {
    if then_ms <= clock.now_ms {
        return "now".into();
    }
    let ahead = (then_ms / 60_000).saturating_sub(clock.now_ms / 60_000);
    let now_tod = u64::from(clock.hour) * 60 + u64::from(clock.minute);
    let total = now_tod + ahead;
    let days = total / (24 * 60);
    let hm = format_ampm((total % (24 * 60)) as u32);
    if days == 0 {
        format!("today {hm}")
    } else {
        let wd = (u64::from(clock.weekday) + days) % 7;
        format!("{} {hm}", WEEKDAY_ABBREV[wd as usize])
    }
}

/// 12-hour clock: "7:30 AM", "12:00 PM". Minutes stay two digits.
pub fn format_ampm(tod_min: u32) -> String {
    let h24 = tod_min / 60;
    let m = tod_min % 60;
    let (h12, half) = if h24 == 0 {
        (12, "AM")
    } else if h24 < 12 {
        (h24, "AM")
    } else if h24 == 12 {
        (12, "PM")
    } else {
        (h24 - 12, "PM")
    };
    format!("{h12}:{m:02} {half}")
}

/// `9`, `9:30`, `9pm`, `9:30 pm`, `21:00`, `6p.m.`, `noon` — the hour a night
/// job is asked for.
pub fn parse_clock_token(tok: &str) -> Option<(u32, u32)> {
    let t = bare(tok.trim());
    match t.as_str() {
        "" => return None,
        "noon" | "midday" => return Some((12, 0)),
        "midnight" => return Some((0, 0)),
        _ => {}
    }
    let (body, half) = if let Some(rest) = t.strip_suffix("pm").or_else(|| t.strip_suffix("p.m")) {
        (rest.trim(), Some(true))
    } else if let Some(rest) = t.strip_suffix("am").or_else(|| t.strip_suffix("a.m")) {
        (rest.trim(), Some(false))
    } else {
        (t.as_str(), None)
    };
    let mut parts = body.split(':');
    let mut hh: u32 = parts.next()?.trim().parse().ok()?;
    let mm: u32 = match parts.next() {
        Some(m) => m.trim().parse().ok()?,
        None => 0,
    };
    if hh > 23 || mm > 59 {
        return None;
    }
    match half {
        Some(true) if hh < 12 => hh += 12,
        Some(false) if hh == 12 => hh = 0,
        _ => {}
    }
    Some((hh, mm))
}

pub fn skip_automation(check_output: &str, check_exit: i32) -> bool {
    check_exit != 0 || check_output.trim().is_empty()
}

/// Night `checkCommand` must run off the UI thread. Empty means no gate.
pub fn night_check_command(check_command: &str) -> Option<&str> {
    let t = check_command.trim();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

pub fn night_check_exit_code(output: &str) -> i32 {
    let line = match output.find("\nexit ") {
        Some(idx) => &output[idx + 1..],
        None => output.trim_start(),
    };
    let Some(rest) = line.strip_prefix("exit ") else {
        return 1;
    };
    let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    num.parse().unwrap_or(1)
}

/// Host receipts wrap `$ cmd` / `exit N`. Only the command stdout gates skip-on-empty.
pub fn night_check_stdout(receipt: &str) -> &str {
    let rest = match receipt.find("\nexit ") {
        Some(idx) => {
            let after = &receipt[idx + 1..];
            match after.find('\n') {
                Some(nl) => &after[nl + 1..],
                None => "",
            }
        }
        None => receipt,
    };
    match rest.find("[stderr]") {
        Some(idx) => &rest[..idx],
        None => rest,
    }
}

pub fn skip_night_check_receipt(receipt: &str) -> bool {
    skip_automation(night_check_stdout(receipt), night_check_exit_code(receipt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failing_alert_carries_the_jobs_id_and_whether_it_runs() {
        let a: Automation = serde_json::from_str(
            r#"{"id":"auto-0123456789abcdef","name":"Sync notes","schedule":"daily","time":"09:00","instructions":"sync","enabled":true,"health":{"outcome":"failed","error":"disk full","failStreak":5}}"#,
        )
        .expect("row loads");
        let alert = automation_alert(&a).expect("failing");
        assert_eq!(alert.id, "auto-0123456789abcdef");
        assert!(alert.enabled);
        assert_eq!(alert.fail_streak, 5);
        assert_eq!(alert.error, "disk full");
        let off = automation_alert(&Automation {
            enabled: false,
            ..a
        })
        .expect("failing");
        assert!(!off.enabled);
    }

    #[test]
    fn parse_nl_automation_does_not_lowercase_an_8mb_complete() {
        let src = include_str!("automation.rs");
        let parse = src
            .split("pub fn parse_nl_automation(")
            .nth(1)
            .and_then(|s| s.split("#[cfg(test)]").next())
            .expect("parse_nl_automation");
        let lower = parse.find("to_ascii_lowercase").expect("lowercase scan");
        assert!(
            parse[..lower].contains("bound_scan")
                || parse[..lower].contains("TEXT_FILE_CAP")
                || parse[..lower].contains("chip_scan"),
            "night parse must not lowercase an 8MB complete: {parse}"
        );
    }

    #[test]
    fn parse_nl_automation_reads_a_schedule_after_a_huge_prefix() {
        let mut huge = "a".repeat(crate::attach::TEXT_FILE_CAP + 8);
        huge.push_str("\nevery weekday at 9, summarize the workboard");
        let a = parse_nl_automation(&huge).expect("tail schedule");
        assert_eq!(a.schedule, "weekdays");
        assert_eq!(a.time, "09:00");
    }

    #[test]
    fn a_clock_time_routes_to_the_cabin_scheduler_not_a_one_day_loop() {
        // `parse_loop_line` reads "every day at 9" as a 1d interval and keeps "at 9," in
        // the prompt, so the hour is lost. Clock asks must reach `automations.json`.
        let Some(ScheduleRoute::Clock(a)) = route_schedule("every day at 9, summarize the board")
        else {
            panic!("clock ask must route to the cabin scheduler");
        };
        assert_eq!(a.schedule, "daily");
        assert_eq!(a.time, "09:00");
        assert_eq!(a.name, "summarize the board");
        assert_eq!(
            route_schedule("/loop 30m check deploy"),
            Some(ScheduleRoute::Interval {
                interval: "30m".into(),
                prompt: "check deploy".into()
            })
        );
        assert_eq!(
            route_schedule("heartbeat every 15 min check the board"),
            Some(ScheduleRoute::Interval {
                interval: "15m".into(),
                prompt: "heartbeat every 15 min check the board".into()
            })
        );
        assert_eq!(
            route_schedule("every 2 hours summarize commits"),
            Some(ScheduleRoute::Interval {
                interval: "2h".into(),
                prompt: "summarize commits".into()
            })
        );
        // The hint on the Automations page must be a line that works.
        assert_eq!(
            route_schedule("every 30 minutes check the deploy"),
            Some(ScheduleRoute::Interval {
                interval: "30m".into(),
                prompt: "check the deploy".into()
            })
        );
        assert_eq!(route_schedule("what is rust"), None);
    }

    #[test]
    fn nine_pm_is_not_nine_am() {
        assert_eq!(parse_clock_token("9"), Some((9, 0)));
        assert_eq!(parse_clock_token("9:30"), Some((9, 30)));
        assert_eq!(parse_clock_token("21:00"), Some((21, 0)));
        assert_eq!(parse_clock_token("9pm"), Some((21, 0)));
        assert_eq!(parse_clock_token("9:30PM"), Some((21, 30)));
        assert_eq!(parse_clock_token("12am"), Some((0, 0)));
        assert_eq!(parse_clock_token("12pm"), Some((12, 0)));
        assert_eq!(parse_clock_token("25"), None);
        assert_eq!(parse_clock_token("later"), None);
        assert_eq!(
            parse_nl_automation("every day at 9pm, back up the notes")
                .expect("pm job")
                .time,
            "21:00",
            "an evening job must not silently run in the morning"
        );
        let spaced = parse_nl_automation("every weekday at 9 pm, back up the notes").expect("pm");
        assert_eq!(spaced.time, "21:00");
        assert_eq!(spaced.name, "back up the notes");
        let asked = parse_nl_automation("remind me every weekday at 9 to water the plants")
            .expect("remind");
        assert_eq!(asked.name, "remind me to water the plants");
        assert_eq!(asked.time, "09:00");
    }

    #[test]
    fn summary_line_reads_like_a_schedule() {
        let mut a = parse_nl_automation("every weekday at 9, summarize the board").expect("job");
        // Wednesday 6:00 AM, ninety minutes later — today 7:30 AM, not "in 1h 30m".
        let morning = LocalClock {
            now_ms: 0,
            weekday: 3,
            hour: 6,
            minute: 0,
        };
        a.next_run = Some(90 * 60_000);
        assert_eq!(
            automation_summary_line(&a, morning),
            "weekdays at 09:00 · next today 7:30 AM"
        );
        a.run_count = 1;
        assert!(automation_summary_line(&a, morning).ends_with("· 1 run"));
        a.run_count = 4;
        assert!(automation_summary_line(&a, morning).ends_with("· 4 runs"));
        a.health.outcome = AutoOutcome::Ok;
        assert_eq!(
            automation_summary_line(&a, morning),
            "weekdays at 09:00 · next today 7:30 AM · last run went fine · 4 runs"
        );
        a.health.outcome = AutoOutcome::Stopped;
        assert!(automation_summary_line(&a, morning).contains("you stopped the last run"));
        a.health.outcome = AutoOutcome::Failed;
        assert!(
            !automation_summary_line(&a, morning).contains("last run"),
            "a failure gets the red line, not the summary"
        );
        a.enabled = false;
        let paused = automation_summary_line(&a, morning);
        assert!(
            paused.contains("paused") && !paused.contains("next"),
            "a paused job must not advertise a next run: {paused}"
        );
        let beat = parse_nl_automation("heartbeat every 90 min check the board").expect("beat");
        assert_eq!(automation_schedule_label(&beat), "every 90m");
        let hourly = parse_nl_automation("heartbeat every 120 min check").expect("beat");
        assert_eq!(automation_schedule_label(&hourly), "every 2h");
        let mut due = a.clone();
        due.enabled = true;
        due.next_run = Some(0);
        let later = LocalClock {
            now_ms: 10,
            weekday: 3,
            hour: 6,
            minute: 0,
        };
        assert!(automation_summary_line(&due, later).contains("next now"));
    }

    #[test]
    fn a_repeating_job_says_when_it_runs_next() {
        let clock = LocalClock {
            now_ms: 0,
            weekday: 3,
            hour: 9,
            minute: 0,
        };
        let mut l = crate::grok_loop::new_loop("30m".into(), "check deploy".into(), 0);
        l.next_run = Some(30 * 60_000);
        assert_eq!(
            loop_summary_line(&l, clock),
            "every 30m · next today 9:30 AM"
        );
        l.run_count = 3;
        assert_eq!(
            loop_summary_line(&l, clock),
            "every 30m · next today 9:30 AM · 3 runs"
        );
        l.enabled = false;
        assert_eq!(loop_summary_line(&l, clock), "every 30m · paused · 3 runs");
    }

    #[test]
    fn automation_summary_line_uses_absolute_local_time() {
        let mut a = parse_nl_automation("every day at 9, summarize the board").expect("job");
        let morning = LocalClock {
            now_ms: 60_000,
            weekday: 3,
            hour: 6,
            minute: 0,
        };
        a.next_run = Some(morning.now_ms + 90 * 60_000);
        let today = automation_summary_line(&a, morning);
        assert_eq!(today, "daily at 09:00 · next today 7:30 AM");
        assert!(!today.contains("next in"), "{today}");

        // Monday 8:00 PM, thirteen hours later is Tuesday 9:00 AM.
        let monday = LocalClock {
            now_ms: 60_000,
            weekday: 1,
            hour: 20,
            minute: 0,
        };
        a.next_run = Some(monday.now_ms + 13 * 60 * 60_000);
        assert_eq!(
            automation_summary_line(&a, monday),
            "daily at 09:00 · next Tue 9:00 AM"
        );
    }

    #[test]
    fn relative_when_says_today_weekday_or_now() {
        let morning = LocalClock {
            now_ms: 0,
            weekday: 3,
            hour: 6,
            minute: 0,
        };
        assert_eq!(relative_when(90 * 60_000, morning), "today 7:30 AM");
        let monday = LocalClock {
            now_ms: 60_000,
            weekday: 1,
            hour: 20,
            minute: 0,
        };
        assert_eq!(
            relative_when(monday.now_ms + 13 * 60 * 60_000, monday),
            "Tue 9:00 AM"
        );
        let due = LocalClock {
            now_ms: 10,
            weekday: 3,
            hour: 6,
            minute: 0,
        };
        assert_eq!(relative_when(0, due), "now");
        assert_eq!(relative_when(10, due), "now");
        // Leftover seconds must not bump the displayed minute.
        let base = 1_000 * 60_000;
        let mid = LocalClock {
            now_ms: base + 50_000,
            weekday: 3,
            hour: 8,
            minute: 30,
        };
        let nine = (base / 60_000 + 30) * 60_000;
        assert_eq!(relative_when(nine, mid), "today 9:00 AM");
    }

    #[test]
    fn next_today_weekday_and_now() {
        let noon = LocalClock {
            now_ms: 0,
            weekday: 0,
            hour: 11,
            minute: 0,
        };
        assert_eq!(relative_when(60 * 60_000, noon), "today 12:00 PM");
        let late = LocalClock {
            now_ms: 0,
            weekday: 5,
            hour: 23,
            minute: 30,
        };
        assert_eq!(relative_when(60 * 60_000, late), "Sat 12:30 AM");
        let evening = LocalClock {
            now_ms: 0,
            weekday: 4,
            hour: 18,
            minute: 0,
        };
        assert_eq!(relative_when(3 * 60 * 60_000, evening), "today 9:00 PM");
        let midnight = LocalClock {
            now_ms: 0,
            weekday: 2,
            hour: 0,
            minute: 0,
        };
        assert_eq!(relative_when(1, midnight), "today 12:00 AM");
        // What used to read "in 1 day" is the weekday and the clock time.
        let monday = LocalClock {
            now_ms: 0,
            weekday: 1,
            hour: 20,
            minute: 0,
        };
        let line = relative_when(26 * 60 * 60_000, monday);
        assert_eq!(line, "Tue 10:00 PM");
        assert!(
            !line.contains("in 1 day") && !line.contains("in 1h"),
            "{line}"
        );
    }

    #[test]
    fn nl_and_gate() {
        let a = parse_nl_automation("every weekday at 9, summarize the workboard").unwrap();
        assert_eq!(a.schedule, "weekdays");
        assert_eq!(a.time, "09:00");
        let h = parse_nl_automation("heartbeat every 15 min check the board").unwrap();
        assert_eq!(h.schedule, "heartbeat");
        assert_eq!(h.heartbeat_every_min, 15);
        assert!(
            user_asked_to_schedule("remind me every weekday at 9 to summarize the board"),
            "Night compose and an explicit ask still save a job"
        );
        assert!(user_asked_to_schedule(
            "add an automation: heartbeat every 15 min"
        ));
        assert!(
            !user_asked_to_schedule("what is rust"),
            "a normal question must not arm a night job"
        );
        assert!(
            !chat_may_save_automation(
                "how do I check disk",
                "You could heartbeat every 15 min check the board.\nHOST_CMD: df -h\n"
            ),
            "advice that mentions a schedule must not become a live night job"
        );
        assert!(chat_may_save_automation(
            "remind me every weekday at 9",
            "every weekday at 9, summarize the workboard"
        ));
        assert!(skip_automation("", 0));
        assert!(skip_automation("ok", 1));
        assert!(!skip_automation("work to do", 0));
        assert_eq!(night_check_command("  "), None);
        assert_eq!(
            night_check_command("test -f /tmp/ready"),
            Some("test -f /tmp/ready")
        );
        assert_eq!(night_check_exit_code("$ cmd\nexit 0\n"), 0);
        assert_eq!(night_check_exit_code("$ cmd\nexit 1\n"), 1);
        assert_eq!(
            night_check_exit_code("$ cmd\nwould exit 0 if clean\nexit 1 · 4ms\n"),
            1,
            "stdout mentioning exit 0 must not open the night gate"
        );
        assert_eq!(night_check_exit_code("$ cmd\nexit 0 · 3ms\n"), 0);
        assert!(skip_automation("ready", night_check_exit_code("exit 1")));
        assert!(!skip_automation("ready", night_check_exit_code("exit 0")));
        assert_eq!(night_check_stdout("$ cmd\nexit 0 · 3ms\n"), "");
        assert_eq!(
            night_check_stdout("$ cmd\nexit 0 · 3ms\ndirty\n"),
            "dirty\n"
        );
        assert!(skip_night_check_receipt(
            "$ git status --porcelain\nexit 0 · 3ms\n"
        ));
        assert!(!skip_night_check_receipt(
            "$ git status --porcelain\nexit 0 · 3ms\n M src.rs\n"
        ));
        let clock = LocalClock {
            now_ms: 1_000,
            weekday: 3,
            hour: 8,
            minute: 0,
        };
        let scheduled = ensure_automation_schedule(a, clock);
        assert_eq!(scheduled.next_run, Some(1_000 + 60 * 60_000));
        let due = due_automations(
            &[Automation {
                last_reply: String::new(),
                id: "n1".into(),
                name: "now".into(),
                schedule: "daily".into(),
                time: "08:00".into(),
                times: vec![],
                instructions: "check".into(),
                heartbeat_every_min: 0,
                check_command: String::new(),
                gate: Default::default(),
                wait: Default::default(),
                enabled: true,
                last_run: None,
                next_run: Some(500),
                run_count: 0,
                health: Default::default(),
                lifecycle: Default::default(),
            }],
            1_000,
        );
        assert_eq!(due.len(), 1);
        let day = 24 * 3_600_000;
        let mut slow = parse_nl_automation("heartbeat every 5000 min check the board").unwrap();
        slow.enabled = true;
        slow.last_run = Some(1_000);
        let at = LocalClock {
            now_ms: 1_000 + day,
            ..clock
        };
        slow.next_run = Some(compute_next_run(&slow, at));
        assert_eq!(
            slow.next_run,
            Some(1_000 + day),
            "heartbeat gaps cap at a day"
        );
        assert_eq!(
            due_automations(std::slice::from_ref(&slow), 1_000 + day).len(),
            1,
            "a heartbeat is due when its capped next run comes up"
        );
        assert_eq!(
            automation_schedule_label(&slow),
            "every 24h",
            "the label shows the cap"
        );
        assert!(automation_blocked_by_policy(true, true, 3));
        assert!(!automation_blocked_by_policy(false, true, 3));
        assert_eq!(replay_automation_target("replay last"), Some("last"));
        assert_eq!(
            replay_automation_target("every day at 21, replay last"),
            Some("last")
        );
        assert_eq!(replay_automation_target("REPLAY desk-1"), Some("desk-1"));
        assert!(night_counts_run(None), "a chat night job still counts");
        assert!(night_counts_run(Some(true)));
        assert!(
            !night_counts_run(Some(false)),
            "a missing recipe must not consume the night slot"
        );
        assert!(
            !night_check_may_fire(true),
            "a passing check must wait until the cabin is idle"
        );
        assert!(night_check_may_fire(false));
        assert_eq!(replay_automation_target("summarize the workboard"), None);
        let blocked = Automation {
            last_reply: String::new(),
            id: "n0".into(),
            name: "rm".into(),
            schedule: "heartbeat".into(),
            time: "00:00".into(),
            times: vec![],
            instructions: "rm -rf /tmp/x".into(),
            heartbeat_every_min: 15,
            check_command: String::new(),
            gate: Default::default(),
            wait: Default::default(),
            enabled: true,
            last_run: None,
            next_run: Some(500),
            run_count: 0,
            health: Default::default(),
            lifecycle: Default::default(),
        };
        assert!(automation_blocked_by_policy(false, true, 0));
        let skipped = mark_automation_skipped(blocked, 1_000, clock);
        assert_eq!(skipped.run_count, 0);
        assert!(skipped.next_run.unwrap() > 1_000);
        assert!(due_automations(&[skipped], 1_000).is_empty());
        let once = Automation {
            last_reply: String::new(),
            id: "o1".into(),
            name: "once".into(),
            schedule: "once".into(),
            time: "00:00".into(),
            times: vec![],
            instructions: "hello".into(),
            heartbeat_every_min: 0,
            check_command: "test -f /missing".into(),
            gate: Default::default(),
            wait: Default::default(),
            enabled: true,
            last_run: None,
            next_run: Some(500),
            run_count: 0,
            health: Default::default(),
            lifecycle: Default::default(),
        };
        let check_skip = mark_automation_skipped(once.clone(), 1_000, clock);
        assert!(
            check_skip.enabled,
            "a gated skip must not disable once jobs"
        );
        assert_eq!(check_skip.run_count, 0);
        let ran = mark_automation_ran(once, 1_000);
        assert!(!ran.enabled);
        assert_eq!(ran.run_count, 1);
        let monthly = Automation {
            last_reply: String::new(),
            id: "m1".into(),
            name: "month".into(),
            schedule: "monthly".into(),
            time: "09:00".into(),
            times: vec![],
            instructions: "summarize".into(),
            heartbeat_every_min: 0,
            check_command: String::new(),
            gate: Default::default(),
            wait: Default::default(),
            enabled: true,
            last_run: None,
            next_run: None,
            run_count: 0,
            health: Default::default(),
            lifecycle: Default::default(),
        };
        let after = LocalClock {
            now_ms: 1_000,
            weekday: 5,
            hour: 10,
            minute: 0,
        };
        let next = compute_next_run(&monthly, after);
        assert!(
            next >= 1_000 + 29 * 24 * 3_600_000,
            "monthly after today's slot must not become daily: {next}"
        );
    }

    #[test]
    fn teach_once_saves_only_when_the_user_names_a_schedule() {
        assert!(teach_routine("follow along", &[]).is_none());
        assert!(teach_routine("teach this once", &[]).is_none());
        assert!(
            !chat_may_save_automation(
                "how do I check disk",
                "You could heartbeat every 15 min check the board."
            ),
            "a reply that merely mentions a schedule is still not a job"
        );
        let steps = vec!["git status --short".into()];
        let Some(ScheduleRoute::Clock(a)) =
            teach_routine("every weekday at 9, summarize the board", &steps)
        else {
            panic!("a named clock schedule teaches a cabin job");
        };
        assert_eq!(a.schedule, "weekdays");
        assert_eq!(a.time, "09:00");
        assert!(a.instructions.contains("Follow along:"));
        assert!(a.instructions.contains("git status --short"));
        let Some(ScheduleRoute::Interval { interval, prompt }) =
            teach_routine("/loop 30m check deploy", &steps)
        else {
            panic!("/loop still lands on the interval scheduler");
        };
        assert_eq!(interval, "30m");
        assert!(prompt.contains("check deploy"));
        assert!(prompt.contains("git status --short"));
        assert!(!watch_once_keeps_running(false));
        assert!(watch_once_keeps_running(true));
    }

    #[test]
    fn teach_drops_the_internal_rewind_snapshot() {
        let rewind =
            crate::rewind::rewind_copy_cmd("/home/j/.config/GrokHub/rewind/snap", "/home/j/proj");
        let real_cp = "cp notes.md /tmp/notes.md".to_string();
        let steps = vec![rewind.clone(), real_cp.clone(), "git status --short".into()];
        let kept = teachable_steps(&steps);
        assert_eq!(kept, vec![real_cp, "git status --short".to_string()]);
        let Some(ScheduleRoute::Clock(a)) =
            teach_routine("every weekday at 9, summarize the board", &steps)
        else {
            panic!("a named schedule still teaches");
        };
        assert!(!a.instructions.contains("cp -a"), "{}", a.instructions);
        assert!(!a.instructions.contains("rewind"), "{}", a.instructions);
        assert!(a.instructions.contains("cp notes.md /tmp/notes.md"));
        assert!(a.instructions.contains("git status --short"));
        let Some(ScheduleRoute::Clock(only)) =
            teach_routine("every weekday at 9, summarize the board", &[rewind])
        else {
            panic!("the schedule still saves when the only step was a snapshot");
        };
        assert!(
            !only.instructions.contains("cp -a"),
            "{}",
            only.instructions
        );
        assert!(
            !only.instructions.contains("Follow along:"),
            "{}",
            only.instructions
        );
    }

    fn job(id: &str) -> Automation {
        Automation {
            last_reply: String::new(),
            id: id.into(),
            name: "Board summary".into(),
            schedule: "daily".into(),
            time: "09:00".into(),
            times: Vec::new(),
            instructions: "summarize the board".into(),
            heartbeat_every_min: 0,
            check_command: String::new(),
            gate: Default::default(),
            wait: Default::default(),
            enabled: true,
            last_run: None,
            next_run: None,
            run_count: 0,
            health: AutoHealth::default(),
            lifecycle: Default::default(),
        }
    }

    #[test]
    fn an_automation_without_last_reply_loads_and_a_kept_reply_round_trips() {
        let old: Automation = serde_json::from_str(
            r#"{"id":"a","name":"Board summary","schedule":"daily","time":"09:00","instructions":"summarize the board"}"#,
        )
        .expect("an older automations.json row loads");
        assert_eq!(old.last_reply, "");
        let saved = serde_json::to_value(&old).expect("json");
        assert!(saved.get("lastReply").is_none(), "{saved}");

        let kept = keep_automation_reply(job("a"), "  3 new mails, none urgent.\n");
        assert_eq!(kept.last_reply, "3 new mails, none urgent.");
        let saved = serde_json::to_string(&kept).expect("json");
        assert!(
            saved.contains(r#""lastReply":"3 new mails, none urgent.""#),
            "{saved}"
        );
        let back: Automation = serde_json::from_str(&saved).expect("reads back");
        assert_eq!(back, kept);
    }

    #[test]
    fn a_run_with_no_words_keeps_the_last_reply_and_a_long_one_is_clipped() {
        let kept = keep_automation_reply(job("a"), "Disk is 91% full.");
        assert_eq!(
            keep_automation_reply(kept.clone(), "  \n ").last_reply,
            "Disk is 91% full."
        );
        assert_eq!(
            keep_automation_reply(kept, "Disk is fine now.").last_reply,
            "Disk is fine now."
        );
        let long = keep_automation_reply(job("a"), &"x".repeat(AUTO_REPLY_CHARS + 20)).last_reply;
        assert_eq!(long.chars().count(), AUTO_REPLY_CHARS);
        assert!(long.ends_with('…'));
        assert_eq!(
            keep_automation_reply(job("a"), &"y".repeat(AUTO_REPLY_CHARS)).last_reply,
            "y".repeat(AUTO_REPLY_CHARS)
        );
    }

    /// Set as 09:00 at UTC-6, the clock now reads UTC-5: the job moves back
    /// to 09:00 on that clock, before or after the slot. On time, already
    /// due, or a job not tied to a slot, it stays.
    #[test]
    fn a_job_set_before_the_clock_went_forward_moves_back_to_its_slot() {
        const MIN: u64 = 60_000;
        const HOUR: u64 = 60 * MIN;
        // Sunday 14:00 UTC: 09:00 at UTC-5.
        let nine_cdt = 1_805_032_800_000;
        let at = |ms: u64, offset: i32| LocalClock::at_offset(ms, offset);
        let mut daily = job("a");
        daily.next_run = Some(nine_cdt + HOUR);
        assert_eq!(
            slot_moved_earlier(&daily, at(nine_cdt - 30 * MIN, -300)),
            Some(nine_cdt)
        );
        assert_eq!(
            slot_moved_earlier(&daily, at(nine_cdt + 10 * MIN, -300)),
            Some(nine_cdt)
        );
        assert_eq!(
            slot_moved_earlier(&daily, at(nine_cdt - 30 * MIN, -360)),
            None
        );
        // A few seconds off the slot is drift, not a moved clock.
        let mut drift = daily.clone();
        drift.next_run = Some(nine_cdt + 30_000);
        assert_eq!(
            slot_moved_earlier(&drift, at(nine_cdt - 30 * MIN, -300)),
            None
        );
        let mut due = daily.clone();
        due.next_run = Some(nine_cdt - MIN);
        assert_eq!(slot_moved_earlier(&due, at(nine_cdt, -300)), None);
        let mut beat = daily.clone();
        beat.schedule = "heartbeat".into();
        assert_eq!(
            slot_moved_earlier(&beat, at(nine_cdt - 30 * MIN, -300)),
            None
        );
        let mut off = daily.clone();
        off.enabled = false;
        assert_eq!(
            slot_moved_earlier(&off, at(nine_cdt - 30 * MIN, -300)),
            None
        );
    }

    /// Only a job whose slot is still ahead since its next run waits: an
    /// on-time, late or missed slot fires, as do jobs not tied to a slot.
    #[test]
    fn a_job_due_before_its_slot_is_held_only_after_the_clock_moves() {
        const MIN: u64 = 60_000;
        const HOUR: u64 = 60 * MIN;
        // Sunday 14:00:30 UTC.
        let utc_14 = 1_825_596_030_000;
        let mut daily = job("a");
        daily.next_run = Some(utc_14 - 30_000);
        // Set as 09:00 at UTC-5; the clock now reads 08:00 at UTC-6.
        let at = |ms: u64, offset: i32| LocalClock::at_offset(ms, offset);
        assert!(due_before_its_slot(&daily, at(utc_14, -360)));
        assert!(due_before_its_slot(&daily, at(utc_14 + 59 * MIN, -360)));
        assert!(!due_before_its_slot(&daily, at(utc_14 + HOUR, -360)));
        // On time, and an hour late, it fires.
        assert!(!due_before_its_slot(&daily, at(utc_14, -300)));
        assert!(!due_before_its_slot(&daily, at(utc_14 + HOUR, -300)));
        // Missed for a day while the app was closed: it fires.
        let mut missed = daily.clone();
        missed.next_run = Some(utc_14 - 24 * HOUR);
        assert!(!due_before_its_slot(&missed, at(utc_14, -360)));
        // 08:00 is a slot of its own.
        let mut twice = daily.clone();
        twice.times = vec!["08:00".into(), "09:00".into()];
        assert!(!due_before_its_slot(&twice, at(utc_14, -360)));
        // Not due yet, a heartbeat, a once job and a waiting job never wait here.
        assert!(!due_before_its_slot(&daily, at(utc_14 - 31_000, -360)));
        for schedule in ["heartbeat", "once", "monthly"] {
            let other = Automation {
                schedule: schedule.into(),
                ..daily.clone()
            };
            assert!(!due_before_its_slot(&other, at(utc_14, -360)), "{schedule}");
        }
        let mut waits = daily.clone();
        waits.wait.kind = "event_stream".into();
        waits.wait.source = "disk".into();
        assert!(!due_before_its_slot(&waits, at(utc_14, -360)));
    }

    #[test]
    fn older_automations_json_loads_clear_and_clear_is_not_written() {
        let old = r#"[{"id":"a","name":"n","schedule":"daily","time":"09:00","instructions":"x","enabled":true,"runCount":3}]"#;
        let list: Vec<Automation> = serde_json::from_str(old).expect("old file loads");
        assert!(list[0].health.is_clear());
        let back = serde_json::to_string(&list[0]).unwrap();
        assert!(!back.contains("health"), "{back}");
        let failed = mark_automation_failed(list[0].clone(), "boom");
        let json = serde_json::to_string(&failed).unwrap();
        assert!(json.contains(r#""outcome":"failed""#), "{json}");
        let again: Automation = serde_json::from_str(&json).unwrap();
        assert_eq!(again.health, failed.health);
    }

    #[test]
    fn failures_streak_and_a_good_run_clears_them() {
        let a = mark_automation_ran(job("a"), 1_000);
        assert_eq!(a.health.outcome, AutoOutcome::Started);
        assert!(automation_health_line(&a).is_none());
        let a = mark_automation_failed(a, "Error: credit limit reached\nmore detail");
        assert_eq!(a.health.error, "credit limit reached");
        assert_eq!(
            automation_health_line(&a).as_deref(),
            Some("Last run failed — credit limit reached")
        );
        let a = mark_automation_failed(a, "");
        assert_eq!(a.health.fail_streak, 2);
        assert_eq!(
            automation_health_line(&a).as_deref(),
            Some("Failed 2 times in a row — Run failed")
        );
        let stopped = mark_automation_stopped(a.clone());
        assert_eq!(stopped.health.fail_streak, 2, "a halt is not a success");
        assert!(automation_health_line(&stopped).is_none());
        let ok = mark_automation_ok(a, crate::automation_wait::Delivery::Landed);
        assert!(ok.health.fail_streak == 0 && ok.health.error.is_empty());
        assert!(automation_health_line(&ok).is_none());
        let long = mark_automation_failed(job("b"), &"x".repeat(500));
        assert_eq!(long.health.error.chars().count(), AUTO_ERROR_CHARS);
        assert!(long.health.error.ends_with('…'));
    }

    /// L3: delivered means the run's result reached where it goes and that
    /// place took it. A good run whose result went nowhere is healthy, but
    /// not delivered and not complete.
    #[test]
    fn a_good_run_is_delivered_only_when_its_result_landed() {
        use crate::automation_wait::{Delivery, LifePhase};
        let landed = mark_automation_ok(mark_automation_ran(job("a"), 1_000), Delivery::Landed);
        assert_eq!(
            (
                landed.lifecycle.run,
                landed.lifecycle.delivery,
                landed.lifecycle.completion
            ),
            (LifePhase::Ok, LifePhase::Ok, LifePhase::Ok)
        );
        let lost = mark_automation_ok(mark_automation_ran(job("b"), 1_000), Delivery::Lost);
        assert_eq!(
            (
                lost.lifecycle.run,
                lost.lifecycle.delivery,
                lost.lifecycle.completion
            ),
            (LifePhase::Ok, LifePhase::Failed, LifePhase::Failed)
        );
        assert!(
            automation_health_line(&lost).is_none(),
            "the run itself was fine"
        );
    }

    /// A good run with nowhere to hand its result on (a script-only job) is
    /// complete, and its delivery reads neither ok nor failed.
    #[test]
    fn a_good_run_with_no_destination_is_complete_and_not_failed() {
        use crate::automation_wait::{lifecycle_line, Delivery, LifePhase};
        let a = mark_automation_ok(
            mark_automation_ran(job("c"), 1_000),
            Delivery::NoDestination,
        );
        assert_eq!(
            (
                a.lifecycle.run,
                a.lifecycle.delivery,
                a.lifecycle.completion
            ),
            (LifePhase::Ok, LifePhase::None, LifePhase::Ok)
        );
        assert_eq!(
            lifecycle_line(&a.lifecycle).as_deref(),
            Some("run ok · delivery — · completion ok")
        );
    }

    /// The fields an edit re-parses: what the schedule is and what the job asks.
    fn schedule_of(a: &Automation) -> (String, String, u32, String, String) {
        (
            a.schedule.clone(),
            a.time.clone(),
            a.heartbeat_every_min,
            a.name.clone(),
            a.instructions.clone(),
        )
    }

    #[test]
    fn describe_round_trips_typed_jobs_through_the_parser() {
        for typed in [
            "every weekday at 9am summarize my inbox",
            "every day at 9:30 pm back up the notes",
            "heartbeat every 30 min check the build",
        ] {
            let job = parse_nl_automation(typed).expect("typed");
            let text = describe_automation(&job).expect("describable");
            assert_eq!(text, typed);
            let again = parse_nl_automation(&text).expect("again");
            assert_eq!(schedule_of(&again), schedule_of(&job), "{typed}");
        }
    }

    #[test]
    fn describe_writes_the_when_for_a_cabin_job() {
        let mut board = job("a");
        board.schedule = "weekdays".into();
        board.time = "13:05".into();
        let text = describe_automation(&board).expect("weekday");
        assert_eq!(text, "every weekday at 1:05pm summarize the board");
        assert_eq!(
            schedule_of(&parse_nl_automation(&text).expect("parse")),
            (
                "weekdays".to_string(),
                "13:05".to_string(),
                0,
                "summarize the board".to_string(),
                "every weekday at 1:05pm summarize the board".to_string()
            )
        );

        let mut midnight = job("b");
        midnight.time = "00:00".into();
        assert_eq!(
            describe_automation(&midnight).as_deref(),
            Some("every day at 12am summarize the board")
        );
        assert_eq!(
            parse_nl_automation("every day at 12am summarize the board")
                .expect("midnight")
                .time,
            "00:00"
        );

        let mut beat = job("c");
        beat.schedule = "heartbeat".into();
        beat.heartbeat_every_min = 45;
        let text = describe_automation(&beat).expect("heartbeat");
        assert_eq!(text, "heartbeat every 45 min summarize the board");
        let again = parse_nl_automation(&text).expect("parse");
        assert_eq!(
            (again.schedule.as_str(), again.heartbeat_every_min),
            ("heartbeat", 45)
        );
    }

    #[test]
    fn describe_swaps_a_stale_when_and_skips_what_words_cannot_say() {
        // Typed for 9am, moved to 7am in the cabin: the box says 7am once.
        let mut moved = parse_nl_automation("every weekday at 9am summarize my inbox").expect("a");
        moved.time = "07:00".into();
        assert_eq!(
            describe_automation(&moved).as_deref(),
            Some("every weekday at 7am summarize my inbox")
        );
        let mut slower = parse_nl_automation("heartbeat every 30 min check the build").expect("b");
        slower.heartbeat_every_min = 60;
        assert_eq!(
            describe_automation(&slower).as_deref(),
            Some("heartbeat every 60 min check the build")
        );

        let mut weekly = job("w");
        weekly.schedule = "weekly".into();
        assert_eq!(describe_automation(&weekly), None);
        let mut twice = job("t");
        twice.times = vec!["07:00".into(), "19:00".into()];
        assert_eq!(describe_automation(&twice), None);
    }

    #[test]
    fn typed_schedules_keep_their_units_and_named_times() {
        let every = |when: &str| {
            parse_nl_automation(&format!("heartbeat every {when} check the build"))
                .expect(when)
                .heartbeat_every_min
        };
        assert_eq!(every("2 hours"), 120);
        assert_eq!(every("2h"), 120);
        assert_eq!(every("3hrs,"), 180);
        assert_eq!(every("60,"), 60);
        assert_eq!(every("45 minutes:"), 45);
        assert_eq!(every("hour"), 60);
        assert_eq!(every("1.5 hours"), 90);
        assert_eq!(every("1h30m"), 90);
        assert_eq!(every("1 hour 30 minutes"), 90);
        assert_eq!(every("1 day"), 1440);
        let at = |when: &str| {
            let a =
                parse_nl_automation(&format!("every day at {when} check the build")).expect(when);
            (a.time, a.name)
        };
        let want = |t: &str| (t.to_string(), "check the build".to_string());
        assert_eq!(at("noon"), want("12:00"));
        assert_eq!(at("midnight,"), want("00:00"));
        assert_eq!(at("6:30p.m."), want("18:30"));
        assert_eq!(at("7 a.m.,"), want("07:00"));
        assert_eq!(at("9:15:"), want("09:15"));
        assert_eq!(at("8 o'clock"), want("08:00"));
        assert_eq!(at("6 in the evening"), want("18:00"));
    }
}
