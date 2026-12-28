//! Auto-tune: a small online bandit per device × model × mode that learns
//! which slot count and micro-batch run fastest on this machine.
//!
//! The planner's own launch is the first promoted arm. The planner proposes
//! the other arms that pass a shadow check (they need no more memory than
//! the plan has: no more slots than it sized the KV for). The drafter is
//! never tuned: its own speed test decides whether it runs. One of them at a time runs as a canary. It takes effect
//! at the next launch the app makes anyway (a cold start or a relaunch
//! already due), never through a restart of its own. A canary that beats
//! the promoted arm by [`PROMOTE_MARGIN`] over [`CANARY_SAMPLES`] chat
//! replies is promoted; otherwise it rolls back. An arm that leaves less
//! than [`HEADROOM_TARGET_MB`] of VRAM free after loading is banned and
//! excluded from learning as soon as the launch is observed. Compare
//! estimated model time on matched prefill/decode workloads, not the
//! particular mix of requests an arm happened to get. Under Throttle
//! nothing is tuned: the sharing flags decide that launch. With the Local AI
//! trust dial on offer or watch no canary runs ([`current`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// One way to launch: slots, whether the plan drafts, the micro-batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Arm {
    pub slots: u32,
    pub draft: bool,
    pub ubatch: u32,
}

impl Arm {
    pub fn label(&self) -> String {
        format!(
            "np{}-{}-ub{}",
            self.slots,
            if self.draft { "draft" } else { "plain" },
            self.ubatch
        )
    }
}

/// The engine's own micro-batch, and the smaller one tried against it.
pub const UBATCH_DEFAULT: u32 = 512;
pub const UBATCH_SMALL: u32 = 256;
/// Chat replies a canary runs before it is judged.
pub const CANARY_SAMPLES: u32 = 6;
/// How much better a canary must do to be promoted.
pub const PROMOTE_MARGIN: f64 = 1.05;
/// Free VRAM an arm must leave once loaded.
pub const HEADROOM_TARGET_MB: u64 = 512;
/// Replies shorter than this say little about decode speed.
pub const MIN_REPLY_TOKENS: u64 = 32;
pub const TUNE_FILE: &str = "local_tune.json";
pub(crate) const LOADED_KEY_PREFIX: &str = "workload-launch-v4|";

/// Legacy keys describe the requested backend, so cannot be safely relabeled.
pub(crate) fn performance_key(key: &str, mode: &str) -> String {
    format!("{LOADED_KEY_PREFIX}{key}|{mode}")
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub n: u32,
    pub mean: f64,
}

/// One device × model × mode.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    #[serde(default)]
    pub arms: BTreeMap<String, Stats>,
    #[serde(default)]
    workload: BTreeMap<String, BTreeMap<Workload, Stats>>,
    #[serde(default)]
    pub promoted: Option<String>,
    #[serde(default)]
    pub canary: Option<String>,
    #[serde(default)]
    pub banned: BTreeSet<String>,
}

/// Every arm around the planner's `base` that passes the shadow check:
/// at most the slots it sized memory for, the drafter exactly as planned
/// (a paired model never runs without it), and the smaller micro-batch only
/// when the engine takes the flag.
pub fn candidates(base: Arm, has_ubatch: bool) -> Vec<Arm> {
    let mut out = Vec::new();
    for slots in [1, 2, 4].into_iter().filter(|s| *s <= base.slots.max(1)) {
        for ubatch in [UBATCH_DEFAULT, UBATCH_SMALL] {
            if ubatch != base.ubatch && !has_ubatch {
                continue;
            }
            out.push(Arm {
                slots,
                draft: base.draft,
                ubatch,
            });
        }
    }
    if !out.contains(&base) {
        out.push(base);
    }
    out
}

/// A reply's reward: tokens a second, less the seconds a 1k-token prompt takes.
#[cfg(test)]
pub fn reward(tok_s: f64, prompt_tok_s: f64) -> f64 {
    let read_1k = if prompt_tok_s > 0.0 {
        1_000.0 / prompt_tok_s
    } else {
        0.0
    };
    tok_s - 2.0 * read_1k
}

/// Prefill cost and decode cost select for different settings. Only store
/// coarse token-count buckets; no text, task IDs, or chats are retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Workload {
    Decode,
    ShortPrefill,
    LongPrefill,
}

impl Workload {
    pub(crate) fn from_prompt_tokens(tokens: u64) -> Self {
        match tokens {
            0..=128 => Self::Decode,
            129..=2048 => Self::ShortPrefill,
            _ => Self::LongPrefill,
        }
    }

