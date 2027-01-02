//! 3D printer tools: see, check, and, on a person's tap, run a printer.
//!
//! Finding, status and the checks before a print only read, so background
//! work may use them. Everything in [`PHYSICAL`] changes a printer or what
//! Nyx may reach, and runs only from the chat a person is in at this
//! computer: [`here`] refuses a background job, a helper, a routine and a
//! paired browser's run, whatever Always, a saved rule or the gate said.
//!
//! What heats, moves or changes a print also needs a tap on a card that
//! names it. The tap is the only place a [`UserTap`] is made, one tap runs
//! one command, and nothing here is ever sent twice.

use std::collections::{BTreeMap, BTreeSet};
use std::io::BufReader;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use nyx_core::creality::{
    self, Action, ActionPermit, Axes, BoxKind, ControlError, Feed, Fingerprint, Fleet,
    FleetPrinter, JobFacts, Link, Pace, Ports, PreflightAsk, Receipt, SlotPlan, SlotRef, SlotState,
    SlotWatch, Snapshot, StartPermit, Target, UserTap, Verdict,
};
use serde::Serialize;
use serde_json::{json, Value};

use super::{reach, str_field, ToolCtx, ToolOutput, ToolSet};
use crate::mcp;
use crate::web_origin::{self, RunOrigin};

#[path = "print3d_ledger.rs"]
pub mod ledger;
#[path = "print3d_prepare.rs"]
pub mod prepare;
#[path = "print3d_tune.rs"]
pub mod tune;

pub const PRINTERS: &str = "print3d_printers";
pub const STATUS: &str = "print3d_status";
pub const PREFLIGHT: &str = "print3d_preflight";
pub const ADD: &str = "print3d_add";
pub const UPLOAD: &str = "print3d_upload";
pub const START: &str = "print3d_start";
pub const CONTROL: &str = "print3d_control";

/// The tools that act. [`crate::gate::is_physical`] reads this list.
pub const PHYSICAL: [&str; 4] = [ADD, UPLOAD, START, CONTROL];

const CARD: &str = "3D printer";
/// A sliced file past this is not sent from here.
const MAX_FOUND: usize = 16;
const MAX_FILE: u64 = 1024 * 1024 * 1024;

#[cfg(test)]
#[derive(Clone)]
struct WatchExits(Arc<(Mutex<usize>, std::sync::Condvar)>);

#[cfg(test)]
impl Default for WatchExits {
    fn default() -> Self {
        Self(Arc::new((Mutex::new(0), std::sync::Condvar::new())))
    }
}

#[cfg(test)]
struct ExitSignal(WatchExits);

#[cfg(test)]
impl Drop for ExitSignal {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.0 .0;
        let mut exited = lock.lock().unwrap_or_else(|e| e.into_inner());
        *exited += 1;
        cvar.notify_all();
    }
}

/// What this app remembers about printers between calls. None of it is
/// saved: after a restart the checks run again.
#[derive(Default)]
struct Bench {
    /// What an uploaded file needs, by chat and printer.
    jobs: BTreeMap<(String, String), (String, JobFacts)>,
    /// Checks that passed and have not started a print, by chat and printer,
    /// with the lines their card shows.
    receipts: BTreeMap<(String, String), (Receipt, String, u64)>,
    /// Counts, by address, what changed at a printer: a new file, a new name.
    /// Checks from before the count moved are void, even once their card is
    /// up.
    changes: BTreeMap<String, u64>,
    /// Counts each printer's starts, so an older print's watch ends when a
    /// newer print begins.
    starts: BTreeMap<String, u64>,
    /// The spools each printer's last started print should use.
    plans: BTreeMap<String, SlotPlan>,
    /// How the watch over that print ended, when it ended badly.
    watched: BTreeMap<String, String>,
    /// USB printers a person let Nyx connect to since the app started.
    usb: BTreeSet<PathBuf>,
    /// Addresses a file or a start is on its way to.
    busy: BTreeSet<String>,
    #[cfg(test)]
    closed: bool,
    #[cfg(test)]
    watchers: Vec<std::thread::JoinHandle<()>>,
    #[cfg(test)]
    watch_exits: WatchExits,
}

static BENCH: Mutex<Option<Bench>> = Mutex::new(None);

#[cfg(test)]
thread_local! {
    static SCOPED_BENCH: std::cell::RefCell<Option<Arc<Mutex<Bench>>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) struct BenchGuard {
    own: Option<Arc<Mutex<Bench>>>,
    prev: Option<Arc<Mutex<Bench>>>,
}

#[cfg(test)]
impl BenchGuard {
    pub(super) fn fresh() -> Self {
        let own = Arc::new(Mutex::new(Bench::default()));
        let prev = SCOPED_BENCH.with(|slot| slot.borrow_mut().replace(Arc::clone(&own)));
        Self {
            own: Some(own),
            prev,
        }
    }

