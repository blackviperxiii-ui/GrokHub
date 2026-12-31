//! The running-model rows in Settings → AI & chat, for both shells: which
//! model is loaded, where it runs, how fast it answered, its draft model and
//! when it unloads. [`snapshot`] reads the live state; [`lines`] words it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nyx_core::local_draft::Decision;
use nyx_core::local_setup;
use nyx_core::local_skills::TaskKind;

use super::local_autoconfig::{KvType, LaunchArgs};
use super::local_scale::Mode;
use super::local_sidecar;
use super::local_spec;
use super::local_swap::{AskOutcome, Refused, StandIn};

/// Where the loaded model's layers run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Gpu,
    /// Some layers (or a mixture of experts' experts) on the GPU, the rest in RAM.
    Split {
        on_gpu: u32,
        all: u32,
    },
    Cpu,
}

/// One look at the on-device model.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalLive {
    /// Nothing loaded: the rest is `None`.
    pub model: Option<String>,
    pub quant: Option<String>,
    pub place: Option<Place>,
    pub size_mb: Option<u64>,
    pub ctx: Option<u32>,
    /// KV cache rung shown as "KV: q8 keys, q4 values" when set.
    pub kv: Option<KvType>,
    pub busy: bool,
    pub tok_s: Option<f64>,
    /// The drafter's name, the launch's decision and the share of its
    /// guesses kept since it loaded.
    pub draft: Option<(String, Decision, Option<f64>)>,
    pub unload_in_secs: Option<u64>,
    pub kept_loaded: bool,
    /// Why a model other than the Settings pick runs.
    pub stand_in: Option<StandIn>,
    /// The scaling mode, as a read-only label.
    pub mode: Mode,
    /// The model's refusal check on this PC, once it has run.
    pub refusal: Option<String>,
}

pub fn place_of(a: Option<&LaunchArgs>, bare_cpu: bool) -> Place {
    match a {
        _ if bare_cpu => Place::Cpu,
        None => Place::Gpu,
        Some(a)
            if a.cpu_only
                || a.placement == super::local_autoconfig::Placement::Cpu
                || (!a.fit && a.ngl == 0) =>
        {
            Place::Cpu
        }
        Some(a) if a.whole_on_gpu() => Place::Gpu,
        Some(a) => Place::Split {
            on_gpu: a.ngl.min(a.all_layers),
            all: a.all_layers,
        },
    }
}

/// The on-device model as it is now.
pub fn snapshot(config_dir: &Path) -> LocalLive {
    let kept_loaded = local_sidecar::keep_loaded();
    let dynamic = super::local_task::dynamic(config_dir);
    let scale = super::local_scale::scale_now(local_sidecar::unix_ms());
    let Some(l) = local_sidecar::loaded() else {
        return LocalLive {
            model: None,
            quant: None,
            place: None,
            size_mb: None,
            ctx: None,
            kv: None,
            busy: false,
            tok_s: None,
            draft: None,
            unload_in_secs: None,
            kept_loaded,
            stand_in: None,
            mode: super::local_swap::mode(None, &scale, dynamic),
            refusal: None,
        };
    };
    let file = l
        .model
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    let row = super::local_swap::catalog_for(&l.model);
    let (tok_s, kept) = local_spec::reply_stats();
    let busy = local_sidecar::in_flight() > 0;
    let idle = local_sidecar::secs_since_use();
    LocalLive {
        model: Some(row.map_or(file.clone(), |m| m.name.to_string())),
        quant: row.map(|m| m.quant.to_string()),
        place: Some(place_of(l.launch.as_ref(), l.bare_cpu)),
        size_mb: l
            .model
            .is_file()
            .then(|| nyx_core::gguf::model_bytes(&l.model) / (1024 * 1024)),
        ctx: l.launch.as_ref().map(|a| a.ctx),
        kv: l.launch.as_ref().map(|a| a.kv),
        busy,
        tok_s,
        draft: local_spec::draft_status().map(|(n, d)| (n, d, kept)),
        unload_in_secs: (!busy && !kept_loaded).then(|| l.idle_unload_secs.saturating_sub(idle)),
        kept_loaded,
        stand_in: l.stand_in,
        mode: super::local_swap::mode(l.stand_in, &scale, dynamic),
        refusal: local_spec::refusal_line(&l.model),
    }
}

fn minutes(secs: u64) -> String {
    match secs.div_ceil(60) {
        0 | 1 => "a minute".to_string(),
        m => format!("{m} minutes"),
    }
}