    fn reward(self, decode: f64, prefill: f64) -> Option<f64> {
        let (input, output) = match self {
            Self::Decode => (0.0, 128.0),
            Self::ShortPrefill => (768.0, 128.0),
            Self::LongPrefill => (4096.0, 256.0),
        };
        if input > 0.0 && (!prefill.is_finite() || prefill <= 0.0) {
            return None;
        }
        // Score expected model time on a fixed job in this bucket (larger is better).
        Some(-(output / decode + if input == 0.0 { 0.0 } else { input / prefill }))
    }
}

impl Record {
    /// The arm the next launch runs: the canary while one runs, else the
    /// promoted arm, else the planner's own.
    pub fn current(&self, cands: &[Arm], base: Arm) -> Arm {
        let find = |l: &Option<String>| {
            l.as_ref()
                .filter(|l| !self.banned.contains(*l))
                .and_then(|l| cands.iter().find(|a| &a.label() == l).copied())
        };
        find(&self.canary)
            .or_else(|| find(&self.promoted))
            .unwrap_or(base)
    }

    /// The arm the next launch runs when nothing new may be tried: the
    /// promoted arm, else the planner's own. A canary waits.
    pub fn settled(&self, cands: &[Arm], base: Arm) -> Arm {
        self.promoted
            .as_ref()
            .filter(|l| !self.banned.contains(*l))
            .and_then(|l| cands.iter().find(|a| &a.label() == l).copied())
            .unwrap_or(base)
    }

    /// A narrowly predicted workload can choose a measured alternative at
    /// a natural launch, never by restarting an already-running model.
    fn for_workload(&self, cands: &[Arm], base: Arm, work: Workload) -> Arm {
        const MIN_MATCHED: u32 = 12;
        const MIN_GAIN: f64 = 0.10;
        let settled = self.settled(cands, base);
        let score = |arm: Arm| {
            self.workload
                .get(&arm.label())?
                .get(&work)
                .filter(|stats| stats.n >= MIN_MATCHED)
                .map(|stats| stats.mean)
        };
        let Some(baseline) = score(settled) else {
            return settled;
        };
        cands
            .iter()
            .copied()
            .filter(|arm| !self.banned.contains(&arm.label()))
            .filter_map(|arm| Some((arm, score(arm)?)))
            .filter(|(_, mean)| *mean > baseline + baseline.abs() * MIN_GAIN)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(settled, |(arm, _)| arm)
    }

    fn stats(&self, arm: &str) -> Stats {
        self.arms.get(arm).copied().unwrap_or_default()
    }

