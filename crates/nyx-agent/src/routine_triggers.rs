//! What starts a routine (script-first runtime, phase 4): its `timer` and
//! `file` triggers, checked on the scheduler's tick, and its `webhook`
//! trigger, matched by the hook's name. The app's scheduler and inbox call
//! these; the run itself is [`crate::routine_run`].
//!
//! State lives in `{config}/routines/state.json`: each routine's next timer
//! slot and the files a file trigger has already seen. A trigger seen for
//! the first time only primes that state, so turning a routine on never
//! fires it for the past or for files that were already there. A missed
//! slot fires once, as automations do.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use nyx_core::routine::{self, InputKind, Routine, Timer, Trigger};
use nyx_core::LocalClock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// The trigger state file, in the routines folder.
pub const STATE_FILE: &str = "state.json";
/// Files one file trigger tracks, at most: the newest.
pub const MAX_FILES: usize = 500;
/// Runs one routine's file triggers start per tick, at most; the rest wait.
pub const FILES_PER_TICK: usize = 5;
/// The input that receives a changed file's path.
pub const FILE_INPUT: &str = "file";
/// Most of a webhook body a fill reads.
const BODY_WORDS: usize = 8 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TriggerState {
    #[serde(default)]
    pub routines: BTreeMap<String, RoutineState>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineState {
    /// The next timer slot (ms), once primed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run: Option<u64>,
    /// File path to modified time (ms), once primed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<BTreeMap<String, u64>>,
    /// Per crowded file trigger, the newest file left out under
    /// [`MAX_FILES`] as (modified ms, path). Unseen files up to it are old.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub floors: BTreeMap<String, (u64, String)>,
    /// The timers `next_run` was worked out for, as written in the
    /// routine. When the routine's timers change, the slot is worked out
    /// again instead of firing at the old time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timers: Option<String>,
    /// Switched off on the Routines list: no trigger starts it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

/// A run a trigger asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    pub name: String,
    pub dir: PathBuf,
    pub routine: Routine,
    pub inputs: Map<String, Value>,
    /// What started it, for the report: `timer` or the file's path.
    pub why: String,
}

fn state_path(config_dir: &Path) -> PathBuf {
    routine::routines_dir(config_dir).join(STATE_FILE)
}

pub fn load_state(config_dir: &Path) -> TriggerState {
    std::fs::read_to_string(state_path(config_dir))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_state(config_dir: &Path, state: &TriggerState) -> Result<(), String> {
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    nyx_core::pulse_writer::write_atomic(&state_path(config_dir), &text)
}

/// Every routine that loads cleanly, by folder name. A broken one is left
/// out; `routine run` says why.
pub fn routines(config_dir: &Path) -> Vec<(PathBuf, Routine)> {
    all(config_dir)
        .into_iter()
        .filter_map(|(dir, r)| Some((dir, r.ok()?)))
        .collect()
}

/// The next slot after `clock` for `timer`.
pub fn next_slot(timer: Timer, clock: LocalClock) -> u64 {
    if let Timer::Every { minutes } = timer {
        return clock.now_ms + u64::from(minutes) * 60_000;
    }
    match clock_job(&[timer]) {
        Some(job) => nyx_core::compute_next_run(&job, clock),
        None => clock.now_ms + 24 * 3_600_000,
    }
}

/// Clock timers as the automation with the same slots, whose helpers follow
/// a daylight saving change. `None` when any timer is an interval.
fn clock_job(timers: &[Timer]) -> Option<nyx_core::Automation> {
    let mut schedule = "weekdays";
    let mut times = Vec::new();
    for timer in timers {
        let at_min = match *timer {
            Timer::Every { .. } => return None,
            Timer::Daily { at_min } => {
                schedule = "daily";
                at_min
            }
            Timer::Weekdays { at_min } => at_min,
        };
        times.push(format!("{:02}:{:02}", at_min / 60, at_min % 60));
    }
    let job = json!({
        "name": "routine",
        "schedule": schedule,
        "time": times.first()?,
        "times": times,
        "instructions": "",
    });
    serde_json::from_value(job).ok()
}

/// Whether one of `timers` has its slot at `at`, by `clock`.
fn owns_slot(timers: &[Timer], at: u64, clock: LocalClock) -> bool {
    const DAY_MIN: i64 = 24 * 60;
    let now_min = i64::from(clock.hour * 60 + clock.minute);
    let ahead = (at / 60_000) as i64 - (clock.now_ms / 60_000) as i64;
    let minute = now_min + ahead;
    let weekday = (i64::from(clock.weekday) + minute.div_euclid(DAY_MIN)).rem_euclid(7);
    let of_day = minute.rem_euclid(DAY_MIN);
    timers.iter().any(|timer| match *timer {
        Timer::Daily { at_min } => i64::from(at_min) == of_day,
        Timer::Weekdays { at_min } => i64::from(at_min) == of_day && (1..=5).contains(&weekday),
        Timer::Every { .. } => true,
    })
}

/// The slot to use for one worked out before the UTC offset moved, as
/// automations do: earlier after clocks go forward, and `None` while a due
/// slot is still ahead because clocks went back.
fn follow_offset(timers: &[Timer], at: u64, clock: LocalClock) -> Option<u64> {
    let Some(mut job) = clock_job(timers) else {
        return Some(at);
    };
    job.next_run = Some(at);
    if let Some(earlier) = nyx_core::automation::slot_moved_earlier(&job, clock) {
        return Some(if owns_slot(timers, earlier, clock) {
            earlier
        } else {
            at
        });
    }
    (!nyx_core::automation::due_before_its_slot(&job, clock)).then_some(at)
}

static STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The runs that timers and file triggers start now, with their state
/// saved. Call it on the scheduler's tick.
pub fn due(config_dir: &Path, clock: LocalClock) -> Vec<Start> {
    let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = load_state(config_dir);
    let present: Vec<PathBuf> = all(config_dir).into_iter().map(|(dir, _)| dir).collect();
    let list = routines(config_dir);
    let mut starts = Vec::new();
    for (dir, r) in &list {
        let row = state.routines.entry(r.name.clone()).or_default();
        if row.off {
            continue;
        }
        let mut timers = Vec::new();
        let mut watches = Vec::new();
        for trigger in &r.triggers {
            match trigger {
                Trigger::Timer(timer) => timers.push(*timer),
                Trigger::File { folder, glob } => watches.push((folder_path(folder), glob.trim())),
                Trigger::Webhook(_) | Trigger::Chat => {}
            }
        }
        // Several timers share one next slot: the soonest.
        let next = timers.iter().map(|t| next_slot(*t, clock)).min();
        let key = timers
            .iter()
            .map(|t| String::from(*t))
            .collect::<Vec<_>>()
            .join(", ");
        // A state file from before timers were kept has none: its slot stays.
        let edited = row.timers.as_ref().is_some_and(|was| *was != key);
        row.timers = (!timers.is_empty()).then_some(key);
        if let Some(at) = row.next_run.filter(|_| !edited) {
            match follow_offset(&timers, at, clock) {
                Some(at) => row.next_run = Some(at),
                // Due early: it waits for its slot on this clock.
                None => row.next_run = next,
            }
        }
        match row.next_run {
            _ if next.is_none() => row.next_run = None,
            _ if edited => row.next_run = next,
            Some(at) if clock.now_ms >= at => {
                row.next_run = next;
                starts.push(start(dir, r, Map::new(), "timer"));
            }
            Some(_) => {}
            None => row.next_run = next,
        }
        if watches.is_empty() {
            row.files = None;
            row.floors.clear();
            continue;
        }
        let Some((mut now, changed)) = changes(&watches, row) else {
            continue;
        };
        let seen = row.files.take().unwrap_or_default();
        for (n, path) in changed.into_iter().enumerate() {
            if n >= FILES_PER_TICK {
                // No run yet: it stays as last seen, so the next tick takes it.
                match seen.get(&path) {
                    Some(old) => now.insert(path, *old),
                    None => now.remove(&path),
                };
                continue;
            }
            let mut inputs = Map::new();
            if r.inputs
                .get(FILE_INPUT)
                .is_some_and(|i| i.kind == InputKind::String)
            {
                inputs.insert(FILE_INPUT.into(), Value::String(path.clone()));
            }
            starts.push(start(dir, r, inputs, &path));
        }
        row.files = Some(now);
    }
    // Keep state for routines whose folder still exists even if TOML temporarily failed to parse.
    state.routines.retain(|name, _| {
        list.iter().any(|(_, r)| &r.name == name)
            || present
                .iter()
                .any(|dir| dir.file_name().and_then(|n| n.to_str()) == Some(name.as_str()))
    });
    let _ = save_state(config_dir, &state);
    starts
}

fn start(dir: &Path, r: &Routine, inputs: Map<String, Value>, why: &str) -> Start {
    Start {
        name: r.name.clone(),
        dir: dir.to_path_buf(),
        routine: r.clone(),
        inputs,
        why: why.to_string(),
    }
}

/// `~/x` and relative folders are under the home folder.
fn folder_path(folder: &str) -> PathBuf {
    let folder = folder.trim();
    let home = nyx_core::paths::user_home().unwrap_or_default();
    match folder
        .strip_prefix("~/")
        .or_else(|| (folder == "~").then_some(""))
    {
        Some(rest) => home.join(rest),
        None if Path::new(folder).is_absolute() => PathBuf::from(folder),
        None => home.join(folder),
    }
}

/// The files to remember and those that changed since last seen. `None`
/// leaves the seen files as they are: on the first scan, which only primes,
/// and while no watched folder can be read.
fn changes(
    watches: &[(PathBuf, &str)],
    row: &mut RoutineState,
) -> Option<(BTreeMap<String, u64>, Vec<String>)> {
    let seen = row.files.as_ref();
    // A full set saved before floors were kept holds any 500 files.
    let legacy = row.floors.is_empty() && seen.is_some_and(|s| s.len() >= MAX_FILES);
    let mut now = BTreeMap::new();
    let mut changed = std::collections::BTreeSet::new();
    let mut floors = BTreeMap::new();
    let mut read_any = false;
    for (dir, glob) in watches {
        let key = format!("{}\n{glob}", dir.display());
        let mut floor = row.floors.get(&key).cloned();
        match scan(dir, glob) {
            Ok((files, cut)) => {
                read_any = true;
                for (path, mtime) in &files {
                    let known = seen.and_then(|s| s.get(path));
                    let old = floor
                        .as_ref()
                        .is_some_and(|(at, last)| (*mtime, path) <= (*at, last));
                    let prime = legacy && cut.is_some();
                    if !prime && (known.is_some_and(|k| k != mtime) || (known.is_none() && !old)) {
                        changed.insert(path.clone());
                    }
                }
                floor = floor.max(cut);
                now.extend(files);
            }
            // A share or drive that dropped out keeps what was seen in it.
            Err(_) => {
                for (path, mtime) in seen.into_iter().flatten() {
                    let path_in = Path::new(path);
                    let name = path_in.file_name().unwrap_or_default().to_string_lossy();
                    if path_in.parent() == Some(dir.as_path()) && wildcard(glob, &name) {
                        now.insert(path.clone(), *mtime);
                    }
                }
            }
        }
        if let Some(floor) = floor {
            floors.insert(key, floor);
        }
    }
    if !read_any {
        return None;
    }
    row.floors = floors;
    if row.files.is_none() {
        row.files = Some(now);
        return None;
    }
    Some((now, changed.into_iter().collect()))
}

/// Files with their modified times (ms), and the newest one left out.
type Scan = (BTreeMap<String, u64>, Option<(u64, String)>);

/// The newest [`MAX_FILES`] files directly in `dir` whose names match
/// `glob`. An error when the folder can't be read in full.
fn scan(dir: &Path, glob: &str) -> std::io::Result<Scan> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !wildcard(glob.trim(), &name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        found.push((mtime, entry.path().to_string_lossy().into_owned()));
    }
    let mut cut = None;
    if found.len() > MAX_FILES {
        found.sort_unstable_by(|a, b| b.cmp(a));
        cut = found.drain(MAX_FILES..).next();
    }
    Ok((
        found.into_iter().map(|(at, path)| (path, at)).collect(),
        cut,
    ))
}

/// `*` and `?` over a file name, case-insensitive on Windows and macOS.
pub fn wildcard(pattern: &str, name: &str) -> bool {
    let fold = |s: &str| {
        if cfg!(any(windows, target_os = "macos")) {
            s.to_lowercase()
        } else {
            s.to_string()
        }
    };
    let (p, n): (Vec<char>, Vec<char>) = (
        fold(pattern).chars().collect(),
        fold(name).chars().collect(),
    );
    let (mut pi, mut ni, mut star, mut mark) = (0, 0, None, 0);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// The routines that are switched on.
fn on(config_dir: &Path) -> Vec<(PathBuf, Routine)> {
    let state = load_state(config_dir);
    routines(config_dir)
        .into_iter()
        .filter(|(_, r)| !state.routines.get(&r.name).is_some_and(|s| s.off))
        .collect()
}

/// Every routine folder, by folder name, with the routine or what is wrong
/// with it.
pub fn all(config_dir: &Path) -> Vec<(PathBuf, Result<Routine, Vec<String>>)> {
    let Ok(rd) = std::fs::read_dir(routine::routines_dir(config_dir)) else {
        return Vec::new();
    };
    let mut out: Vec<(PathBuf, Result<Routine, Vec<String>>)> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join(routine::FILE).is_file())
        .map(|dir| {
            let r = Routine::load(&dir, &crate::routine_run::step_tool);
            (dir, r)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Whether routine `name` is switched on. A new routine is.
pub fn is_on(config_dir: &Path, name: &str) -> bool {
    !load_state(config_dir)
        .routines
        .get(name)
        .is_some_and(|s| s.off)
}

/// Switches routine `name` on or off. Turning it back on primes its
/// triggers again, so it doesn't fire for what happened while it was off.
pub fn set_on(config_dir: &Path, name: &str, on: bool) -> Result<(), String> {
    let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !routines(config_dir).iter().any(|(_, r)| r.name == name) {
        return Err(format!("No routine named {name}"));
    }
    let mut state = load_state(config_dir);
    let row = state.routines.entry(name.to_string()).or_default();
    if on && row.off {
        *row = RoutineState::default();
    }
    row.off = !on;
    save_state(config_dir, &state)
}

/// The switched-on routines the `run_routine` chat tool may start, by name.
pub fn for_chat(config_dir: &Path) -> Vec<(PathBuf, Routine)> {
    on(config_dir)
        .into_iter()
        .filter(|(_, r)| r.triggers.contains(&Trigger::Chat))
        .collect()
}

/// The switched-on routine a webhook named `hook` starts, if one listens.
pub fn for_webhook(config_dir: &Path, hook: &str) -> Option<(PathBuf, Routine)> {
    on(config_dir).into_iter().find(|(_, r)| {
        r.triggers
            .iter()
            .any(|t| matches!(t, Trigger::Webhook(name) if name == hook))
    })
}

/// A webhook body as a run's inputs and words. Top-level fields named like
/// an input, of that input's kind, become its value; the body is never a
/// step. The words are the body as text, for a fill.
pub fn webhook_inputs(r: &Routine, body: &Value) -> (Map<String, Value>, String) {
    let mut inputs = Map::new();
    if let Value::Object(fields) = body {
        for (name, input) in &r.inputs {
            if let Some(v) = fields.get(name).filter(|v| input.kind.accepts(v)) {
                inputs.insert(name.clone(), v.clone());
            }
        }
    }
    let mut words = match body {
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    if let Some((cut, _)) = words.char_indices().nth(BODY_WORDS) {
        words.truncate(cut);
    }
    (inputs, words)
}

#[cfg(test)]
#[path = "routine_triggers_tests.rs"]
mod tests;