/// The running-model rows, plainest first.
pub fn lines(l: &LocalLive) -> Vec<String> {
    let Some(model) = &l.model else {
        let mut out = vec![if l.kept_loaded {
            "Running now: nothing. The model loads with the next reply and then stays loaded."
                .to_string()
        } else {
            "Running now: nothing. The model loads with the next reply.".to_string()
        }];
        if l.mode != Mode::Balanced {
            out.push(l.mode.line().to_string());
        }
        return out;
    };
    let name = match &l.quant {
        Some(q) => format!("{model} ({q})"),
        None => model.clone(),
    };
    let place = match l.place {
        Some(Place::Gpu) | None => "on the GPU".to_string(),
        Some(Place::Split { on_gpu, all }) => {
            format!("on the GPU and in RAM ({on_gpu} of {all} layers on the GPU)")
        }
        Some(Place::Cpu) => "on the CPU".to_string(),
    };
    let size = l
        .size_mb
        .map(|mb| format!(", {}", local_setup::size_label(mb)))
        .unwrap_or_default();
    let doing = if l.busy { "answering" } else { "loaded" };
    let mut out = vec![format!("Running now: {name}, {doing} {place}{size}.")];
    if let Some(why) = l.stand_in {
        out.push(why.line());
    }
    out.push(l.mode.line().to_string());
    let mut speed = match l.tok_s {
        Some(t) => format!("Last reply: {t:.0} tok/s"),
        None => "Last reply: none since it loaded".to_string(),
    };
    if let Some(c) = l.ctx {
        speed.push_str(&format!(", with room for {} tokens of chat", group(c)));
    }
    out.push(format!("{speed}."));
    if let Some(kv) = l.kv {
        out.push(format!("KV: {}.", kv.label()));
    }
    if let Some((drafter, decision, kept)) = &l.draft {
        out.push(match decision {
            Decision::On => match kept {
                Some(k) => format!(
                    "Draft model: {drafter} is on and kept {:.0}% of its guesses so far.",
                    k * 100.0
                ),
                None => format!("Draft model: {drafter} is on."),
            },
            Decision::NeedsTest => format!(
                "Draft model: {drafter} is off until a speed test shows it helps here; the test runs on its own when the computer is idle."
            ),
            Decision::Held(why) => format!(
                "Draft model: {drafter} is held back until its speed test passes, because {why}; the test runs on its own when the computer is idle."
            ),
            Decision::NoRoom => format!(
                "Draft model: {drafter} is off because {}.",
                local_spec::DRAFT_NO_ROOM
            ),
            Decision::Off(why) => format!("Draft model: {drafter} is off because {why}."),
        });
    }
    if let Some(r) = &l.refusal {
        out.push(r.clone());
    }
    out.push(if l.kept_loaded {
        "Stays loaded until you close the app or a game needs the memory.".to_string()
    } else {
        match l.unload_in_secs {
            Some(s) => format!("Unloads after {} without replies.", minutes(s)),
            None => "Unloads once it has been idle for a while.".to_string(),
        }
    });
    out
}

fn group(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What an ask came to, given whether what runs is the model its plan aimed
/// at (`met`). A plan that got its tier but whose launch stepped down, or
/// landed elsewhere, didn't get it: no room for it.
pub fn settle(ask: AskOutcome, met: bool) -> AskOutcome {
    match ask {
        AskOutcome::Got(tier, _) if !met => AskOutcome::Refused(tier, Refused::NoRoom),
        other => other,
    }
}

/// Badge label for the model currently answering on device (Order 0.104 /
/// Spec v2). No "Answered by" sentence and no routing explanation — just the
/// display name. `draft`, `stand_in`, and `ask` stay in the signature so
/// callers and Settings stand-in wording keep compiling; they no longer
/// shape the badge text.
pub fn chat_line(
    name: &str,
    draft: bool,
    stand_in: Option<StandIn>,
    ask: Option<AskOutcome>,
) -> String {
    let _ = (draft, stand_in, ask);
    name.trim().to_string()
}

/// Same as [`chat_line`]: Spec v2 dropped the "routed locally because …"
/// suffix. `reason` is accepted and ignored so call sites stay stable.
pub fn chat_line_with_reason(
    name: &str,
    draft: bool,
    stand_in: Option<StandIn>,
    ask: Option<AskOutcome>,
    reason: Option<&str>,
) -> String {
    let _ = reason;
    chat_line(name, draft, stand_in, ask)
}

/// Title for the under-bar marker on the model badge (heavy skill below 30B).
pub const HEAVY_UNDER_BAR_TITLE: &str =
    "Under the 30B bar for heavy skills. Results may be weaker.";

/// Derives a plain-English local routing reason from the router's rule ids and
/// any upstream server handoff rule.
pub fn routing_reason(rules: &[String], handoff_rule: Option<&str>) -> &'static str {
    let has = |id: &str| rules.iter().any(|r| r == id);
    if has("size:warm_local") {
        "already warm on this computer"
    } else if has("local:cloud_benched") {
        "cloud models are benched"
    } else if has("privacy:local_only") {
        "keeping sensitive content on this computer"
    } else if has("adult:local_only") {
        "keeping explicit content on this computer"
    } else if has("adult:voice_local") {
        "18+ voice stays on this computer"
    } else if has("offline:local") {
        "offline mode is on"
    } else if has("local:no_keys") {
        "no online sign-in or API key is configured"
    } else if has("voice:local_only") {
        "voice replies are set to local only"
    } else if has("code:local_only") {
        "this project chat is set to local models only"
    } else if has("local:coding_first") {
        "trying local coding model first (escalates if verification fails)"
    } else if let Some(h) = handoff_rule {
        match h {
            "handoff:limit" => "cloud model hit its rate limit",
            "handoff:credit" => "cloud account is out of credit",
            "handoff:auth" => "cloud sign-in or API key was refused",
            "handoff:free_cap" => "cloud free tier hit its limit",
            "handoff:refused" => "the online model declined this task",
            _ => "cloud model was unavailable",
        }
    } else if has("local:cloud_down") {
        "online models were unavailable"
    } else if has("stage3:loop_lock") {
        "finishing the task on the model that started it"
    } else {
        "selected for on-device execution"
    }
}

/// Plain-English local routing reason for one turn. Only a turn whose own ask
/// is explicit shows the explicit-content reason; a clean turn kept local by an
/// 18+ voice says so directly instead of blaming explicit content.
pub fn local_reason(
    rules: &[String],
    handoff_rule: Option<&str>,
    forced_adult_local: bool,
    ask_adult: bool,
    must_stay: bool,
) -> &'static str {
    let adult_rule = forced_adult_local || rules.iter().any(|r| r == "adult:local_only");
    if adult_rule && ask_adult {
        "keeping explicit content on this computer"
    } else if adult_rule && must_stay {
        "18+ voice stays on this computer"
    } else if adult_rule {
        "selected for on-device execution"
    } else {
        routing_reason(rules, handoff_rule)
    }
}