    fn attach(bench: Arc<Mutex<Bench>>) -> Self {
        let prev = SCOPED_BENCH.with(|slot| slot.borrow_mut().replace(bench));
        Self { own: None, prev }
    }

    pub(super) fn stop_watchers(&self) {
        let Some(own) = &self.own else {
            return;
        };
        let watchers = {
            let mut b = own.lock().unwrap_or_else(|e| e.into_inner());
            b.closed = true;
            std::mem::take(&mut b.watchers)
        };
        for handle in watchers {
            let _ = handle.join();
        }
    }

    pub(super) fn wait_watch_exits(&self, count: usize, timeout: std::time::Duration) -> bool {
        let Some(own) = &self.own else {
            return false;
        };
        let exits = own
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .watch_exits
            .0
            .clone();
        let (lock, cvar) = &*exits;
        let deadline = Instant::now() + timeout;
        let mut exited = lock.lock().unwrap_or_else(|e| e.into_inner());
        while *exited < count {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if left.is_zero() {
                return false;
            }
            let (guard, wait) = cvar
                .wait_timeout(exited, left)
                .unwrap_or_else(|e| e.into_inner());
            exited = guard;
            if wait.timed_out() && *exited < count {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
impl Drop for BenchGuard {
    fn drop(&mut self) {
        self.stop_watchers();
        SCOPED_BENCH.with(|slot| *slot.borrow_mut() = self.prev.take());
    }
}

impl Bench {
    /// Void every check and remembered file for the printer called `name` at
    /// `at`, in every chat and under every name it is saved as.
    fn changed(&mut self, name: &str, at: &str) {
        *self.changes.entry(at.to_string()).or_default() += 1;
        self.receipts
            .retain(|(_, n), (r, ..)| n != name && place(r.printer().0) != at);
        self.jobs.retain(|(_, n), _| n != name);
    }

    fn count(&self, at: &str) -> u64 {
        self.changes.get(at).copied().unwrap_or(0)
    }
}

/// Holds a printer while a file or a start is on its way to it, so neither
/// crosses the other.
struct Busy(String);

impl Busy {
    fn hold(name: &str, at: String) -> Result<Self, String> {
        if bench(|b| b.busy.insert(at.clone())) {
            Ok(Self(at))
        } else {
            Err(busy(name))
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        bench(|b| b.busy.remove(&self.0));
    }
}

fn busy(name: &str) -> String {
    format!("A file or a start is on its way to {name} from Nyx right now, so nothing was started. Wait for it to end.")
}

fn bench<R>(use_it: impl FnOnce(&mut Bench) -> R) -> R {
    #[cfg(test)]
    if let Some(scoped) = SCOPED_BENCH.with(|slot| slot.borrow().clone()) {
        let mut held = scoped.lock().unwrap_or_else(|e| e.into_inner());
        return use_it(&mut held);
    }
    let mut held: MutexGuard<'_, Option<Bench>> = BENCH.lock().unwrap_or_else(|e| e.into_inner());
    use_it(held.get_or_insert_with(Bench::default))
}

/// Whether the person has a printer for the other tools to talk to.
pub fn known() -> bool {
    let config = crate::perm::config_dir();
    !Fleet::load(&config)
        .unwrap_or_default()
        .known(&config)
        .is_empty()
}

/// Why this call may not act, if it may not. This is the last check before
/// a printer, below the gate and every rule a person or a mode can set.
fn here(ctx: &ToolCtx<'_>, set: Option<&ToolSet>) -> Result<(), String> {
    let only = "3D printer actions run only when you ask for them in a chat at this computer";
    if !mcp::attended() || ctx.session.is_none() {
        return Err(format!(
            "{only}. Nobody is here to say yes, so nothing was sent."
        ));
    }
    if set.is_some_and(|s| !s.is_full()) {
        return Err(format!(
            "{only}. This is a job with its own tool list, so nothing was sent."
        ));
    }
    if ctx.owner.is_some() {
        return Err(format!("{only}. A helper can't, so nothing was sent."));
    }
    if web_origin::of(ctx.session) == RunOrigin::Browser {
        return Err(format!(
            "{only}. This one came from a paired browser, so nothing was sent."
        ));
    }
    Ok(())
}

/// What a tool changed, for the desktop to read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Area {
    /// The saved printers.
    Printers,
    /// What a printer holds or does.
    Prints,
    /// The filament ledger and the known-good copies.
    Ledger,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrintLabChange {
    pub tool: String,
    pub area: Area,
}

type ChangeObserver = Arc<dyn Fn(&PrintLabChange) + Send + Sync>;

static CHANGES: Mutex<Option<ChangeObserver>> = Mutex::new(None);

/// Registers the desktop's listener for what these tools change.
pub fn set_change_observer(observer: ChangeObserver) {
    *CHANGES.lock().unwrap_or_else(|e| e.into_inner()) = Some(observer);
}

fn changed(tool: &str, area: Area) {
    let change = PrintLabChange {
        tool: tool.into(),
        area,
    };
    #[cfg(test)]
    tests::record(&change);
    let observer = CHANGES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(observer) = observer {
        observer(&change);
    }
}

pub fn run(ctx: &ToolCtx<'_>, set: Option<&ToolSet>, name: &str, args: &Value) -> ToolOutput {
    run_at(ctx, set, name, args, Pace::default())
}

fn run_at(
    ctx: &ToolCtx<'_>,
    set: Option<&ToolSet>,
    name: &str,
    args: &Value,
    pace: Pace,
) -> ToolOutput {
    if PHYSICAL.contains(&name) {
        if let Err(why) = here(ctx, set) {
            return ToolOutput::err(why);
        }
    }
    let done = match name {
        PRINTERS => printers(args),
        STATUS => status(args),
        PREFLIGHT => preflight(ctx, args),
        ADD => add(args),
        UPLOAD => upload(ctx, args),
        START => start(ctx, args, pace),
        CONTROL => control(ctx, args, pace),
        other => Err(format!("unknown tool `{other}`")),
    };
    match name {
        ADD if done.is_ok() => changed(name, Area::Printers),
        UPLOAD if done.is_ok() => changed(name, Area::Prints),
        // One with no answer may have gone through, so look again either way.
        START | CONTROL => changed(name, Area::Prints),
        _ => {}
    }
    // A plain error: no kind, so the loop never tries the call again.
    match done {
        Ok(text) => ToolOutput::ok(text),
        Err(why) => ToolOutput::err(why),
    }
}

// --- Which printer ---

/// The saved printer the call names, or the only one there is.
fn printer(args: &Value) -> Result<(String, Target), String> {
    let config = crate::perm::config_dir();
    let all = Fleet::load(&config)?.known(&config);
    let wanted = str_field(args, "printer");
    if all.is_empty() {
        return Err(format!(
            "No 3D printer is saved yet. Find one with {PRINTERS} and save it with {ADD}."
        ));
    }
    let names = || {
        let names: Vec<&str> = all.iter().map(|(n, _)| n.as_str()).collect();
        names.join(", ")
    };
    if wanted.is_empty() && all.len() > 1 {
        return Err(format!("Which printer? Saved: {}.", names()));
    }
    all.iter()
        .find(|(n, _)| wanted.is_empty() || n.eq_ignore_ascii_case(&wanted))
        .cloned()
        .ok_or_else(|| format!("No saved printer is called {wanted:?}. Saved: {}.", names()))
}

/// Read a printer. A USB one only once a person let Nyx connect to it:
/// opening the port can restart a board that is printing.
fn look(target: &Target) -> Result<Snapshot, String> {
    usb_open(target)?;
    creality::snapshot(target)
}

fn usb_open(target: &Target) -> Result<(), String> {
    match &target.link {
        Link::Usb { path } if !bench(|b| b.usb.contains(path)) => Err(format!(
            "That printer is on USB, and connecting can restart one that is printing. Connect it first with {ADD}."
        )),
        _ => Ok(()),
    }
}

/// A printer's or file's own words, kept to one line of a card.
fn line(text: &str) -> String {
    one_line(text, 80)
}

fn one_line(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| !creality::hides(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect()
}

// --- Reading ---

fn printers(args: &Value) -> Result<String, String> {
    let config = crate::perm::config_dir();
    let saved = Fleet::load(&config)?.known(&config);
    let mut out: Vec<String> = saved
        .iter()
        .map(|(name, target)| match &target.link {
            Link::Lan { ip, .. } => format!("Saved: {name} at {ip}"),
            Link::Usb { path } => format!("Saved: {name} on {}", path.display()),
        })
        .collect();
    if args.get("find").and_then(Value::as_bool) == Some(true) {
        let mut found = creality::discover(creality::SCAN_WINDOW)?;
        // Anything on the network can announce itself, so look at a few.
        found.truncate(MAX_FOUND);
        let lines: Vec<String> = std::thread::scope(|s| {
            let asked: Vec<_> = found.iter().map(|f| s.spawn(|| found_line(f))).collect();
            asked.into_iter().filter_map(|a| a.join().ok()).collect()
        });
        if lines.is_empty() {
            out.push("No printer announced itself on this network. One can still be saved by its IP address.".into());
        } else {
            // These names come from whatever is on the network.
            out.push(super::fence::fence("network", &lines.join("\n")));
        }
    }
    if out.is_empty() {
        out.push("No 3D printer is saved. Set find to look on this network.".into());
    }
    Ok(out.join("\n"))
}

fn found_line(f: &creality::Found) -> String {
    let target = Target {
        link: lan(f.ip),
        key: None,
    };
    let what = match creality::probe(&target) {
        Ok(p) => {
            let model = p
                .model
                .as_deref()
                .map_or(String::new(), |m| format!(" {}", line(m)));
            format!("{}{model}", p.bucket.label())
        }
        Err(why) => why.to_string(),
    };
    format!("Found: {} at {}: {what}", line(&f.name), f.ip)
}

fn status(args: &Value) -> Result<String, String> {
    let (name, target) = printer(args)?;
    let now = look(&target)?;
    let mut out = vec![format!("{name}: {}", summary(&now))];
    let t = &now.telemetry;
    for (what, temp) in [("Nozzle", t.nozzle), ("Bed", t.bed), ("Chamber", t.chamber)] {
        if let Some(temp) = temp {
            out.push(format!(
                "{what}: {:.0} °C, set to {:.0}",
                temp.now, temp.target
            ));
        }
    }
    if let Some(cfs) = &now.cfs {
        for b in &cfs.boxes {
            let kind = match b.kind {
                BoxKind::Cfs => "CFS",
                BoxKind::SpoolHolder => "Spool holder",
                BoxKind::Unknown => "Unknown box",
            };
            for s in &b.slots {
                let what = match s.state {
                    SlotState::Empty => "empty".to_string(),
                    _ => format!("{} {}", line(&s.material), s.color.as_deref().unwrap_or("")),
                };
                let left = match (s.state, s.percent) {
                    (SlotState::Rfid, Some(p)) => format!(", {p:.0} % left"),
                    _ => String::new(),
                };
                let now = if s.selected { ", feeding now" } else { "" };
                out.push(format!("{kind} {}: {what}{left}{now}", s.at));
            }
        }
    }
    let (plan, watched) = bench(|b| (b.plans.get(&name).cloned(), b.watched.get(&name).cloned()));
    if let Some(at) = plan.and_then(|p| creality::slot_fault(&now, &p)) {
        out.push(format!(
            "Warning: it is feeding from {at}, which is not a spool this print was started with. Pause it."
        ));
    }
    out.extend(watched);
    Ok(out.join("\n"))
}

/// `Creality OS F008, printing cube.gcode, 42 %, layer 12 of 200, 13 min left`.
fn summary(now: &Snapshot) -> String {
    let t = &now.telemetry;
    let mut out = now.fingerprint.bucket.label().to_string();
    if let Some(model) = &now.fingerprint.model {
        out.push_str(&format!(" {}", line(model)));
    }
    out.push_str(&format!(", {}", t.state.label()));
    if let Some(file) = t.file.as_deref().filter(|_| t.state.busy()) {
        out.push_str(&format!(" {}", line(file)));
    }
    if t.state.busy() {
        if let Some(p) = t.progress_pct {
            out.push_str(&format!(", {p:.0} %"));
        }
        if let (Some(at), Some(all)) = (t.layer, t.layers) {
            out.push_str(&format!(", layer {at} of {all}"));
        }
        if let Some(secs) = t.eta_secs {
            out.push_str(&format!(", {} min left", secs.div_ceil(60)));
        }
    }
    if let Some(why) = &t.message {
        out.push_str(&format!(". It says: {}", line(why)));
    }
    out
}

// --- The checks before a print ---

fn preflight(ctx: &ToolCtx<'_>, args: &Value) -> Result<String, String> {
    let (name, target) = printer(args)?;
    usb_open(&target)?;
    let file = str_field(args, "file");
    let key = (ctx.session.unwrap_or("").to_string(), name.clone());
    let at = place(&target);
    if bench(|b| b.busy.contains(&at)) {
        return Err(busy(&name));
    }
    let (job, count) = bench(|b| {
        // New checks replace old ones, passed or not.
        b.receipts.remove(&key);
        let job = b.jobs.get(&key).filter(|(of, _)| *of == file);
        (job.map(|(_, job)| job.clone()), b.count(&at))
    });
    let ask = PreflightAsk {
        file,
        job,
        feed: feed(args)?,
        skip_self_test: args.get("skip_self_test").and_then(Value::as_bool) == Some(true),
    };
    let done = creality::preflight(&target, ask)?;
    let checks: Vec<String> = done
        .checks
        .iter()
        .map(|c| {
            let how = match c.verdict {
                Verdict::Pass => "OK",
                Verdict::Confirm => "The person confirms",
                Verdict::Fail => "FAILED",
            };
            format!("{how} | {}: {}", c.what, one_line(&c.detail, 240))
        })
        .collect();
    let checks = checks.join("\n");
    let Some(receipt) = done.receipt else {
        return Err(format!("{name} can't start this print yet.\n{checks}"));
    };
    let lines: Vec<String> = done
        .checks
        .iter()
        .filter(|c| c.what != "File")
        .map(|c| match c.verdict {
            Verdict::Confirm => format!("• You confirm: {}", one_line(&c.detail, 240)),
            _ => format!("• {}: {}", c.what, one_line(&c.detail, 240)),
        })
        .collect();
    bench(|b| b.receipts.insert(key, (receipt, lines.join("\n"), count)));
    Ok(format!(
        "{name} is ready to start.\n{checks}\nCall {START} next: it shows these on a card, and the print starts only when the person presses Start print there."
    ))
}

fn feed(args: &Value) -> Result<Feed, String> {
    if args.get("spool_holder").and_then(Value::as_bool) == Some(true) {
        return Ok(Feed::SpoolHolder);
    }
    let Some(rows) = args.get("slots").and_then(Value::as_array) else {
        return Ok(Feed::Auto);
    };
    rows.iter()
        .map(|row| {
            let n = |key: &str| row.get(key).and_then(Value::as_i64);
            // The model counts from 1, the way the printer's screen does.
            let filament = n("filament")?.checked_sub(1)?;
            Some((
                u8::try_from(filament).ok()?,
                SlotRef {
                    box_id: n("box")?,
                    slot_id: n("slot")?.checked_sub(1)?,
                },
            ))
        })
        .collect::<Option<Vec<_>>>()
        .map(Feed::Slots)
        .ok_or_else(|| "Each slots entry needs filament, box and slot numbers.".into())
}

// --- Acting ---

/// Where a printer is, for a card.
fn place(target: &Target) -> String {
    match &target.link {
        Link::Lan { ip, .. } => ip.to_string(),
        Link::Usb { path } => one_line(&path.to_string_lossy(), 80),
    }
}

fn lan(ip: IpAddr) -> Link {
    Link::Lan {
        ip,
        ports: Ports::default(),
    }
}

fn add(args: &Value) -> Result<String, String> {
    let name = line(&str_field(args, "name")).trim().to_string();
    if name.is_empty() {
        return Err("Give the printer a name.".into());
    }
    let (address, usb) = (str_field(args, "address"), str_field(args, "usb"));
    let link = match (address.is_empty(), usb.is_empty()) {
        (false, true) => lan(address
            .parse()
            .map_err(|_| "Give the printer's IP address, like 192.168.1.40.".to_string())?),
        (true, false) => Link::Usb { path: usb.into() },
        _ => return Err("Give the printer's IP address or its USB port, not both.".into()),
    };
    let mut target = Target { link, key: None };
    let config = crate::perm::config_dir();
    let mut fleet = Fleet::load(&config)?;
    let old = fleet
        .known(&config)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(&name));
    let was = old.as_ref().map(|(n, t)| (n.clone(), place(t)));
    let at = place(&target);
    if let Some((_, old)) = old.filter(|(_, old)| old.link != target.link) {
        let ask = format!(
            "Point {name} at another printer?\n\n• Now: {}\n• New: {}",
            place(&old),
            place(&target)
        );
        if !mcp::confirm(CARD, &ask, "Change it") {
            return Err(format!("The person didn't change it. {name} is as it was."));
        }
    }
    if let Link::Usb { path } = &target.link {
        let ask = format!(
            "Connect to {name} on {}?\n\n• Connecting over USB can restart an older printer, so do this only while it isn't printing.",
            line(&path.to_string_lossy())
        );
        if !mcp::confirm(CARD, &ask, "Connect") {
            return Err("The person didn't connect it. Nothing was opened.".into());
        }
    }
    if args.get("octoprint").and_then(Value::as_bool) == Some(true) {
        target.key = mcp::ask_secret(
            CARD,
            "Paste this OctoPrint's API key. It is in OctoPrint under Settings, Application Keys.",
            "API key",
        );
    }
    let print = creality::probe(&target).map_err(|e| e.to_string())?;
    if print.bucket == creality::Bucket::Halot {
        target.key = mcp::ask_secret(
            CARD,
            "Type the password on this Halot printer's screen, or paste its access token, to see, send files to, pause and start its prints.",
            "Password or token",
        );
    }
    if let Link::Usb { path } = &target.link {
        bench(|b| b.usb.insert(path.clone()));
    }
    fleet.put(FleetPrinter {
        name: name.clone(),
        link: target.link,
        key: target.key,
    });
    fleet.save(&config)?;
    bench(|b| {
        // The saved name may have been typed in another case.
        for (name, at) in was.iter().chain([&(name.clone(), at)]) {
            b.changed(name, at);
            b.plans.remove(name);
        }
    });
    let model = print
        .model
        .map_or(String::new(), |m| format!(" It calls itself {}.", line(&m)));
    Ok(format!(
        "Saved {name}. It speaks {}.{model}",
        print.bucket.label()
    ))
}

fn upload(ctx: &ToolCtx<'_>, args: &Value) -> Result<String, String> {
    let (name, target) = printer(args)?;
    usb_open(&target)?;
    let path = reach(ctx.workspace, &str_field(args, "path"))?;
    let file = match str_field(args, "name") {
        n if n.is_empty() => path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string(),
        n => n,
    };
    let (bytes, job) = read_sliced(&path)?;
    let key = (ctx.session.unwrap_or("").to_string(), name.clone());
    // Checks don't outlive a new file, in any chat, nor do any that ran while
    // it was on its way.
    let at = place(&target);
    let held = Busy::hold(&name, at.clone())?;
    bench(|b| b.changed(&name, &at));
    let sent = creality::upload(&target, &file, &bytes);
    bench(|b| b.changed(&name, &at));
    drop(held);
    sent.map_err(|e| e.to_string())?;
    let uses = match &job {
        Some(job) => job
            .tools
            .iter()
            .map(|t| {
                format!(
                    "Filament {}: {} {}{}",
                    u16::from(t.tool) + 1,
                    line(t.material.as_deref().unwrap_or("unknown")),
                    t.color.as_deref().unwrap_or(""),
                    t.grams.map_or(String::new(), |g| format!(", {g:.0} g")),
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        None => "The file doesn't say what filament it needs.".into(),
    };
    if let Some(job) = job {
        bench(|b| b.jobs.insert(key, (file.clone(), job)));
    }
    Ok(format!(
        "{file} is on {name}. Nothing was started.\n{uses}\nRun {PREFLIGHT} next."
    ))
}

fn read_sliced(path: &Path) -> Result<(Vec<u8>, Option<JobFacts>), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err("That is not a sliced file under 1 GB.".into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let job = JobFacts::from_gcode(BufReader::new(&bytes[..])).map_err(|e| e.to_string())?;
    Ok((bytes, job))
}

fn start(ctx: &ToolCtx<'_>, args: &Value, pace: Pace) -> Result<String, String> {
    let (name, saved) = printer(args)?;
    let key = (ctx.session.unwrap_or("").to_string(), name.clone());
    // Taken out before the card goes up: whatever happens next, these checks
    // start at most one print.
    let (receipt, checks, count) = bench(|b| b.receipts.remove(&key)).ok_or_else(|| {
        format!(
            "There are no fresh checks for {name}, so nothing was started. Run {PREFLIGHT} first."
        )
    })?;
    // Whole: the checks turned down a name too long for a card.
    let file = one_line(receipt.file(), usize::MAX);
    let (target, seen) = (receipt.printer().0.clone(), receipt.printer().1.clone());
    if saved != target {
        return Err(format!(
            "{name} is at another address now, so nothing was started. Run {PREFLIGHT} again."
        ));
    }
    let plan = receipt.slot_plan();
    let shown = Instant::now();
    if !mcp::confirm(
        CARD,
        &format!(
            "Start printing {file} on {name}?\n\n• Printer: {}\n{checks}",
            place(&target)
        ),
        "Start print",
    ) {
        return Err(format!(
            "The person didn't start it, so nothing was sent to {name}. Don't ask again unless they do."
        ));
    }
    let at = place(&target);
    let held = Busy::hold(&name, at.clone())?;
    if bench(|b| b.count(&at)) != count {
        return Err(format!(
            "A file or the address of {name} changed while the card was up, so nothing was started. Run {PREFLIGHT} again."
        ));
    }
    let sent = StartPermit::new(receipt, UserTap::on_card(shown))
        .and_then(|permit| creality::start(permit, pace, ctx.stop));
    drop(held);
    // A start that may have gone through is watched like one that did.
    if !matches!(
        sent,
        Err(ControlError::NotSent(_) | ControlError::Refused(_))
    ) {
        watch(ctx, &name, target, seen, plan, pace);
    }
    let sent = sent.map_err(|e| {
        format!(
            "{name}: {e}. Don't start it again by yourself; tell the person and let them decide."
        )
    })?;
    Ok(if sent.confirmed {
        format!("{name} started {file}.")
    } else {
        format!(
            "The start went out to {name}, but it hasn't shown that it began. Look with {STATUS}. Never start it again to find out."
        )
    })
}

/// Watch which spool the print just started feeds from, until it ends or a
/// newer print starts.
fn watch(
    ctx: &ToolCtx<'_>,
    name: &str,
    target: Target,
    seen: Fingerprint,
    plan: Option<SlotPlan>,
    pace: Pace,
) {
    let nth = bench(|b| {
        b.watched.remove(name);
        match &plan {
            Some(plan) => b.plans.insert(name.to_string(), plan.clone()),
            None => b.plans.remove(name),
        };
        let nth = b.starts.entry(name.to_string()).or_default();
        *nth += 1;
        *nth
    });
    let Some(plan) = plan else {
        return;
    };
    let (name, tasks) = (name.to_string(), ctx.tasks.clone());
    #[cfg(test)]
    let scoped = SCOPED_BENCH.with(|slot| slot.borrow().clone());
    #[cfg(test)]
    let exit = scoped.as_ref().map(|b| {
        b.lock()
            .unwrap_or_else(|e| e.into_inner())
            .watch_exits
            .clone()
    });
    let handle = std::thread::spawn(move || {
        #[cfg(test)]
        let _exit = exit.map(ExitSignal);
        #[cfg(test)]
        let _bench = scoped.map(BenchGuard::attach);
        let newer = || {
            bench(|b| {
                #[cfg(test)]
                if b.closed {
                    return true;
                }
                b.starts.get(&name).copied() != Some(nth)
            })
        };
        let end = creality::watch_slots(&target, &seen, &plan, pace, &newer);
        if newer() {
            return;
        }
        let text = watched(&name, &plan, end);
        bench(|b| {
            b.plans.remove(&name);
            b.watched
                .extend(text.clone().map(|text| (name.clone(), text)));
        });
        if let (Some(tasks), Some(text)) = (tasks, text) {
            tasks.tell(text);
        }
    });
    #[cfg(test)]
    if let Some(scoped) = SCOPED_BENCH.with(|slot| slot.borrow().clone()) {
        let mut guard = scoped.lock().unwrap_or_else(|e| e.into_inner());
        let closed = guard.closed;
        if closed {
            drop(guard);
            let _ = handle.join();
        } else {
            guard.watchers.push(handle);
        }
    }
    #[cfg(not(test))]
    let _ = handle;
}

/// What to tell the chat when the watch over a print ends badly.
fn watched(name: &str, plan: &SlotPlan, end: SlotWatch) -> Option<String> {
    let file = line(&plan.file);
    match end {
        SlotWatch::Over => None,
        SlotWatch::Wrong { at, paused: true } => Some(format!(
            "Nyx paused {file} on {name}: it was feeding from {at}, which is not a spool the print was started with. It is not cancelled. Check the spool, then resume or stop it."
        )),
        SlotWatch::Wrong { at, paused: false } => Some(format!(
            "{name} is feeding {file} from {at}, which is not a spool the print was started with. Nyx sent one pause and the printer didn't confirm it, so pause it at the printer now."
        )),
        SlotWatch::Lost => Some(format!(
            "{name} stopped answering during {file}, so Nyx is no longer watching which spool it uses."
        )),
    }
}

fn control(ctx: &ToolCtx<'_>, args: &Value, pace: Pace) -> Result<String, String> {
    let (name, target) = printer(args)?;
    let (action, ask, yes) = action(args)?;
    let code = match &action {
        Action::Gcode(code) => format!("\n\n{code}"),
        _ => String::new(),
    };
    let now = look(&target)?;
    // Say no before a card that could only end in one.
    creality::allowed(&action, &now).map_err(|e| format!("{name}: {e}."))?;
    let shown = Instant::now();
    let card = format!(
        "{ask} on {name}?{code}\n\n• Printer: {}\n• Now: {}",
        place(&target),
        summary(&now)
    );
    if !mcp::confirm(CARD, &card, yes) {
        return Err(format!(
            "The person didn't say yes, so nothing was sent to {name}. Don't ask again unless they do."
        ));
    }
    let sent = ActionPermit::new(target, now, action, UserTap::on_card(shown))
        .and_then(|permit| creality::act(permit, pace, ctx.stop))
        .map_err(|e| {
            format!("{name}: {e}. Don't send it again by yourself; tell the person and let them decide.")
        })?;
    Ok(if sent.confirmed {
        format!("{name} did it.")
    } else {
        format!("{name} took the command and doesn't report whether it's done. Look with {STATUS}; don't send it again.")
    })
}

/// The action a call names, what its card asks, and its button.
fn action(args: &Value) -> Result<(Action, String, &'static str), String> {
    let n = |key: &str| args.get(key).and_then(Value::as_f64).map(|v| v as f32);
    Ok(match str_field(args, "action").as_str() {
        "pause" => (Action::Pause, "Pause the print".into(), "Pause print"),
        "resume" => (Action::Resume, "Resume the print".into(), "Resume print"),
        "cancel" => (
            Action::Cancel,
            "Stop the print for good".into(),
            "Stop print",
        ),
        "temps" => {
            let temps = [
                ("nozzle", n("nozzle")),
                ("bed", n("bed")),
                ("chamber", n("chamber")),
            ]
            // Whole degrees, so the card and the printer agree.
            .map(|(what, t)| (what, t.map(f32::round)));
            let list: Vec<String> = temps
                .iter()
                .filter_map(|(what, t)| Some(format!("{what} to {:.0} °C", (*t)?)))
                .collect();
            let [(_, nozzle), (_, bed), (_, chamber)] = temps;
            (
                Action::Temps {
                    nozzle,
                    bed,
                    chamber,
                },
                format!("Set the {}", list.join(", ")),
                "Set temperature",
            )
        }
        "home" => {
            let (axes, what) = match str_field(args, "axes").as_str() {
                "" | "all" => (Axes::All, "Home all axes"),
                "xy" => (Axes::Xy, "Home X and Y"),
                "z" => (Axes::Z, "Home Z"),
                other => return Err(format!("axes is all, xy or z, not {other:?}.")),
            };
            (Action::Home(axes), what.into(), "Home it")
        }
        "jog" => {
            let [x, y, z] = ["x", "y", "z"].map(|k| n(k).unwrap_or(0.0));
            (
                Action::Jog { x, y, z },
                format!("Move the head by X {x} mm, Y {y} mm, Z {z} mm"),
                "Move it",
            )
        }
        "gcode" => (
            Action::raw(&str_field(args, "gcode")),
            "Send this G-code".into(),
            "Send G-code",
        ),
        other => {
            return Err(format!(
                "action is pause, resume, cancel, temps, home, jog or gcode, not {other:?}."
            ))
        }
    })
}

// --- Schemas ---

fn schema(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "name": name,
        "description": description,
        "parameters": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        }
    })
}

fn which() -> Value {
    json!({"type": "string", "description": "The saved printer's name. Leave out when there is one."})
}

pub fn printers_schema() -> Value {
    schema(
        PRINTERS,
        "List the saved 3D printers, and with find look for more on this network. Reads only.",
        json!({"find": {"type": "boolean", "description": "Also look on the network. Takes a few seconds."}}),
        &[],
    )
}

pub fn status_schema() -> Value {
    schema(
        STATUS,
        "Read a 3D printer: what it is printing, time left, temperatures, and each CFS (filament changer) slot. Reads only.",
        json!({"printer": which()}),
        &[],
    )
}

pub fn preflight_schema() -> Value {
    schema(
        PREFLIGHT,
        "Check that a sliced file on a printer can start now: printer idle, materials match, CFS slots set, enough filament. Changes nothing. print3d_start needs these checks to pass first.",
        json!({
            "printer": which(),
            "file": {"type": "string", "description": "The sliced file's name on the printer."},
            "slots": {
                "type": "array",
                "description": "Which CFS slot feeds each filament of the file, all counted from 1. Leave out to match by material and color.",
                "items": {
                    "type": "object",
                    "properties": {
                        "filament": {"type": "integer"},
                        "box": {"type": "integer"},
                        "slot": {"type": "integer"}
                    },
                    "required": ["filament", "box", "slot"],
                    "additionalProperties": false
                }
            },
            "spool_holder": {"type": "boolean", "description": "Feed from the spool holder, not the CFS."},
            "skip_self_test": {"type": "boolean", "description": "Skip leveling and calibration. Only when the person asked; TPU skips it already."}
        }),
        &["file"],
    )
}

pub fn add_schema() -> Value {
    schema(
        ADD,
        "Save a 3D printer by its IP address on this network or its USB port. What it speaks is found by asking it. Also reconnects a saved USB printer.",
        json!({
            "name": {"type": "string", "description": "What the person calls it."},
            "address": {"type": "string", "description": "IP address, like 192.168.1.40."},
            "usb": {"type": "string", "description": "USB port, like /dev/ttyUSB0 or COM3."},
            "octoprint": {"type": "boolean", "description": "It runs OctoPrint. Asks the person for its API key on a card; never ask for the key in chat."}
        }),
        &["name"],
    )
}

pub fn upload_schema() -> Value {
    schema(
        UPLOAD,
        "Copy a sliced .gcode, .cxdlp or .cxdlpv4 file from this computer to a printer. Starts nothing.",
        json!({
            "printer": which(),
            "path": {"type": "string", "description": "Relative to the workspace, or full."},
            "name": {"type": "string", "description": "Name on the printer. The file's own by default."}
        }),
        &["path"],
    )
}

pub fn start_schema() -> Value {
    schema(
        START,
        "Start the print that print3d_preflight just passed. Shows the person a card and starts only on their tap. One call, one print: never call it again after a failure or an unclear answer.",
        json!({"printer": which()}),
        &[],
    )
}

pub fn control_schema() -> Value {
    schema(
        CONTROL,
        "Pause, resume or stop a print, set temperatures, home, move the head or send G-code. The person confirms each one on a card. Never repeat a call that failed or was unclear.",
        json!({
            "printer": which(),
            "action": {"type": "string", "enum": ["pause", "resume", "cancel", "temps", "home", "jog", "gcode"]},
            "nozzle": {"type": "number", "description": "temps: °C, 0 for off."},
            "bed": {"type": "number", "description": "temps: °C, 0 for off."},
            "chamber": {"type": "number", "description": "temps: °C, 0 for off."},
            "axes": {"type": "string", "enum": ["all", "xy", "z"], "description": "home: which axes."},
            "x": {"type": "number", "description": "jog: mm from here, up to 50."},
            "y": {"type": "number", "description": "jog: mm from here, up to 50."},
            "z": {"type": "number", "description": "jog: mm from here, up to 50."},
            "gcode": {"type": "string", "description": "gcode: plain G, M or T commands, one a line."}
        }),
        &["action"],
    )
}

#[cfg(test)]
#[path = "print3d_tests.rs"]
mod tests;