    /// The next arm to try: an untried one first, then the best upper bound
    /// that could beat the promoted arm.
    fn next_canary(&self, cands: &[Arm], promoted: &str) -> Option<String> {
        let open: Vec<String> = cands
            .iter()
            .map(Arm::label)
            .filter(|l| l != promoted && !self.banned.contains(l))
            .collect();
        if let Some(l) = open.iter().find(|l| self.stats(l).n == 0) {
            return Some(l.clone());
        }
        let total: f64 = self
            .arms
            .values()
            .map(|s| f64::from(s.n))
            .sum::<f64>()
            .max(1.0);
        open.into_iter()
            .filter_map(|l| {
                let (base, challenger) = self.matched_scores(promoted, &l)?;
                let n = f64::from(self.stats(&l).n.max(1));
                let potential = challenger + 2.0 * (total.ln() / n).sqrt() - promote_bar(base);
                (potential > 0.0).then_some((l, potential))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(l, _)| l)
    }

    /// A launch of `arm` came up with `headroom_mb` of VRAM free (`None`:
    /// unknown, or on the CPU). Too little bans it and rolls back.
    pub fn started(&mut self, arm: &str, base: &str, headroom_mb: Option<u64>, cands: &[Arm]) {
        if self.promoted.is_none() {
            self.promoted = Some(base.to_string());
        }
        if headroom_mb.is_some_and(|h| h < HEADROOM_TARGET_MB) {
            self.banned.insert(arm.to_string());
            if self.canary.as_deref() == Some(arm) {
                self.canary = None;
            }
            if self.promoted.as_deref() == Some(arm) {
                self.promoted = Some(base.to_string());
            }
        }
        if self
            .promoted
            .as_ref()
            .is_some_and(|p| self.banned.contains(p))
        {
            // Rebase on a feasible arm after a safety failure, not a
            // performance win against a baseline that cannot run.
            self.promoted = cands
                .iter()
                .map(Arm::label)
                .find(|candidate| !self.banned.contains(candidate));
            self.canary = None;
        }
        if self.canary.is_none()
            && let Some(promoted) = self.promoted.as_deref()
            && self.stats(promoted).n >= CANARY_SAMPLES
        {
            self.canary = self.next_canary(cands, promoted);
        }
    }

    /// One chat reply on `arm`. A canary with enough replies is judged:
    /// promoted when it beats the promoted arm, else rolled back.
    #[cfg(test)]
    pub fn observe(&mut self, arm: &str, r: f64, cands: &[Arm]) {
        self.observe_workload(arm, r, Workload::Decode, cands);
    }

    fn observe_workload(&mut self, arm: &str, r: f64, work: Workload, cands: &[Arm]) {
        if self.banned.contains(arm) || !r.is_finite() {
            return;
        }
        let s = self.arms.entry(arm.to_string()).or_default();
        s.n += 1;
        s.mean += (r - s.mean) / f64::from(s.n);
        let n = s.n;
        let bucket = self
            .workload
            .entry(arm.to_string())
            .or_default()
            .entry(work)
            .or_default();
        bucket.n += 1;
        bucket.mean += (r - bucket.mean) / f64::from(bucket.n);
        let promoted = self.promoted.clone().unwrap_or_default();
        let held = self.stats(&promoted);
        if self.canary.is_none() && arm == promoted && n >= CANARY_SAMPLES {
            self.canary = self.next_canary(cands, &promoted);
            return;
        }
        if self.canary.as_deref() != Some(arm) || n < CANARY_SAMPLES {
            return;
        }
        // Require matched evidence over incumbent workloads. Allow a few
        // extra observations for mixed traffic, then stop an inconclusive
        // canary instead of leaving it active indefinitely.
        let matched = self.matched_scores(&promoted, arm);
        if matched.is_none() && held.n >= CANARY_SAMPLES && n < CANARY_SAMPLES * 3 {
            return;
        }
        if matched.is_some_and(|(base, trial)| trial > promote_bar(base)) {
            self.promoted = Some(arm.to_string());
        }
        // Reconsider on the next natural start, not on more replies from a
        // process that will keep running this same configuration.
        self.canary = None;
    }

    fn matched_scores(&self, base: &str, trial: &str) -> Option<(f64, f64)> {
        let baseline = self.workload.get(base)?;
        let candidate = self.workload.get(trial)?;
        let total = self.stats(base).n;
        if total < CANARY_SAMPLES {
            return None;
        }
        let mut matched_base = 0u32;
        let mut matched_trial = 0u32;
        let mut a = 0.0;
        let mut b = 0.0;
        for (work, left) in baseline {
            let Some(right) = candidate.get(work).filter(|s| s.n >= 3 && left.n >= 3) else {
                continue;
            };
            let weight = f64::from(left.n);
            a += left.mean * weight;
            b += right.mean * weight;
            matched_base += left.n;
            matched_trial += right.n;
        }
        if matched_base < CANARY_SAMPLES
            || matched_trial < CANARY_SAMPLES
            || f64::from(matched_base) < f64::from(total) * 0.8
        {
            return None;
        }
        let total = f64::from(matched_base);
        Some((a / total, b / total))
    }
}

fn promote_bar(mean: f64) -> f64 {
    mean + mean.abs().max(1.0) * (PROMOTE_MARGIN - 1.0)
}

pub fn load(dir: &Path) -> BTreeMap<String, Record> {
    try_load(dir).unwrap_or_default()
}

fn try_load(dir: &Path) -> Result<BTreeMap<String, Record>, String> {
    let text = match std::fs::read_to_string(dir.join(TUNE_FILE)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut all: BTreeMap<String, Record> =
        serde_json::from_str(&text).map_err(|e| e.to_string())?;
    // Old records may describe settings the child never received. Drop
    // ambiguous comparisons rather than transferring their scores.
    all.retain(|key, _| key.starts_with(LOADED_KEY_PREFIX));
    Ok(all)
}

/// Move performance records that were measured on the CPU under a GPU key.
pub(crate) fn relabel_cpu(dir: &Path, matches: &dyn Fn(&str) -> bool) {
    let _lock = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(all) = try_load(dir) else {
        return;
    };
    let mut out = BTreeMap::new();
    let mut moved = Vec::new();
    for (key, record) in all {
        match super::local_autoconfig::key_for_backend(&key, nyx_core::local_profile::Backend::Cpu)
            .filter(|_| matches(&key))
        {
            Some(cpu) => moved.push((cpu, record)),
            None => {
                out.insert(key, record);
            }
        }
    }
    if moved.is_empty() {
        return;
    }
    for (key, record) in moved {
        out.entry(key).or_insert(record);
    }
    let _ = save(dir, &out);
}

fn save(dir: &Path, all: &BTreeMap<String, Record>) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(all).map_err(|e| e.to_string())?;
    nyx_core::work_file::write_private_atomic(&dir.join(TUNE_FILE), &json)
}

/// Which arm a planned launch runs, carried on it to [`started`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub key: String,
    pub routed: bool,
    pub arm: Arm,
    pub base: Arm,
    pub cands: Vec<Arm>,
}