/// Formats the chat loading note with an optional routing reason.
pub fn loading_note(reason: Option<&str>) -> String {
    match reason.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => format!("{} (Reason: {r}.)", super::local::LOCAL_LOADING_NOTE),
        None => super::local::LOCAL_LOADING_NOTE.to_string(),
    }
}

/// The line for each chat's last on-device reply, until the chat takes it.
static LAST_LINE: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
/// The id of the model that answered each chat's last reply, kept beside its
/// line so the chat can tell a switch from the same model answering again.
static LAST_MODEL: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
/// The task kind of each chat's last on-device reply, kept beside its line.
static LAST_KIND: Mutex<BTreeMap<String, TaskKind>> = Mutex::new(BTreeMap::new());
/// Why the chat's current step was routed locally, for display on the reply/loading note.
static ROUTE_REASON: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
/// Heavy-skill under-bar marker for the model badge (Order 0.104 Spec v2).
static UNDER_BAR: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());
/// Non-routing warning under the badge (e.g. picture wasn't read).
static WARN_LINE: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
/// `local` or `cloud` for the reply's pill.
static LAST_PLACE: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
/// Route reason code for the pill tooltip.
static LAST_CODE: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
/// Plain-English reason kept beside the code.
static LAST_WHY: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

pub fn note_route_reason(conversation_id: &str, reason: &str) {
    if let Ok(mut map) = ROUTE_REASON.lock() {
        map.insert(conversation_id.to_string(), reason.to_string());
    }
}

pub fn take_route_reason(conversation_id: &str) -> Option<String> {
    ROUTE_REASON.lock().ok()?.remove(conversation_id)
}

pub fn note_place(conversation_id: &str, place: &str) {
    if let Ok(mut map) = LAST_PLACE.lock() {
        map.insert(conversation_id.to_string(), place.to_string());
    }
}

pub fn take_place(conversation_id: &str) -> Option<String> {
    LAST_PLACE.lock().ok()?.remove(conversation_id)
}

pub fn note_reason_code(conversation_id: &str, code: &str) {
    if let Ok(mut map) = LAST_CODE.lock() {
        map.insert(conversation_id.to_string(), code.to_string());
    }
}

pub fn take_reason_code(conversation_id: &str) -> Option<String> {
    LAST_CODE.lock().ok()?.remove(conversation_id)
}

pub fn note_why(conversation_id: &str, why: &str) {
    if let Ok(mut map) = LAST_WHY.lock() {
        map.insert(conversation_id.to_string(), why.to_string());
    }
}

pub fn take_why(conversation_id: &str) -> Option<String> {
    LAST_WHY.lock().ok()?.remove(conversation_id)
}