/// The launch the server runs now and where its record lives.
struct Running {
    token: String,
    dir: PathBuf,
    tag: Tag,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

/// The arm the next launch for `key` runs. A canary runs only while the
/// user's Local AI trust dial lets the app act on its own; on offer or watch
/// the launch stays on what was already promoted.
#[cfg(test)]
pub fn current(dir: &Path, key: &str, cands: &[Arm], base: Arm) -> Arm {
    current_for(dir, key, cands, base, None)
}

pub(crate) fn current_for(
    dir: &Path,
    key: &str,
    cands: &[Arm],
    base: Arm,
    work: Option<Workload>,
) -> Arm {
    use nyx_core::learn::decide::{Area, Dial};
    let explore = nyx_core::learn::hub::dial(Area::LocalAi) == Dial::Act;
    let all = load(dir);
    let Some(r) = all.get(key) else { return base };
    if !explore {
        return r.settled(cands, base);
    }
    if r.canary.is_none()
        && let Some(work) = work
    {
        return r.for_workload(cands, base, work);
    }
    r.current(cands, base)
}

/// [`current`] with the dial's answer passed in.
#[cfg(test)]
pub fn current_under(dir: &Path, key: &str, cands: &[Arm], base: Arm, explore: bool) -> Arm {
    load(dir).get(key).map_or(base, |r| {
        if explore {
            r.current(cands, base)
        } else {
            r.settled(cands, base)
        }
    })
}

/// A launch tagged `tag` is up with `headroom_mb` VRAM free; its chat
/// replies count for its arm from now on.
pub fn started(token: &str, dir: &Path, tag: &Tag, headroom_mb: Option<u64>) {
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut all) = try_load(dir) else {
        *running = None;
        return;
    };
    all.entry(tag.key.clone()).or_default().started(
        &tag.arm.label(),
        &tag.base.label(),
        headroom_mb,
        &tag.cands,
    );
    if save(dir, &all).is_err() {
        *running = None;
        return;
    }
    *running = Some(Running {
        token: token.to_string(),
        dir: dir.to_path_buf(),
        tag: tag.clone(),
    });
}

/// Only a confirmed chat-child allocation failure can exclude a trial.
/// Do not penalize the deterministic baseline or unrelated engine errors.
pub(crate) fn failed_allocation(dir: &Path, tag: &Tag) -> bool {
    record_failed_allocation(dir, tag, save)
}

fn record_failed_allocation(
    dir: &Path,
    tag: &Tag,
    write: impl FnOnce(&Path, &BTreeMap<String, Record>) -> Result<(), String>,
) -> bool {
    if tag.arm == tag.base {
        return false;
    }
    let _lock = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut all) = try_load(dir) else {
        return false;
    };
    let rec = all.entry(tag.key.clone()).or_default();
    let label = tag.arm.label();
    if !rec.banned.insert(label.clone()) {
        return false;
    }
    if rec.canary.as_deref() == Some(&label) {
        rec.canary = None;
    }
    if rec.promoted.as_deref() == Some(&label) {
        rec.promoted = Some(tag.base.label());
    }
    // The lazy recovery caller only requests a restart when the next
    // planner can actually read the recorded ban.
    write(dir, &all).is_ok()
}

/// A newly unknown/reloaded child must not keep collecting old measurements.
pub(crate) fn clear_for(token: &str) {
    let mut run = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    if run.as_ref().is_some_and(|r| r.token == token) {
        *run = None;
    }
}

/// One chat reply's timings from the running server.
#[cfg(test)]
pub fn observe(token: &str, tok_s: f64, prompt_tok_s: f64, reply_tokens: u64) {
    if reply_tokens >= MIN_REPLY_TOKENS && tok_s.is_finite() && tok_s > 0.0 {
        store_observation(token, reward(tok_s, prompt_tok_s), Workload::Decode);
    }
}

pub(crate) fn observe_chat(
    token: &str,
    tok_s: f64,
    prompt_tok_s: f64,
    prompt_tokens: u64,
    reply_tokens: u64,
) {
    if reply_tokens < MIN_REPLY_TOKENS || !tok_s.is_finite() || tok_s <= 0.0 {
        return;
    }
    let work = Workload::from_prompt_tokens(prompt_tokens);
    if let Some(reward) = work.reward(tok_s, prompt_tok_s) {
        store_observation(token, reward, work);
    }
}

fn store_observation(token: &str, reward: f64, work: Workload) {
    let run = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(run) = run.as_ref().filter(|r| r.token == token) else {
        return;
    };
    let t = &run.tag;
    let Ok(mut all) = try_load(&run.dir) else {
        return;
    };
    let rec = all.entry(t.key.clone()).or_default();
    if rec.promoted.is_none() {
        rec.promoted = Some(t.base.label());
    }
    rec.observe_workload(&t.arm.label(), reward, work, &t.cands);
    let _ = save(&run.dir, &all);
}

#[cfg(test)]
#[path = "local_tune_tests.rs"]
mod tests;