/// Friendly display name for the local model last used by `conversation_id`
/// (or currently loaded on the sidecar).
pub fn current_local_display_name(conversation_id: &str) -> Option<String> {
    if let Some(id) = LAST_MODEL
        .lock()
        .ok()
        .and_then(|map| map.get(conversation_id).cloned())
        .filter(|id| !id.trim().is_empty())
    {
        let bare = id.strip_prefix(super::local::LOCAL_PREFIX).unwrap_or(&id);
        if let Some(m) = local_setup::model_by_id(bare) {
            return Some(m.name.to_string());
        }
        return Some(id);
    }
    let loaded = local_sidecar::loaded()?;
    if let Some(m) = super::local_swap::catalog_for(&loaded.model) {
        return Some(m.name.to_string());
    }
    loaded
        .model
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

/// Mark that this chat's on-device reply ran a heavy skill under the 30B bar
/// (or on a capacity stand-in / non-coding local). The badge shows a marker.
pub fn note_under_bar(conversation_id: &str, under: bool) {
    if let Ok(mut map) = UNDER_BAR.lock() {
        if under {
            map.insert(conversation_id.to_string(), true);
        } else {
            map.remove(conversation_id);
        }
    }
}

pub fn take_under_bar(conversation_id: &str) -> bool {
    UNDER_BAR
        .lock()
        .ok()
        .and_then(|mut map| map.remove(conversation_id))
        .unwrap_or(false)
}

/// Under this many tokens a second a reply reads slower than most people
/// read, and the picker rates the model Slow.
pub const SLOW_TOK_S: f64 = 5.0;

/// The model the slow hint was last said for, so a chat sees it once per
/// loaded model and not under every reply.
static SLOW_SAID: Mutex<Option<String>> = Mutex::new(None);

/// The plain line for a model answering at `tok_s`. `split` names what to
/// try instead when part of a dense model runs on the CPU.
pub fn slow_line(tok_s: f64, split: Option<&str>) -> String {
    match split {
        None => format!(
            "This computer's model is answering slowly, about {tok_s:.1} tokens a second. A smaller model in Settings will feel quicker."
        ),
        Some(smaller) => format!(
            "This computer's model is answering slowly, about {tok_s:.1} tokens a second, because part of it runs on the CPU. {smaller} that fits the GPU will feel much quicker. Your pick stays until you change it in Settings."
        ),
    }
}

/// [`slow_line`] when `model`'s reply ran under [`SLOW_TOK_S`] and `said`
/// doesn't already hold `model`; it then holds it.
fn slow_hint(
    said: &mut Option<String>,
    model: &str,
    tok_s: Option<f64>,
    split: Option<&str>,
) -> Option<String> {
    let t = tok_s.filter(|t| *t > 0.0 && *t < SLOW_TOK_S)?;
    if said.as_deref() == Some(model) {
        return None;
    }
    *said = Some(model.to_string());
    Some(slow_line(t, split))
}

/// The model the no-room line was last said for, like [`SLOW_SAID`].
static NO_ROOM_SAID: Mutex<Option<String>> = Mutex::new(None);

/// The line for a drafter left off `model`'s launch for want of memory, once
/// per loaded model (`said` holds the last one).
fn no_room_hint(
    said: &mut Option<String>,
    model: &str,
    status: Option<&(String, Decision)>,
) -> Option<String> {
    let (drafter, Decision::Off(local_spec::DRAFT_NO_ROOM)) = status? else {
        return None;
    };
    if said.as_deref() == Some(model) {
        return None;
    }
    *said = Some(model.to_string());
    Some(format!(
        "{drafter} was left off: there isn't enough free memory for it beside {model}, so replies run at the model's own speed."
    ))
}

/// What to try instead of a dense model split with the CPU: the next smaller
/// catalog model, else a smaller quant of the added file.
fn smaller_than(model: Option<&local_setup::LocalModel>) -> String {
    model
        .and_then(|m| super::local_autoconfig::next_smaller(m.id))
        .map_or_else(
            || "A smaller quant of this model".to_string(),
            |m| format!("A smaller model such as {}", m.name),
        )
}

pub fn take_warning(conversation_id: &str) -> Option<String> {
    WARN_LINE.lock().ok()?.remove(conversation_id)
}

/// Keep the line for the reply that just ran on device for `conversation_id`
/// (a later step of the same turn replaces it). With nothing loaded there
/// is no on-device line; the caller keeps a cloud one with [`note_cloud_reply`].
pub fn note_reply(conversation_id: &str, ask: Option<(AskOutcome, PathBuf)>) {
    if let Some(reason) = take_route_reason(conversation_id) {
        if let Ok(mut map) = LAST_WHY.lock() {
            map.insert(conversation_id.to_string(), reason);
        }
    }
    note_place(conversation_id, "local");
    let Some(l) = local_sidecar::loaded() else {
        forget_line(conversation_id);
        return;
    };
    super::local_oom::ran(&l.model);
    let catalog = super::local_swap::catalog_for(&l.model);
    let name = catalog.map_or_else(
        || {
            l.model
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        },
        |m| m.name.to_string(),
    );
    keep_model(
        conversation_id,
        catalog.map_or_else(|| name.clone(), |m| m.id.to_string()),
    );
    let status = local_spec::draft_status();
    let draft = status.as_ref().is_some_and(|(_, d)| *d == Decision::On);
    // What runs decides whether the ask got its tier, not the running
    // model's label: a plan that keeps the model the ask wanted leaves the
    // label of whatever loaded it.
    let ask = ask.map(|(a, target)| settle(a, target == l.model));
    // Spec v2: badge is the model name only.
    keep_line(
        conversation_id,
        chat_line_with_reason(&name, draft, l.stand_in, ask, None),
    );
    let split = l
        .launch
        .as_ref()
        .is_some_and(super::local_autoconfig::dense_split)
        .then(|| smaller_than(catalog));
    let slow = SLOW_SAID.lock().ok().and_then(|mut said| {
        slow_hint(
            &mut said,
            &name,
            local_spec::reply_stats().0,
            split.as_deref(),
        )
    });
    let no_room = NO_ROOM_SAID
        .lock()
        .ok()
        .and_then(|mut said| no_room_hint(&mut said, &name, status.as_ref()));
    if let (Some(line), Ok(mut warns)) = (slow.or(no_room), WARN_LINE.lock()) {
        warns.entry(conversation_id.to_string()).or_insert(line);
    }
    if let Ok(mut kinds) = LAST_KIND.lock() {
        match super::local_task::current_kind() {
            Some(kind) => kinds.insert(conversation_id.to_string(), kind),
            None => kinds.remove(conversation_id),
        };
    }
}

/// Keep the line for the reply a cloud model just gave `conversation_id`
/// (a later step of the same turn replaces it). The text is the model's
/// display name from the built-in profiles, or its id when none is known.
pub fn note_cloud_reply(conversation_id: &str, model_id: &str) {
    let name = nyx_core::model_registry::builtin::get(model_id)
        .and_then(|p| p.name)
        .unwrap_or_else(|| model_id.to_string());
    keep_line(conversation_id, name);
    keep_model(conversation_id, model_id.to_string());
    note_place(conversation_id, "cloud");
}

/// Keep the id of the model that answered `conversation_id`'s turn, until
/// [`take_model`] takes it.
pub fn keep_model(conversation_id: &str, model_id: String) {
    if let Ok(mut models) = LAST_MODEL.lock() {
        models.insert(conversation_id.to_string(), model_id);
    }
}

/// Keep `line` for `conversation_id`'s turn, until [`take_line`] takes it.
pub fn keep_line(conversation_id: &str, line: String) {
    if let Ok(mut lines) = LAST_LINE.lock() {
        lines.insert(conversation_id.to_string(), line);
    }
}

/// Said under a reply when the person's newest picture went to a model that
/// can't see it ([`super::local_vision::strip_images`]).
pub const BLIND_LINE: &str =
    "The picture wasn't read: the model that answered on this computer can't see pictures.";

/// `line` with [`BLIND_LINE`] after it (legacy helper for tests that still
/// assert the combined string shape).
pub fn blind_line(line: &str) -> String {
    format!("{line} {BLIND_LINE}")
}

/// Record [`BLIND_LINE`] as a non-routing warning beside the model badge.
/// Spec v2: keep picture/other warnings; they are not the badge text.
pub fn note_blind(conversation_id: &str) {
    if let Ok(mut warns) = WARN_LINE.lock() {
        warns.insert(conversation_id.to_string(), BLIND_LINE.to_string());
    }
    // If no badge was kept yet, still leave a placeholder so the turn
    // emits a modelLine carrying the warning alone.
    if let Ok(mut lines) = LAST_LINE.lock() {
        lines.entry(conversation_id.to_string()).or_default();
    }
}

/// Drop `conversation_id`'s line: its last step didn't answer on device.
pub fn forget_line(conversation_id: &str) {
    if let Ok(mut lines) = LAST_LINE.lock() {
        lines.remove(conversation_id);
    }
    if let Ok(mut reasons) = ROUTE_REASON.lock() {
        reasons.remove(conversation_id);
    }
    if let Ok(mut under) = UNDER_BAR.lock() {
        under.remove(conversation_id);
    }
    if let Ok(mut warns) = WARN_LINE.lock() {
        warns.remove(conversation_id);
    }
    if let Ok(mut kinds) = LAST_KIND.lock() {
        kinds.remove(conversation_id);
    }
    if let Ok(mut models) = LAST_MODEL.lock() {
        models.remove(conversation_id);
    }
    if let Ok(mut places) = LAST_PLACE.lock() {
        places.remove(conversation_id);
    }
    if let Ok(mut codes) = LAST_CODE.lock() {
        codes.remove(conversation_id);
    }
    if let Ok(mut why) = LAST_WHY.lock() {
        why.remove(conversation_id);
    }
}

/// The line for `conversation_id`'s turn that just ended, once: it clears,
/// so a later turn that ran elsewhere shows none.
pub fn take_line(conversation_id: &str) -> Option<String> {
    super::route_mode::end_turn(conversation_id);
    LAST_LINE.lock().ok()?.remove(conversation_id)
}

/// The id of the model behind `conversation_id`'s line, once.
pub fn take_model(conversation_id: &str) -> Option<String> {
    LAST_MODEL.lock().ok()?.remove(conversation_id)
}

/// The task kind of `conversation_id`'s last on-device reply, once.
pub fn take_kind(conversation_id: &str) -> Option<TaskKind> {
    LAST_KIND.lock().ok()?.remove(conversation_id)
}

/// Where each chat's newest step ran, written when the step is decided so
/// the voice picks its engine before the first spoken piece. In memory only:
/// a chat with no step since launch reads as online.
static RUNS_HERE: Mutex<BTreeMap<String, Here>> = Mutex::new(BTreeMap::new());

#[derive(Debug, Clone, Copy, Default)]
struct Here {
    here: bool,
    must_stay: bool,
}

/// `conversation_id`'s newest step runs on this computer (`here`), and the
/// chat must stay here (`must_stay`: an 18+ voice).
pub fn note_step_here(conversation_id: &str, here: bool, must_stay: bool) {
    if let Ok(mut runs) = RUNS_HERE.lock() {
        runs.insert(conversation_id.to_string(), Here { here, must_stay });
    }
}

fn here_of(conversation_id: &str) -> Here {
    RUNS_HERE
        .lock()
        .ok()
        .and_then(|runs| runs.get(conversation_id).copied())
        .unwrap_or_default()
}

/// `conversation_id`'s newest step ran on this computer. An unknown chat
/// reads as false.
pub fn runs_here(conversation_id: &str) -> bool {
    here_of(conversation_id).here
}

/// `conversation_id` must stay on this computer (its newest step carried an
/// 18+ voice). An unknown chat reads as false.
pub fn must_stay_here(conversation_id: &str) -> bool {
    here_of(conversation_id).must_stay
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_draft_model_without_room_is_said_once_per_model() {
        let status = |why| ("X draft model".to_string(), Decision::Off(why));
        let no_room = status(local_spec::DRAFT_NO_ROOM);
        let mut said = None;
        assert_eq!(
            no_room_hint(&mut said, "Gemma 4 E4B", Some(&no_room)).as_deref(),
            Some("X draft model was left off: there isn't enough free memory for it beside Gemma 4 E4B, so replies run at the model's own speed.")
        );
        assert_eq!(no_room_hint(&mut said, "Gemma 4 E4B", Some(&no_room)), None);
        assert!(no_room_hint(&mut said, "Gemma 4 E2B", Some(&no_room)).is_some());
        let tools = status(local_spec::TOOLS_OFF);
        assert_eq!(no_room_hint(&mut None, "Gemma 4 E4B", Some(&tools)), None);
    }

    #[test]
    fn routing_reason_and_chat_line_explain_why_local_was_used() {
        assert_eq!(
            super::routing_reason(&["size:warm_local".into()], None),
            "already warm on this computer"
        );
        assert_eq!(
            super::routing_reason(&["local:cloud_benched".into()], None),
            "cloud models are benched"
        );
        assert_eq!(
            super::routing_reason(&[], Some("handoff:limit")),
            "cloud model hit its rate limit"
        );
        // Spec v2: badge is the model name only — no "Answered by" / routed-because.
        assert_eq!(
            super::chat_line_with_reason(
                "Gemma 4 E4B",
                false,
                None,
                None,
                Some("cloud models are benched")
            ),
            "Gemma 4 E4B"
        );
        assert!(
            !super::chat_line("Gemma 4 E4B", false, None, None).contains("Answered by"),
            "no Answered by line"
        );
        assert_eq!(
            super::loading_note(Some("already warm on this computer")),
            format!(
                "{} (Reason: already warm on this computer.)",
                super::super::local::LOCAL_LOADING_NOTE
            )
        );
        assert_eq!(
            super::local_reason(&["adult:local_only".into()], None, false, true, false),
            "keeping explicit content on this computer"
        );
        assert_eq!(
            super::local_reason(&["adult:local_only".into()], None, false, false, true),
            "18+ voice stays on this computer"
        );
        assert_eq!(
            super::local_reason(&["local:no_keys".into()], None, false, false, false),
            "no online sign-in or API key is configured"
        );
        assert_eq!(
            super::local_reason(&["size:warm_local".into()], None, false, false, false),
            "already warm on this computer"
        );
    }

    #[test]
    fn a_blind_reply_says_the_picture_wasnt_read() {
        assert_eq!(
            super::blind_line("Gemma 4 E2B"),
            "Gemma 4 E2B The picture wasn't read: \
             the model that answered on this computer can't see pictures."
        );
        // Spec v2: badge stays the model name; warning is separate.
        super::keep_line("blind-c", "Gemma 4 E2B".into());
        super::note_blind("blind-c");
        assert_eq!(super::take_line("blind-c").as_deref(), Some("Gemma 4 E2B"));
        assert_eq!(
            super::take_warning("blind-c").as_deref(),
            Some(super::BLIND_LINE)
        );
        // No model named under the reply: empty badge + warning alone.
        super::note_blind("blind-none");
        assert_eq!(super::take_line("blind-none").as_deref(), Some(""));
        assert_eq!(
            super::take_warning("blind-none").as_deref(),
            Some(super::BLIND_LINE)
        );
    }

    use super::*;

    fn loaded() -> LocalLive {
        LocalLive {
            model: Some("Gemma 4 12B".into()),
            quant: Some("Q4_K".into()),
            place: Some(Place::Gpu),
            size_mb: Some(7_039),
            ctx: Some(16_384),
            kv: Some(KvType::Q8kQ4v),
            busy: false,
            tok_s: Some(41.3),
            draft: Some(("Gemma 4 12B draft model".into(), Decision::On, Some(0.634))),
            unload_in_secs: Some(240),
            kept_loaded: false,
            stand_in: None,
            mode: Mode::Balanced,
            refusal: None,
        }
    }

    #[test]
    fn the_rows_say_what_runs_where_how_fast_its_draft_and_when_it_unloads() {
        assert_eq!(
            lines(&loaded()),
            [
                "Running now: Gemma 4 12B (Q4_K), loaded on the GPU, 6.9 GB.",
                "Mode: Balanced. The model is picked for each task from what's free right now.",
                "Last reply: 41 tok/s, with room for 16,384 tokens of chat.",
                "KV: q8 keys, q4 values.",
                "Draft model: Gemma 4 12B draft model is on and kept 63% of its guesses so far.",
                "Unloads after 4 minutes without replies.",
            ]
        );
    }

    #[test]
    fn the_rows_say_why_a_draft_model_is_off_and_when_it_stays_loaded() {
        let l = LocalLive {
            place: Some(Place::Split {
                on_gpu: 20,
                all: 49,
            }),
            busy: true,
            tok_s: None,
            draft: Some((
                "Gemma 4 31B draft model".into(),
                Decision::Off("the speed test found the draft model didn't help"),
                None,
            )),
            unload_in_secs: None,
            kept_loaded: true,
            stand_in: None,
            ..loaded()
        };
        let got = lines(&l);
        assert_eq!(
            got[0],
            "Running now: Gemma 4 12B (Q4_K), answering on the GPU and in RAM (20 of 49 layers on the GPU), 6.9 GB."
        );
        assert_eq!(got[1], Mode::Balanced.line());
        assert_eq!(
            got[2],
            "Last reply: none since it loaded, with room for 16,384 tokens of chat."
        );
        assert_eq!(got[3], "KV: q8 keys, q4 values.");
        assert_eq!(got[4], "Draft model: Gemma 4 31B draft model is off because the speed test found the draft model didn't help.");
        assert_eq!(
            got[5],
            "Stays loaded until you close the app or a game needs the memory."
        );
        let needs = LocalLive {
            draft: Some(("X".into(), Decision::NeedsTest, None)),
            ..loaded()
        };
        assert_eq!(
            lines(&needs)[4],
            "Draft model: X is off until a speed test shows it helps here; the test runs on its own when the computer is idle."
        );
        let no_room = LocalLive {
            draft: Some(("X".into(), Decision::NoRoom, None)),
            ..loaded()
        };
        assert_eq!(
            lines(&no_room)[4],
            "Draft model: X is off because the draft model doesn't fit beside the model on this computer."
        );
        // What a launch now records when the drafter doesn't fit: the same line.
        let alone = LocalLive {
            draft: Some(("X".into(), Decision::Off(local_spec::DRAFT_NO_ROOM), None)),
            ..loaded()
        };
        assert_eq!(lines(&alone)[4], lines(&no_room)[4]);
    }

    #[test]
    fn nothing_loaded_says_so() {
        let l = snapshot_empty(false);
        assert_eq!(
            lines(&l),
            ["Running now: nothing. The model loads with the next reply."]
        );
        assert!(lines(&snapshot_empty(true))[0].ends_with("and then stays loaded."));
    }

    fn snapshot_empty(kept_loaded: bool) -> LocalLive {
        LocalLive {
            model: None,
            quant: None,
            place: None,
            size_mb: None,
            ctx: None,
            kv: None,
            busy: false,
            tok_s: None,
            draft: None,
            unload_in_secs: None,
            kept_loaded,
            stand_in: None,
            mode: Mode::Balanced,
            refusal: None,
        }
    }

    #[test]
    fn where_it_runs_follows_the_launch() {
        assert_eq!(place_of(None, true), Place::Cpu);
        assert_eq!(place_of(None, false), Place::Gpu);
    }

    #[test]
    fn a_smaller_model_standing_in_for_the_pick_says_why() {
        let l = LocalLive {
            stand_in: Some(StandIn::LowBattery),
            mode: Mode::Balanced,
            ..loaded()
        };
        let rows = lines(&l);
        assert!(rows[0].starts_with("Running now: "));
        assert_eq!(rows[1], StandIn::LowBattery.line());
        assert_eq!(rows[2], Mode::Balanced.line());
        assert!(!lines(&loaded()).iter().any(|r| r.contains("smaller model")));
        let gaming = LocalLive {
            mode: Mode::Gaming,
            ..snapshot_empty(false)
        };
        assert_eq!(
            lines(&gaming),
            [
                "Running now: nothing. The model loads with the next reply.",
                "Mode: Gaming. A lighter model answers on the CPU, so your game keeps the GPU.",
            ],
            "with nothing loaded only Gaming is worth a row"
        );
    }

    #[test]
    fn a_finished_refusal_check_shows_under_the_draft_model() {
        let l = LocalLive {
            refusal: Some("Refusal check: answered 12 of 12 everyday asks on this PC.".into()),
            ..loaded()
        };
        let rows = lines(&l);
        let draft = rows
            .iter()
            .position(|r| r.starts_with("Draft model:"))
            .expect("draft row");
        assert_eq!(
            rows[draft + 1],
            "Refusal check: answered 12 of 12 everyday asks on this PC."
        );
        assert!(
            rows.iter().any(|r| r == "KV: q8 keys, q4 values."),
            "KV rung shows on running rows: {rows:?}"
        );
        assert!(!lines(&loaded())
            .iter()
            .any(|r| r.starts_with("Refusal check")));
    }

    #[test]
    fn the_line_under_a_reply_says_which_model_answered_and_why() {
        use super::super::local_scale::{Source, SpeedQuality};
        use nyx_core::local_skills::TaskKind;
        use SpeedQuality::{Balanced, Quality, Speed};
        // Spec v2: badge shows the routed model name only — no "Answered by".
        let line = |draft, stand_in, ask| chat_line("Gemma 4 E2B", draft, stand_in, ask);
        assert_eq!(line(true, None, None), "Gemma 4 E2B");
        assert_eq!(line(false, None, None), "Gemma 4 E2B");
        assert!(!line(true, None, None).contains("Answered by"));
        let asked = |t, s| Some(StandIn::Asked(t, s));
        assert_eq!(
            line(
                true,
                asked(Speed, Source::Words),
                Some(AskOutcome::Got(Speed, Source::Words))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                true,
                asked(Speed, Source::Pin),
                Some(AskOutcome::Got(Speed, Source::Pin))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                true,
                asked(Quality, Source::Words),
                Some(AskOutcome::Got(Quality, Source::Words))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                false,
                asked(Quality, Source::Pin),
                Some(AskOutcome::Got(Quality, Source::Pin))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                true,
                Some(StandIn::Performance),
                Some(AskOutcome::Got(Quality, Source::Words))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(true, None, Some(AskOutcome::Got(Balanced, Source::Pin))),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                true,
                None,
                Some(settle(AskOutcome::Got(Quality, Source::Words), false))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                true,
                Some(StandIn::Tight),
                Some(settle(AskOutcome::Got(Quality, Source::Pin), false))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                true,
                None,
                Some(AskOutcome::Refused(Speed, Refused::NoRoom))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                true,
                Some(StandIn::Tight),
                Some(settle(AskOutcome::Got(Balanced, Source::Pin), false))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                true,
                Some(StandIn::Performance),
                Some(AskOutcome::Refused(Speed, Refused::Busy(Source::Pin)))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                true,
                None,
                Some(AskOutcome::Refused(Speed, Refused::Busy(Source::Words)))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                true,
                None,
                Some(AskOutcome::Refused(Quality, Refused::LowBattery))
            ),
            "Gemma 4 E2B"
        );
        for old in [StandIn::Tight, StandIn::LowBattery, StandIn::Lighter] {
            assert_eq!(
                line(
                    true,
                    Some(old),
                    Some(settle(AskOutcome::Got(Speed, Source::Pin), true))
                ),
                "Gemma 4 E2B",
                "{old:?}"
            );
        }
        assert_eq!(
            line(
                true,
                Some(StandIn::Lighter),
                Some(settle(AskOutcome::Got(Speed, Source::Words), true))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                false,
                None,
                Some(AskOutcome::Refused(Quality, Refused::KeptLoaded))
            ),
            "Gemma 4 E2B"
        );
        assert_eq!(
            line(
                false,
                None,
                Some(AskOutcome::Refused(Speed, Refused::Forced))
            ),
            "Gemma 4 E2B"
        );
        // Badge text is stable across stand-ins; Settings still owns the reason.
        let why = |s| line(false, Some(s), None);
        assert_eq!(why(StandIn::LowBattery), "Gemma 4 E2B");
        assert_eq!(why(StandIn::OutOfMemory), "Gemma 4 E2B");
        assert_eq!(why(StandIn::Gaming), "Gemma 4 E2B");
        assert_eq!(why(StandIn::Lighter), "Gemma 4 E2B");
        assert_eq!(why(StandIn::Performance), "Gemma 4 E2B");
        assert_eq!(why(StandIn::BestFor(TaskKind::Reason)), "Gemma 4 E2B");
        assert_eq!(why(StandIn::Asked(Speed, Source::Words)), "Gemma 4 E2B");
        // Switching A → B updates the badge text.
        assert_eq!(
            chat_line("Qwen3-Coder 14B", false, None, None),
            "Qwen3-Coder 14B"
        );
        assert_eq!(
            chat_line("Qwen3-Coder 30B", false, None, None),
            "Qwen3-Coder 30B"
        );
        // Settings stand-in rows still use StandIn::reason (not the badge).
        for s in [
            StandIn::LowBattery,
            StandIn::OutOfMemory,
            StandIn::Gaming,
            StandIn::Lighter,
            StandIn::Tight,
            StandIn::Performance,
            StandIn::BestFor(TaskKind::Reason),
            StandIn::Asked(Quality, Source::Pin),
        ] {
            let row = s.line();
            let clause = s.reason();
            assert!(
                row.starts_with(&format!("Running {clause}. ")),
                "{s:?}: {row} / {clause}"
            );
        }
    }

    #[test]
    fn a_chats_line_is_taken_once_and_a_failed_step_drops_it() {
        let id = "shell-line-test";
        if let Ok(mut lines) = LAST_LINE.lock() {
            lines.insert(id.to_string(), "Gemma 4 E2B".into());
        }
        assert_eq!(take_line(id).as_deref(), Some("Gemma 4 E2B"));
        assert_eq!(take_line(id), None);
        if let Ok(mut kinds) = LAST_KIND.lock() {
            kinds.insert(id.to_string(), TaskKind::Code);
        }
        assert_eq!(take_kind(id), Some(TaskKind::Code));
        assert_eq!(take_kind(id), None);
        if let Ok(mut lines) = LAST_LINE.lock() {
            lines.insert(id.to_string(), "stale".into());
        }
        if let Ok(mut kinds) = LAST_KIND.lock() {
            kinds.insert(id.to_string(), TaskKind::Code);
        }
        forget_line(id);
        assert_eq!(take_line(id), None);
        assert_eq!(take_kind(id), None);
    }

    #[test]
    fn a_cloud_reply_keeps_its_display_name_and_id_and_a_failed_step_drops_both() {
        let id = "shell-cloud-line-test";
        note_cloud_reply(id, "grok-4.7");
        assert_eq!(take_line(id).as_deref(), Some("Grok 4.7"));
        assert_eq!(take_model(id).as_deref(), Some("grok-4.7"));
        assert_eq!(take_model(id), None);
        note_cloud_reply(id, "some-unlisted-model");
        assert_eq!(take_line(id).as_deref(), Some("some-unlisted-model"));
        assert_eq!(take_model(id).as_deref(), Some("some-unlisted-model"));
        keep_line(id, "NVIDIA Nemotron-Labs Cascade-3 30B-A3B".into());
        keep_model(id, "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m".into());
        forget_line(id);
        assert_eq!(take_line(id), None);
        assert_eq!(take_model(id), None);
    }

    #[test]
    fn a_chat_reads_as_here_only_after_a_step_here() {
        assert!(!runs_here("voice-c1"));
        assert!(!must_stay_here("voice-c1"));
        note_step_here("voice-c1", true, false);
        assert!(runs_here("voice-c1"));
        assert!(!must_stay_here("voice-c1"));
        assert!(!runs_here("voice-c2"));
        note_step_here("voice-c2", true, true);
        assert!(must_stay_here("voice-c2"));
        note_step_here("voice-c1", false, false);
        assert!(!runs_here("voice-c1"));
        assert!(runs_here("voice-c2"));
    }

    #[test]
    fn a_slow_reply_says_so_once_per_model() {
        let mut said = None;
        assert_eq!(super::slow_hint(&mut said, "Gemma 4 12B", None, None), None);
        assert_eq!(
            super::slow_hint(&mut said, "Gemma 4 12B", Some(5.0), None),
            None
        );
        assert_eq!(
            super::slow_hint(&mut said, "Gemma 4 12B", Some(41.3), None),
            None
        );
        assert_eq!(said, None, "a fast reply says nothing and keeps nothing");
        assert_eq!(
            super::slow_hint(&mut said, "Gemma 4 12B", Some(3.2), None).as_deref(),
            Some("This computer's model is answering slowly, about 3.2 tokens a second. A smaller model in Settings will feel quicker.")
        );
        assert_eq!(
            super::slow_hint(&mut said, "Gemma 4 12B", Some(2.0), None),
            None
        );
        assert!(super::slow_hint(&mut said, "Qwen3 8B", Some(4.9), None).is_some());
        assert_eq!(said.as_deref(), Some("Qwen3 8B"));
    }

    #[test]
    fn a_slow_split_names_the_cpu_and_a_smaller_model_once() {
        let mut said = None;
        let split = super::smaller_than(None);
        assert_eq!(
            super::slow_hint(&mut said, "gemma-4-31b-q4", Some(2.4), Some(&split)).as_deref(),
            Some("This computer's model is answering slowly, about 2.4 tokens a second, because part of it runs on the CPU. A smaller quant of this model that fits the GPU will feel much quicker. Your pick stays until you change it in Settings.")
        );
        assert_eq!(
            super::slow_hint(&mut said, "gemma-4-31b-q4", Some(2.4), Some(&split)),
            None
        );
        let seed = nyx_core::local_setup::model_by_id("hermes-4.3-36b-heretic-i1-iq4_xs");
        let next = crate::route::local_autoconfig::next_smaller(seed.unwrap().id).unwrap();
        assert_eq!(
            super::smaller_than(seed),
            format!("A smaller model such as {}", next.name)
        );
    }
}
