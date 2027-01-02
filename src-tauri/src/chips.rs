//! Quick chips in the shell: the cabin's engine, chip memory, ranker and log
//! (`nyx_core::chips`), so both apps suggest the same next steps.
//!
//! Only what the page can do crosses to it. A chip asks (its text goes in the
//! box or is sent) or goes (it opens a page). The cabin's one-tap chips
//! (backup snooze, radar remind), its review chips (a `/sh` draft) and the
//! retired model and effort chips stay on the Rust side.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use nyx_core::learn::{decide, habit, hub};
use nyx_core::{
    ChipAction, ChipClient, ChipInput, ChipMemory, ChipSignals, QuickChip, RankCtx, SkillMd,
};
use serde::{Deserialize, Serialize};

use crate::settings::Lane;

/// The composer's row and Home's row, as the cabin names them in the log.
pub const COMPOSER: &str = "composer";
pub const HOME: &str = "home";
/// The command palette before anything is typed.
pub const PALETTE: &str = "palette";
/// Project-attached Chat composer (wire name `"code"`, kept for chip log
/// compatibility): the open chat's row with coding starters.
pub const CODE: &str = "code";
/// The reply's chips, saved per chat (`FollowUps`).
const FOLLOW_UPS_FILE: &str = "shell_follow_ups.json";
/// Chats whose follow-ups are kept, newest first.
const FOLLOW_UPS_KEPT: usize = 64;

/// What a tap does on the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tap {
    /// `value` goes in the box, or is sent when the box is empty.
    Ask,
    /// Opens `view`.
    Go,
    /// Opens the note dialog for the game `note_for` names.
    Note,
}

/// A chip as the page gets it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Chip {
    pub id: String,
    pub label: String,
    pub value: String,
    pub action: Tap,
    /// Why this chip is here, for the chip's "Why this?" tip.
    pub hint: String,
    pub primary: bool,
    /// The page a Go chip opens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<&'static str>,
    /// For a follow-up: the mode its reply was written in (`chat` or
    /// `plan`), which the tap puts back.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mode: String,
    /// For a Note chip: the Steam app id of the game.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_for: Option<u32>,
}

/// The shell page for a cabin page a chip opens, if the shell has one.
pub fn shell_view(nav: &str) -> Option<&'static str> {
    Some(match nav {
        "settings" => "settings",
        "history" => "history",
        "workboard" => "workboard",
        "pulse" => "pulse",
        "skills" => "skills",
        "night" => "automations",
        "agents" => "agents",
        "chat" => "chat",
        // The page's own id (`viewRegistry.ts`) has a dash.
        "printlab" => "print-lab",
        _ => return None,
    })
}

/// The chip as the page gets it, or `None` when the page can't do it: a
/// retired model or effort chip, the old Undo, a one-tap Do chip, a review
/// chip other than a game note (the shell has no `/sh`), or a page the shell
/// doesn't have.
pub fn wire(chip: &QuickChip, mode: &str) -> Option<Chip> {
    if nyx_core::retired_mode_value(&chip.value) || chip.id == nyx_core::UNDO_CHIP_ID {
        return None;
    }
    let (action, view) = match nyx_core::chip_action(chip) {
        ChipAction::Ask => (Tap::Ask, None),
        ChipAction::Go => (
            Tap::Go,
            Some(nyx_core::nav_from_chip_value(&chip.value).and_then(shell_view)?),
        ),
        ChipAction::Review if note_for(chip).is_some() => (Tap::Note, None),
        ChipAction::Do | ChipAction::Review => return None,
    };
    let follow_up = chip
        .id
        .starts_with(nyx_core::chip_trailer::REPLY_CHIP_PREFIX);
    Some(Chip {
        id: chip.id.clone(),
        label: chip.label.clone(),
        value: chip.value.clone(),
        action,
        hint: chip.hint.clone(),
        primary: chip.primary,
        view,
        mode: if follow_up && action == Tap::Ask {
            mode.to_string()
        } else {
            String::new()
        },
        note_for: if action == Tap::Note {
            note_for(chip)
        } else {
            None
        },
    })
}

/// The game a game-note chip is for.
fn note_for(chip: &QuickChip) -> Option<u32> {
    nyx_core::game_companion::note_app_id(&chip.id)
}

/// The chips the page can show, in order.
fn wired(chips: &[QuickChip], mode: &str) -> Vec<Chip> {
    chips.iter().filter_map(|c| wire(c, mode)).collect()
}

/// A reply's chips, saved with the chat until it moves on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowUps {
    pub chips: Vec<QuickChip>,
    /// The chat's user turns when the reply ended; another turn retires them.
    pub at: usize,
    /// The mode the reply was written in.
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub saved_ms: u64,
    /// How that turn ended.
    #[serde(default)]
    pub last: LastTurn,
}

/// How a chat's last turn ended, for its row's chips.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LastTurn {
    /// It ended in an error.
    pub failed: bool,
    /// The reply was cut off at the output limit.
    pub truncated: bool,
    /// Its final tool step failed.
    pub tool_failed: bool,
}

/// Follow-ups go through one lock, so two chats ending at once keep both.
static FOLLOW_UPS_IO: Mutex<()> = Mutex::new(());

fn read_follow_ups(dir: &Path) -> HashMap<String, FollowUps> {
    std::fs::read_to_string(dir.join(FOLLOW_UPS_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Saves `ups` as the chat's follow-ups, or clears them when there are none.
pub fn save_follow_ups(dir: &Path, chat: &str, ups: Option<FollowUps>) -> Result<(), String> {
    let _io = FOLLOW_UPS_IO.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_follow_ups(dir);
    match ups {
        Some(ups) => {
            all.insert(chat.to_string(), ups);
        }
        None => {
            if all.remove(chat).is_none() {
                return Ok(());
            }
        }
    }
    if all.len() > FOLLOW_UPS_KEPT {
        let mut by_age: Vec<(u64, String)> =
            all.iter().map(|(k, v)| (v.saved_ms, k.clone())).collect();
        by_age.sort();
        for (_, old) in by_age.iter().take(all.len() - FOLLOW_UPS_KEPT) {
            all.remove(old);
        }
    }
    let raw = serde_json::to_string(&all).map_err(|e| e.to_string())?;
    nyx_core::pulse_writer::write_atomic(&dir.join(FOLLOW_UPS_FILE), &raw)
}

/// Saves how a turn ended and its chips, or clears what the chat had when
/// there is nothing to say: a message asked again keeps the same turn count,
/// so an earlier try's error would otherwise still show.
pub fn keep_turn(dir: &Path, chat: &str, ups: FollowUps) {
    let empty = ups.chips.is_empty() && ups.last == LastTurn::default();
    let _ = save_follow_ups(dir, chat, (!empty).then_some(ups));
}

/// The chat's follow-ups while they still belong to its last reply.
pub fn follow_ups(dir: &Path, chat: &str, turns: usize) -> Option<FollowUps> {
    let _io = FOLLOW_UPS_IO.lock().unwrap_or_else(|e| e.into_inner());
    read_follow_ups(dir)
        .remove(chat)
        .filter(|ups| ups.at == turns)
}

/// The person's turns in a transcript.
pub fn user_turns(pairs: &[(String, String)]) -> usize {
    pairs.iter().filter(|(role, _)| role == "user").count()
}

/// A chat's transcript for the chip engine: the chips block a reply ended
/// with is not part of what was said.
pub fn chat_pairs(info: &nyx_agent::SessionInfo) -> Vec<(String, String)> {
    nyx_agent::transcript_pairs(info)
        .into_iter()
        .map(|(role, text)| {
            if role == "assistant" {
                let (shown, _) = nyx_core::split_chip_trailer(&text);
                (role, shown)
            } else {
                (role, text)
            }
        })
        .collect()
}

/// The reply's chips, from its chips block, or the local reading of the turn
/// when the block is off or gave none.
pub fn reply_chips(said: &str, reply: &str, block: &str, failed: bool) -> Vec<QuickChip> {
    // Small talk, feelings and hanging out never grow a chip, including one
    // the model wrote and the local fallback.
    if nyx_agent::route::intent::small_talk_turn(said) {
        return Vec::new();
    }
    // A turn that ends on a "how do you want this" question waits for the
    // user's own words; a chip would answer for them.
    if nyx_core::amr::is_task_question(reply) {
        return Vec::new();
    }
    let chips = nyx_core::parse_chip_trailer_for_turn(block, said, reply);
    if !chips.is_empty() {
        return chips;
    }
    // An empty `<chips></chips>` means "nothing", not "invent some".
    if nyx_core::chip_block_empty(block) {
        return Vec::new();
    }
    nyx_core::chips::reply_suggestions(said, reply, failed)
}

/// Whether a finished turn gets follow-ups. Btw asks only look, and a
/// stopped or halted turn is not a reply to build on.
pub fn follow_ups_wanted(btw: bool, stop: &str) -> bool {
    !btw && stop != "cancelled" && stop != crate::agent::HALTED
}

/// Whether a page with Print Lab can act on a chip.
fn can_show(chip: &QuickChip) -> bool {
    wire(chip, "").is_some()
}

fn can_show_without_print_lab(chip: &QuickChip) -> bool {
    wire(chip, "").is_some_and(|c| c.view != Some("print-lab"))
}

/// The chips the page that asked can act on. Print Lab opens on a desktop
/// only: not in a paired browser, and not in the phone app.
fn shows(remote: bool, caps: &crate::capabilities::Capabilities) -> fn(&QuickChip) -> bool {
    if caps.print_lab && !remote {
        can_show
    } else {
        can_show_without_print_lab
    }
}

/// What the page asks a row for.
pub struct RowAsk<'a> {
    pub surface: &'a str,
    /// The open chat's transcript and draft; empty for Home.
    pub chat: &'a [(String, String)],
    pub draft: &'a str,
    pub follow_ups: &'a [QuickChip],
    /// How the open chat's last turn ended.
    pub last: LastTurn,
    /// The person's own saved skills that are on.
    pub skill_count: u32,
    /// The project folder last worked in, by name; empty for none.
    pub last_project: &'a str,
    pub mode: &'a str,
    /// Some AI source can answer ([`crate::ai_ready`]).
    pub ai_ready: bool,
    pub first_run: bool,
    pub hour: u8,
    pub weekday: u8,
    pub quiet_hours: bool,
    pub now_ms: u64,
    /// Feature chips (focus help) prepended into the pool.
    pub extra: &'a [QuickChip],
    /// The skills that are installed and on: a habit chip runs one of these.
    pub skills: &'a [SkillMd],
    /// A paired browser asked, not the desktop window.
    pub remote: bool,
    /// Settings → Behavior: the composer's near ties lean this way.
    pub lane: Lane,
}

/// What a row keeps in this process between showing it and the tap: the
/// ranker's notes (never saved) and the chips the page was given.
pub struct Rows {
    ranked: Vec<nyx_core::chip_rank::RankedChip>,
    shown: HashMap<String, Vec<QuickChip>>,
    /// The chip each row last lost to ×, for Undo and "Don't suggest again".
    /// Kept after an Undo: the page shows it again before the next row.
    hidden: HashMap<String, QuickChip>,
    habits: Option<RowHabits>,
    /// Rows draw by the date and this install's salt.
    daily: bool,
}

impl Default for Rows {
    fn default() -> Self {
        Self {
            ranked: Vec::new(),
            shown: HashMap::new(),
            hidden: HashMap::new(),
            habits: None,
            // Unit tests expect the same rows on every run.
            daily: !cfg!(test),
        }
    }
}

impl Rows {
    /// Rows that draw the same on every day and install, for tests.
    #[doc(hidden)]
    pub fn fixed_seeds() -> Self {
        Self {
            daily: false,
            ..Self::default()
        }
    }
}

/// What the person chose for a chip they had just hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HiddenAnswer {
    /// Put it back.
    Undo,
    /// Don't suggest it again.
    Mute,
}

/// The habit chips the composer's row was given on one boundary. A repaint of
/// that row takes them from here: only a new row weighs habits again.
struct RowHabits {
    boundary: u64,
    chips: Vec<QuickChip>,
}

/// The desktop and a paired browser each keep their own last row per
/// surface: their rows differ (a browser gets no game chips), so one
/// asking never drops the chip the other is about to tap.
fn shown_key(surface: &str, remote: bool) -> String {
    format!("{}:{surface}", if remote { "web" } else { "app" })
}

/// Who the chip log notes a row or a tap for: each client's rows are its own.
fn client(remote: bool) -> ChipClient {
    if remote {
        ChipClient::Web
    } else {
        ChipClient::App
    }
}

/// The ranked row for one surface, logged as shown. Chip memory is read
/// fresh each time, so the cabin's own picks count here too.
pub fn row(dir: &Path, rows: &Mutex<Rows>, ask: RowAsk<'_>) -> Vec<Chip> {
    let mut held = rows.lock().unwrap_or_else(|e| e.into_inner());
    let mut mem = nyx_core::load_chip_memory(dir);
    mem.ranker.last = std::mem::take(&mut held.ranked);
    let seed = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (ask.surface, ask.chat.len(), ask.hour, ask.follow_ups.len()).hash(&mut h);
        if held.daily {
            nyx_core::chip_health::daily_seed(&mut mem, h.finish(), ask.now_ms, ask.hour)
        } else {
            h.finish()
        }
    };
    let ctx = RankCtx {
        surface: ask.surface,
        client: client(ask.remote),
        hour: ask.hour,
        now_ms: ask.now_ms,
        seed,
        max: nyx_core::CHIP_ROW_MAX,
    };
    let mut pool = ready_pool(&mem, &ask, ask.extra);
    let habits = habits_for(&mut held.habits, &mem, &ask, &pool, ctx);
    if !habits.is_empty() {
        // Built again with them, so they pass every filter the others did.
        pool = ready_pool(&mem, &ask, &[ask.extra, &habits].concat());
    }
    // The pool holds only chips this page can do (`can_show`), so the row,
    // the log and the tap all see the same ones.
    let shown = nyx_core::rank_quick_chips(&mut mem, pool, ctx);
    nyx_core::log_chips_shown(
        &mut mem,
        ask.surface,
        client(ask.remote),
        &shown,
        ask.now_ms,
    );
    held.ranked = std::mem::take(&mut mem.ranker.last);
    let out = wired(&shown, ask.mode);
    held.shown.insert(shown_key(ask.surface, ask.remote), shown);
    // Saved under the lock: a tap and a row never write over each other.
    let _ = nyx_core::save_chip_memory(dir, &mem);
    drop(held);
    out
}

/// Under every chip that shows whatever is typed (85 and up), so a habit
/// leaves the row while the draft is about something else.
const HABIT_SCORE: f32 = 84.0;

/// The learned habit chips that belong in this row: the main composer on the
/// desktop only, and nothing during quiet hours, a game, a running turn or
/// Halt. A held-back or gated row asks for none, so it never spends the
/// day's try.
fn habits_for(
    kept: &mut Option<RowHabits>,
    mem: &ChipMemory,
    ask: &RowAsk<'_>,
    pool: &[QuickChip],
    ctx: RankCtx<'_>,
) -> Vec<QuickChip> {
    if ask.surface != COMPOSER || ask.remote || ask.skills.is_empty() {
        return Vec::new();
    }
    let now = hub::context().situation();
    if ask.quiet_hours || now.quiet || now.busy || now.halted {
        return Vec::new();
    }
    // The first-run guide keeps its row.
    if pool.iter().any(|c| c.id.starts_with("guide-")) {
        return Vec::new();
    }
    let boundary = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (ctx.seed, ask.chat.last()).hash(&mut h);
        for skill in ask.skills {
            (&skill.name, &skill.slash).hash(&mut h);
        }
        hub::dial(decide::Area::Chips).as_str().hash(&mut h);
        h.finish()
    };
    if let Some(row) = kept.as_ref().filter(|row| row.boundary == boundary) {
        let mut chips = row.chips.clone();
        chips.retain(|c| hub::habit_stands(&c.id));
        return chips;
    }
    if !nyx_core::chip_rank::row_shows(mem, pool, ctx) {
        return Vec::new();
    }
    let skills = offerable(mem, ask, pool);
    let chips = hub::habit_chips(&skills, now, HABIT_SCORE, ask.now_ms);
    *kept = Some(RowHabits {
        boundary,
        chips: chips.clone(),
    });
    chips
}

/// The skills whose habit chip could stay on this row. The rest are left out
/// before the habits are weighed: hidden for good, just asked for, or already
/// there as a feature's offer or a chip the person pinned.
fn offerable(mem: &ChipMemory, ask: &RowAsk<'_>, pool: &[QuickChip]) -> Vec<SkillMd> {
    let said = ask
        .chat
        .iter()
        .rev()
        .find(|(role, _)| role == "user")
        .map_or("", |(_, text)| text.as_str());
    let mut taken = nyx_core::chip_rank::pinned_chips(pool, ask.now_ms);
    taken.extend(ask.extra);
    ask.skills
        .iter()
        .filter(|skill| {
            let chip = habit::skill_chip(skill);
            !nyx_core::chip_dismissed_for_good(mem, &chip)
                && !nyx_core::echoes_source(&chip.label, said)
                && !nyx_core::echoes_source(&chip.value, said)
                && !taken.iter().any(|t| {
                    t.value.eq_ignore_ascii_case(&chip.value)
                        || t.label.eq_ignore_ascii_case(&chip.label)
                })
        })
        .cloned()
        .collect()
}

/// The surface's candidates with `extra` in front, ready to rank.
fn ready_pool(mem: &ChipMemory, ask: &RowAsk<'_>, extra: &[QuickChip]) -> Vec<QuickChip> {
    let mut chips = pool(mem, ask, extra);
    if ask.surface == CODE {
        nyx_core::swap_in_code_starters(&mut chips, ask.chat.is_empty());
        // The starters join after the pool dropped the hidden chips.
        chips.retain(|c| {
            !nyx_core::chip_snoozed(mem, c, ask.now_ms)
                && !nyx_core::chip_dismissed_for_good(mem, c)
        });
    }
    // Only the open chat's row leans; Home and the palette stay as ranked.
    if ask.surface == COMPOSER {
        lean(&mut chips, ask.lane);
    }
    chips
}

fn pool(mem: &ChipMemory, ask: &RowAsk<'_>, extra: &[QuickChip]) -> Vec<QuickChip> {
    let last_slash = mem.last_slash.clone().unwrap_or_default();
    let last_surface = mem.last_surface.clone().unwrap_or_default();
    nyx_core::build_quick_chips(ChipInput {
        chat: ask.chat,
        draft: ask.draft,
        ai_ready: ask.ai_ready,
        // The router alone picks the model: chips always see Auto.
        mode: "auto",
        thread_title: "",
        usage_messages: 0,
        memory: mem,
        dismissed: &[],
        reply_chips: ask.follow_ups,
        last_failed: ask.last.failed,
        last_truncated: ask.last.truncated,
        last_tool_failed: ask.last.tool_failed,
        hour: ask.hour,
        now_ms: ask.now_ms,
        max: nyx_core::CHIP_HARD_MAX,
        other_threads: &[],
        excluded_dedup_keys: None,
        first_run: ask.first_run,
        last_slash: &last_slash,
        last_surface: &last_surface,
        last_project: ask.last_project,
        skill_count: ask.skill_count,
        session_mode: ask.mode,
        signals: ChipSignals {
            weekday: ask.weekday,
            quiet_hours: ask.quiet_hours,
            connector_tools_unreachable: nyx_agent::mcp::connected_service_names().is_empty(),
            ..ChipSignals::default()
        },
        extra,
        can_show: shows(ask.remote, &crate::capabilities::current()),
    })
}

/// Lean the pool toward the lane before the ranker sees it, as the cabin
/// did. The lane only breaks near ties: an on-lane chip gains at most two
/// thirds of a tenth of the top score, so a much stronger suggestion is never
/// pushed down for being off-lane, and the ranker weighs the leaned score
/// like any other, so the row it logs is the row that shows. A chip that leads
/// for how the last turn ended gains as much as any on-lane chip, so it stays
/// first.
pub fn lean(chips: &mut [QuickChip], lane: Lane) {
    let top = chips.iter().map(|c| c.score).fold(0.0_f32, f32::max);
    let step = (top * 0.1).max(f32::EPSILON) / 3.0;
    for c in chips.iter_mut() {
        let leads = c.score == top && nyx_core::is_turn_outcome_chip(&c.id);
        let rank = if leads { 0 } else { lane_rank(c, lane) };
        c.score += step * f32::from(2 - rank);
    }
    chips.sort_by(|a, b| b.score.total_cmp(&a.score));
}

/// A feature's own offers (code resume, focus help, backup and the rest)
/// keep the order the feature gave them.
const FEATURE_OFFER_IDS: &[&str] = &[
    "model:", "resume:", "backup:", "tidy:", "radar:", "game:", "focus:",
];

/// 0 on the lane, 1 neither way, 2 the other lane's.
fn lane_rank(c: &QuickChip, lane: Lane) -> u8 {
    if FEATURE_OFFER_IDS.iter().any(|p| c.id.starts_with(p)) {
        return 0;
    }
    let (on, off) = match lane {
        Lane::Coding => (leans_coding(c), leans_life(c)),
        Lane::Life => (leans_life(c), leans_coding(c)),
    };
    if on {
        0
    } else if off {
        2
    } else {
        1
    }
}

fn chip_blob(c: &QuickChip) -> String {
    format!("{} {} {}", c.id, c.label, c.value).to_ascii_lowercase()
}

/// Life is Imagine only: the lane doesn't rebrand any other chip.
fn leans_life(c: &QuickChip) -> bool {
    chip_blob(c).contains("imagine")
}

fn leans_coding(c: &QuickChip) -> bool {
    let blob = chip_blob(c);
    c.kind == nyx_core::ChipKind::Shell
        || ["ship", "fix", "skill", "/sh"]
            .iter()
            .any(|w| blob.contains(w))
}

static CHIP_MEM_LOCK: Mutex<()> = Mutex::new(());

/// The person sent a message from the desktop while `surface` was up: the
/// desktop's row there notes how long it stood (`chip_health`). Rows-locked
/// like a tap, so the two never write over each other.
pub fn next_step(dir: &Path, rows: &Mutex<Rows>, surface: &str, now: u64) {
    let held = rows.lock().unwrap_or_else(|e| e.into_inner());
    let _mem_guard = CHIP_MEM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut mem = nyx_core::load_chip_memory(dir);
    if mem.events.is_empty() {
        return;
    }
    mem.ranker.last = held.ranked.clone();
    // A project chat's composer is the `code` surface. The newest row of
    // the two is the one that was up.
    let in_project = surface == COMPOSER
        && mem
            .events
            .iter()
            .rev()
            .find(|e| e.client == ChipClient::App && matches!(e.surface.as_str(), COMPOSER | CODE))
            .is_some_and(|e| e.surface == CODE);
    let surface = if in_project { CODE } else { surface };
    nyx_core::log_chip_next_action(&mut mem, surface, ChipClient::App, now);
    // Saved under the lock: a tap and a row never write over each other.
    let _ = nyx_core::save_chip_memory(dir, &mem);
    drop(held);
}

/// A tap or a hide on a chip the page was shown. Only a chip from that
/// surface's last row counts, or the one an Undo put back: the page names
/// it, it can't make one up. A hide is "not now": the chip stays away for
/// [`nyx_core::CHIP_SNOOZE_MS`] and teaches nothing until [`settle_hidden`]
/// says it should. Returns the chip, for the tap to act on.
pub fn outcome(
    dir: &Path,
    rows: &Mutex<Rows>,
    surface: &str,
    id: &str,
    picked: bool,
    clock: (u8, u8, u64),
    remote: bool,
) -> Option<QuickChip> {
    let (hour, weekday, now) = clock;
    let key = shown_key(surface, remote);
    let mut held = rows.lock().unwrap_or_else(|e| e.into_inner());
    let chip = held
        .shown
        .get(&key)
        .and_then(|row| row.iter().find(|c| c.id == id))
        .or_else(|| held.hidden.get(&key).filter(|c| c.id == id))
        .cloned()?;
    if !picked {
        let _mem_guard = CHIP_MEM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut mem = nyx_core::load_chip_memory(dir);
        nyx_core::snooze_chip(&mut mem, &chip, now);
        nyx_core::set_row_aside(&mut mem, surface, client(remote));
        let _ = nyx_core::save_chip_memory(dir, &mem);
        if let Some(row) = held.shown.get_mut(&key) {
            row.retain(|c| c.id != id);
        }
        held.hidden.insert(key, chip.clone());
        return Some(chip);
    }
    // An anticipation offer clears and raises trust; it never teaches chip
    // memory.
    if nyx_core::anticipation::is_chip_id(id) {
        nyx_core::learn::hub::note_all(nyx_core::anticipation::accept_signals(id, now));
        let _ = nyx_core::anticipation::update_store(dir, |store| {
            nyx_core::anticipation::dismiss_at(store, id, now);
            Ok(())
        });
        held.shown.remove(&key);
        held.hidden.remove(&key);
        drop(held);
        return Some(chip);
    }
    let _mem_guard = CHIP_MEM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut mem = nyx_core::load_chip_memory(dir);
    mem.ranker.last = held.ranked.clone();
    nyx_core::log_chip_outcome(&mut mem, surface, client(remote), &chip, true, now);
    nyx_core::remember_chip_click(&mut mem, &chip, None, now, hour);
    // A live-state chip's label names a game or an app, not a habit.
    if nyx_core::quick_chip_intent(&chip).is_some() {
        nyx_core::remember_intent(&mut mem, &chip.label, &chip.value, now, hour, weekday);
    }
    // The row was acted on: the next showing is a new one.
    held.shown.remove(&key);
    held.hidden.remove(&key);
    if key == shown_key(COMPOSER, false) {
        held.habits = None;
    }
    // Saved under the lock: a tap and a row never write over each other.
    let _ = nyx_core::save_chip_memory(dir, &mem);
    drop(held);
    Some(chip)
}

/// Undo or "Don't suggest again" on the chip `surface` just hid. Undo lifts
/// the snooze and leaves no trace; mute hides it for good and teaches the
/// ranker. False when `id` is not that chip.
pub fn settle_hidden(
    dir: &Path,
    rows: &Mutex<Rows>,
    surface: &str,
    id: &str,
    answer: HiddenAnswer,
    (hour, now): (u8, u64),
    remote: bool,
) -> bool {
    let key = shown_key(surface, remote);
    let mut held = rows.lock().unwrap_or_else(|e| e.into_inner());
    let Some(chip) = held.hidden.get(&key).filter(|c| c.id == id).cloned() else {
        return false;
    };
    let _mem_guard = CHIP_MEM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut mem = nyx_core::load_chip_memory(dir);
    match answer {
        HiddenAnswer::Undo => nyx_core::unsnooze_chip(&mut mem, &chip),
        HiddenAnswer::Mute => {
            held.hidden.remove(&key);
            // An anticipation offer closes in its own store, rating-neutral:
            // it never teaches chip memory or learn::hub.
            if nyx_core::anticipation::is_chip_id(id) {
                let mut dismissed_text = None;
                let ok = nyx_core::anticipation::update_store(dir, |store| {
                    let canonical = nyx_core::anticipation::normalize_loop_key(id);
                    dismissed_text = store
                        .loops
                        .iter()
                        .find(|l| nyx_core::anticipation::normalize_loop_key(&l.key) == canonical)
                        .map(|l| l.display_text().to_string());
                    nyx_core::anticipation::dismiss_at(store, id, now);
                    Ok(())
                })
                .is_ok();
                drop(_mem_guard);
                drop(held);
                let primary = dismissed_text.as_deref().unwrap_or(&chip.label);
                crate::pulse_digests::record_surface_dismissed(dir, primary, Some(&chip.value), now);
                return ok;
            }
            mem.ranker.last = held.ranked.clone();
            nyx_core::log_chip_outcome(&mut mem, surface, client(remote), &chip, false, now);
            nyx_core::remember_chip_dismiss(&mut mem, &chip, now, hour);
            let saved = nyx_core::save_chip_memory(dir, &mem).is_ok();
            drop(_mem_guard);
            drop(held);
            crate::pulse_digests::record_surface_dismissed(dir, &chip.label, Some(&chip.value), now);
            return saved;
        }
    }
    nyx_core::save_chip_memory(dir, &mem).is_ok()
}

/// Custom chips the person wrote in Settings → Behavior.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomChipDto {
    pub id: String,
    pub label: String,
    pub value: String,
    pub pinned: bool,
}

/// List custom/pinned chips for Settings.
#[tauri::command]
pub(crate) async fn get_custom_chips(app: tauri::AppHandle) -> Result<Vec<CustomChipDto>, String> {
    crate::off_main(move || {
        use tauri::Manager;
        let state = app.state::<crate::ShellState>();
        let mem = nyx_core::load_chip_memory(&state.config_dir);
        Ok(mem
            .custom
            .into_iter()
            .map(|c| CustomChipDto {
                id: c.id,
                label: c.label,
                value: c.value,
                pinned: c.pinned,
            })
            .collect())
    })
    .await?
}

/// Replace custom/pinned chips from Settings. Empty labels/values are dropped.
#[tauri::command]
pub(crate) async fn set_custom_chips(
    app: tauri::AppHandle,
    chips: Vec<CustomChipDto>,
) -> Result<Vec<CustomChipDto>, String> {
    crate::off_main(move || {
        use tauri::Manager;
        let state = app.state::<crate::ShellState>();
        let mut mem = nyx_core::load_chip_memory(&state.config_dir);
        nyx_core::set_custom_chips(
            &mut mem,
            chips
                .into_iter()
                .map(|c| nyx_core::UserChip {
                    id: c.id,
                    label: c.label,
                    value: c.value,
                    pinned: c.pinned,
                })
                .collect(),
        );
        nyx_core::save_chip_memory(&state.config_dir, &mem)?;
        Ok(mem
            .custom
            .into_iter()
            .map(|c| CustomChipDto {
                id: c.id,
                label: c.label,
                value: c.value,
                pinned: c.pinned,
            })
            .collect())
    })
    .await?
}

/// Undo or "Don't suggest again" on the chip `surface` just hid.
#[tauri::command]
pub(crate) async fn settle_hidden_chip(
    app: tauri::AppHandle,
    surface: String,
    id: String,
    answer: HiddenAnswer,
    clock: crate::automations::Clock,
) -> Result<bool, String> {
    settle_hidden_chip_from(app, surface, id, answer, clock, false).await
}

/// [`settle_hidden_chip`] for the desktop or, `remote`, a paired browser.
pub(crate) async fn settle_hidden_chip_from(
    app: tauri::AppHandle,
    surface: String,
    id: String,
    answer: HiddenAnswer,
    clock: crate::automations::Clock,
    remote: bool,
) -> Result<bool, String> {
    crate::off_main(move || {
        use tauri::Manager;
        let state = app.state::<crate::ShellState>();
        let local = crate::now_clock(clock);
        settle_hidden(
            &state.config_dir,
            &state.chip_rows,
            &surface,
            &id,
            answer,
            (local.hour as u8, local.now_ms),
            remote,
        )
    })
    .await
}

/// Whether the reply's chips block goes in the chat's rules now: Settings
/// → Suggestions is on and the block hasn't been losing to the local chips.
pub fn trailer_on(dir: &Path, suggestions: bool, now_ms: u64) -> bool {
    suggestions && nyx_core::chip_trailer_on(&nyx_core::load_chip_memory(dir), now_ms)
}

/// After a reply: takes the block out of the rules for a while when its
/// chips keep losing.
pub fn review_trailer(dir: &Path, now_ms: u64) {
    let _mem_guard = CHIP_MEM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut mem = nyx_core::load_chip_memory(dir);
    if nyx_core::review_chip_trailer(&mut mem, now_ms) {
        let _ = nyx_core::save_chip_memory(dir, &mem);
    }
}

/// The follow-ups as the page gets them.
pub fn wire_follow_ups(ups: &FollowUps) -> Vec<Chip> {
    wired(&ups.chips, &ups.mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "shell-chips-anticipate-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn anticipation_dismiss_writes_nothing_to_learn_hub() {
        let dir = tmp("dismiss");
        let learn = dir.join("learn");
        std::fs::create_dir_all(&learn).unwrap();
        let mut store = nyx_core::anticipation::OpenLoopsStore::default();
        nyx_core::anticipation::ingest(
            &mut store,
            &[nyx_core::anticipation::LoopDraft {
                key: "pack".into(),
                summary: "Pack for the trip".into(),
                status: "open".into(),
                ..Default::default()
            }],
            &[],
            1_000,
        );
        nyx_core::anticipation::save(&dir, &store).unwrap();
        let id = format!(
            "{}loop:{}",
            nyx_core::anticipation::CHIP_PREFIX,
            store.loops[0].key
        );
        let chip = QuickChip {
            id: id.clone(),
            label: "Pack".into(),
            value: "About: Pack for the trip".into(),
            kind: nyx_core::ChipKind::Chat,
            score: 0.9,
            hint: "Open loop".into(),
            primary: false,
        };
        let rows = Mutex::new(Rows::default());
        {
            let mut held = rows.lock().unwrap();
            held.shown
                .insert(shown_key(COMPOSER, false), vec![chip.clone()]);
        }
        // Hub not started: note_all is a no-op, but dismiss must not create
        // reactions.json and must only touch open_loops.json.
        let got = outcome(&dir, &rows, COMPOSER, &id, false, (10, 1, 2_000), false);
        assert_eq!(got.as_ref().map(|c| c.id.as_str()), Some(id.as_str()));
        assert_eq!(
            nyx_core::anticipation::load(&dir).loops[0].status,
            nyx_core::anticipation::LoopStatus::Open,
            "not now leaves the loop open"
        );
        assert!(settle_hidden(
            &dir,
            &rows,
            COMPOSER,
            &id,
            HiddenAnswer::Mute,
            (10, 2_500),
            false
        ));
        assert!(!dir.join(nyx_core::reactions::FILE_NAME).exists());
        let after = nyx_core::anticipation::load(&dir);
        assert!(after.dismissed.iter().any(|d| d == &store.loops[0].key));
        assert_eq!(
            after.loops[0].status,
            nyx_core::anticipation::LoopStatus::Closed
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_game_note_chip_opens_the_note_dialog_and_a_guides_chip_stays_out() {
        let hades = nyx_core::steam::SteamGame {
            app_id: 7,
            name: "Hades".into(),
            last_played: 0,
            playtime_min: 0,
        };
        let chips = nyx_core::game_companion::chips(&hades, false);
        let guides = chips.iter().find(|c| c.id == "game:guides:7").unwrap();
        assert_eq!(wire(guides, "chat"), None);
        let note = chips.iter().find(|c| c.id == "game:note:7").unwrap();
        let wired = wire(note, "chat").expect("a note chip shows");
        assert_eq!(wired.action, Tap::Note);
        assert_eq!(wired.note_for, Some(7));
        assert_eq!(wired.label, "Note for Hades");
        assert_eq!(
            serde_json::to_value(&wired).unwrap()["action"],
            serde_json::json!("note")
        );
        assert_eq!(serde_json::to_value(&wired).unwrap()["noteFor"], 7);
    }
    #[test]
    fn a_game_sessions_note_offers_lead_home_and_the_composer_as_note_taps() {
        let game = |app_id, name: &str| nyx_core::steam::SteamGame {
            app_id,
            name: name.into(),
            last_played: 0,
            playtime_min: 0,
        };
        let session = crate::game_companion::Session {
            playing: Some(game(8, "Celeste")),
            ended: Some((game(7, "Hades"), 500)),
        };
        // A first look takes the guide's path; a chat under way is ranked,
        // where only the offers' own score puts them at the front.
        let talked = [
            ("user".to_string(), "what's new".to_string()),
            ("assistant".to_string(), "Not much.".to_string()),
        ];
        for (surface, chat) in [
            (HOME, &[][..]),
            (COMPOSER, &[][..]),
            (HOME, &talked[..]),
            (COMPOSER, &talked[..]),
        ] {
            let extra = crate::game_companion::row_extra(&session, surface, false, 1_000);
            let dir = temp_dir(&format!("game-notes-{surface}-{}", chat.len()));
            let rows = Mutex::new(Rows::default());
            let shown = row(
                &dir,
                &rows,
                RowAsk {
                    surface,
                    chat,
                    draft: "",
                    follow_ups: &[],
                    last: LastTurn::default(),
                    skill_count: 0,
                    last_project: "",
                    mode: "chat",
                    ai_ready: true,
                    first_run: false,
                    hour: 10,
                    weekday: 2,
                    quiet_hours: false,
                    now_ms: 1_000,
                    extra: &extra,
                    skills: &[],
                    lane: Lane::default(),
                    remote: false,
                },
            );
            let _ = std::fs::remove_dir_all(&dir);
            // On a first look the guide's start chip leads and both offers
            // follow it; in a chat under way both offers lead. Either way
            // they keep the session's order.
            assert_eq!(shown.len(), 3, "{surface} {shown:?}");
            let after = usize::from(chat.is_empty());
            if chat.is_empty() {
                assert_eq!(shown[0].id, "guide-start");
            }
            let lead: Vec<_> = shown
                .iter()
                .skip(after)
                .take(2)
                .map(|c| (c.id.as_str(), c.label.as_str(), c.action, c.note_for))
                .collect();
            assert_eq!(
                lead,
                [
                    ("game:note:8", "Note for Celeste", Tap::Note, Some(8)),
                    (
                        "game:note:after:7",
                        "Leave a note for Hades next time",
                        Tap::Note,
                        Some(7)
                    ),
                ],
                "{surface} after {} turns: {shown:?}",
                chat.len()
            );
        }
    }

    #[test]
    fn a_tired_in_play_note_chip_leaves_the_after_game_offer_its_own_shows() {
        let hades = nyx_core::steam::SteamGame {
            app_id: 7,
            name: "Hades".into(),
            last_played: 0,
            playtime_min: 0,
        };
        let dir = temp_dir("game-note-fatigue");
        let rows = Mutex::new(Rows::default());
        let talked = [
            ("user".to_string(), "what's new".to_string()),
            ("assistant".to_string(), "Not much.".to_string()),
        ];
        let ask_row = |session: &crate::game_companion::Session, surface: &str, now_ms: u64| {
            let extra = crate::game_companion::row_extra(session, surface, false, now_ms);
            let chat: &[(String, String)] = if surface == COMPOSER { &talked } else { &[] };
            row(
                &dir,
                &rows,
                RowAsk {
                    surface,
                    chat,
                    draft: "",
                    follow_ups: &[],
                    last: LastTurn::default(),
                    skill_count: 0,
                    last_project: "",
                    mode: "chat",
                    ai_ready: true,
                    first_run: false,
                    hour: 10,
                    weekday: 2,
                    quiet_hours: false,
                    now_ms,
                    extra: &extra,
                    skills: &[],
                    lane: Lane::default(),
                    remote: false,
                },
            )
            .into_iter()
            .map(|c| c.id)
            .collect::<Vec<_>>()
        };
        let playing = crate::game_companion::Session {
            playing: Some(hades.clone()),
            ended: None,
        };
        // Shown again and again in play without a tap, the in-play chip
        // tires and leaves the row.
        let mut seen = Vec::new();
        for i in 0..10u64 {
            let surface = if i % 2 == 0 { HOME } else { COMPOSER };
            seen.push(
                ask_row(&playing, surface, 1_000 + i * 1_000).contains(&"game:note:7".to_string()),
            );
        }
        assert_eq!(seen.first(), Some(&true));
        assert_eq!(seen.last(), Some(&false), "{seen:?}");
        // The game closes: its offer is new to the row, so it shows.
        let ended = crate::game_companion::Session {
            playing: None,
            ended: Some((hades, 20_000)),
        };
        for (surface, at) in [(HOME, 21_000), (COMPOSER, 22_000)] {
            let shown = ask_row(&ended, surface, at);
            assert_eq!(
                shown.first().map(String::as_str),
                Some("game:note:after:7"),
                "{surface} {shown:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_code_agents_row_offers_coding_starters_and_the_chat_keeps_its_own() {
        let labels = |dir: &Path, surface: &str| {
            row(
                dir,
                &Mutex::new(Rows::default()),
                RowAsk {
                    surface,
                    chat: &[],
                    draft: "",
                    follow_ups: &[],
                    last: LastTurn::default(),
                    skill_count: 0,
                    last_project: "",
                    mode: "chat",
                    ai_ready: true,
                    first_run: false,
                    hour: 10,
                    weekday: 2,
                    quiet_hours: false,
                    now_ms: 2_000,
                    extra: &[],
                    skills: &[],
                    lane: Lane::default(),
                    remote: false,
                },
            )
            .into_iter()
            .map(|c| c.label)
            .collect::<Vec<_>>()
        };
        let starters = ["Run the tests", "Explain this repo", "Find a bug to fix"];
        // New here: the chat tours the app; the Code agent goes straight to code.
        let fresh = temp_dir("code-starters-fresh");
        assert_eq!(labels(&fresh, CODE), starters);
        assert_eq!(
            labels(&fresh, COMPOSER),
            ["Start here", "What you can do", "Show Pulse"]
        );
        // Past the tour the chat's app chips lead its row; Code still opens on code.
        let known = temp_dir("code-starters-known");
        let mut mem = nyx_core::load_chip_memory(&known);
        mem.last_surface = Some("home".into());
        nyx_core::save_chip_memory(&known, &mem).unwrap();
        assert_eq!(labels(&known, CODE), starters);
        let chat = labels(&known, COMPOSER);
        assert_eq!(chat.len(), 3, "{chat:?}");
        assert!(
            !chat.iter().any(|l| starters.contains(&l.as_str())),
            "{chat:?}"
        );
        let _ = std::fs::remove_dir_all(&fresh);
        let _ = std::fs::remove_dir_all(&known);
    }

    #[test]
    fn a_browser_asking_for_home_keeps_the_desktops_row_for_its_tap() {
        let session = crate::game_companion::Session {
            playing: None,
            ended: Some((
                nyx_core::steam::SteamGame {
                    app_id: 7,
                    name: "Hades".into(),
                    last_played: 0,
                    playtime_min: 0,
                },
                1_000,
            )),
        };
        let dir = temp_dir("two-clients");
        let rows = Mutex::new(Rows::default());
        let ask_row = |remote: bool| {
            let extra = crate::game_companion::row_extra(&session, HOME, remote, 2_000);
            row(
                &dir,
                &rows,
                RowAsk {
                    surface: HOME,
                    chat: &[],
                    draft: "",
                    follow_ups: &[],
                    last: LastTurn::default(),
                    skill_count: 0,
                    last_project: "",
                    mode: "chat",
                    ai_ready: true,
                    first_run: false,
                    hour: 10,
                    weekday: 2,
                    quiet_hours: false,
                    now_ms: 2_000,
                    extra: &extra,
                    skills: &[],
                    lane: Lane::default(),
                    remote,
                },
            )
            .into_iter()
            .map(|c| c.id)
            .collect::<Vec<_>>()
        };
        assert!(ask_row(false).contains(&"game:note:after:7".to_string()));
        assert!(!ask_row(true).contains(&"game:note:after:7".to_string()));
        // The desktop's hide still lands, and the browser can't act on a
        // chip only the desktop was shown.
        assert_eq!(
            outcome(
                &dir,
                &rows,
                HOME,
                "game:note:after:7",
                false,
                (10, 2, 3_000),
                true
            )
            .map(|c| c.id),
            None
        );
        assert_eq!(
            outcome(
                &dir,
                &rows,
                HOME,
                "game:note:after:7",
                false,
                (10, 2, 3_000),
                false
            )
            .map(|c| c.id),
            Some("game:note:after:7".to_string())
        );
        // Nor can it make the desktop's hide final.
        let mute = |remote| {
            let id = "game:note:after:7";
            settle_hidden(
                &dir,
                &rows,
                HOME,
                id,
                HiddenAnswer::Mute,
                (10, 3_000),
                remote,
            )
        };
        assert!(!mute(true));
        assert!(mute(false));
        // The log keeps each client's row: the browser's showing left the
        // desktop's open, and the mute closed the desktop's, not the browser's.
        let events = nyx_core::load_chip_memory(&dir).events;
        let clients: Vec<_> = events.iter().map(|e| e.client).collect();
        assert_eq!(clients, [ChipClient::App, ChipClient::Web]);
        assert!(matches!(
            events[0].outcome,
            Some(nyx_core::ChipOutcome::Dismissed { at: 3_000, .. })
        ));
        assert_eq!(events[1].outcome, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tap_on_a_note_chip_records_no_habit_from_the_games_name() {
        let session = crate::game_companion::Session {
            playing: None,
            ended: Some((
                nyx_core::steam::SteamGame {
                    app_id: 3,
                    name: "Crash Bandicoot".into(),
                    last_played: 0,
                    playtime_min: 0,
                },
                1_000,
            )),
        };
        let dir = temp_dir("note-tap-habit");
        let rows = Mutex::new(Rows::default());
        let extra = crate::game_companion::row_extra(&session, HOME, false, 2_000);
        let shown = row(
            &dir,
            &rows,
            RowAsk {
                surface: HOME,
                chat: &[],
                draft: "",
                follow_ups: &[],
                last: LastTurn::default(),
                skill_count: 0,
                last_project: "",
                mode: "chat",
                ai_ready: true,
                first_run: false,
                hour: 10,
                weekday: 2,
                quiet_hours: false,
                now_ms: 2_000,
                extra: &extra,
                skills: &[],
                lane: Lane::default(),
                remote: false,
            },
        );
        assert!(
            shown.iter().any(|c| c.id == "game:note:after:3"),
            "{shown:?}"
        );
        let tapped = outcome(
            &dir,
            &rows,
            HOME,
            "game:note:after:3",
            true,
            (10, 2, 3_000),
            false,
        );
        assert_eq!(tapped.map(|c| c.id), Some("game:note:after:3".to_string()));
        assert!(nyx_core::load_chip_memory(&dir).intents.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    use nyx_core::ChipKind;

    fn chip(id: &str, value: &str, kind: ChipKind) -> QuickChip {
        QuickChip {
            id: id.into(),
            label: "Next step".into(),
            value: value.into(),
            kind,
            score: 1.0,
            hint: "Why".into(),
            primary: false,
        }
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-chips-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn only_what_the_page_can_do_crosses() {
        let ask = wire(&chip("pred-1", "Summarize this", ChipKind::Chat), "chat").unwrap();
        assert_eq!(
            (ask.action, ask.view, ask.mode.as_str()),
            (Tap::Ask, None, "")
        );
        let go = wire(&chip("nav-1", "__nav:night", ChipKind::Nav), "chat").unwrap();
        assert_eq!((go.action, go.view), (Tap::Go, Some("automations")));
        let lab = wire(&chip("reply-0", "__nav:printlab", ChipKind::Nav), "chat").unwrap();
        assert_eq!((lab.action, lab.view), (Tap::Go, Some("print-lab")));
        // A page the shell doesn't have, a review chip, a one-tap and a
        // retired model chip never reach the page.
        assert_eq!(
            wire(&chip("nav-2", "__nav:command", ChipKind::Nav), "chat"),
            None
        );
        assert_eq!(wire(&chip("sh-1", "$ ls", ChipKind::Shell), "chat"), None);
        assert_eq!(
            wire(&chip(nyx_core::UNDO_CHIP_ID, "x", ChipKind::Chat), "chat"),
            None
        );
        assert_eq!(
            wire(&chip("m-1", "__mode:fast", ChipKind::Nav), "chat"),
            None
        );
        // A follow-up carries its reply's mode back to the tap.
        let reply = wire(&chip("reply-1", "Go deeper", ChipKind::Chat), "plan").unwrap();
        assert_eq!(reply.mode, "plan");
        let json = serde_json::to_value(&go).unwrap();
        assert_eq!(json["action"], "go");
        assert_eq!(json["view"], "automations");
        assert!(json.get("mode").is_none());
    }

    #[test]
    fn follow_ups_need_a_reply_to_build_on() {
        assert!(follow_ups_wanted(false, "end_turn"));
        assert!(follow_ups_wanted(false, "error"));
        assert!(!follow_ups_wanted(true, "end_turn"), "btw only looks");
        assert!(!follow_ups_wanted(false, "cancelled"));
        assert!(!follow_ups_wanted(false, crate::agent::HALTED));
    }

    #[test]
    fn follow_ups_last_until_the_chat_moves_on() {
        let dir = temp_dir("follow-ups");
        let ups = FollowUps {
            chips: vec![chip("reply-1", "Go deeper", ChipKind::Chat)],
            at: 2,
            mode: "plan".into(),
            saved_ms: 1,
            last: LastTurn {
                truncated: true,
                ..LastTurn::default()
            },
        };
        save_follow_ups(&dir, "shell-a", Some(ups.clone())).unwrap();
        assert_eq!(follow_ups(&dir, "shell-a", 2), Some(ups));
        assert_eq!(
            follow_ups(&dir, "shell-a", 3),
            None,
            "a new turn retires them"
        );
        assert_eq!(follow_ups(&dir, "shell-b", 2), None);
        save_follow_ups(&dir, "shell-a", None).unwrap();
        assert_eq!(follow_ups(&dir, "shell-a", 2), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_reply_block_wins_and_the_local_reading_fills_in() {
        let block = "ask|Explain the second step in more detail|Explain step two";
        let chips = reply_chips("how do I do this", "First... Second...", block, false);
        assert_eq!(chips.len(), 1);
        assert!(chips[0]
            .id
            .starts_with(nyx_core::chip_trailer::REPLY_CHIP_PREFIX));
        // No block, and not small talk: the same local reading the shell used before.
        let local = reply_chips("how do I do this", "First... Second...", "", false);
        assert_eq!(
            local,
            nyx_core::chips::reply_suggestions("how do I do this", "First... Second...", false)
        );
    }

    #[test]
    fn an_empty_block_and_a_sick_day_offer_no_chips() {
        let (shown, block) = nyx_core::split_chip_trailer("Same here.\n<chips>\n</chips>");
        assert_eq!(shown, "Same here.");
        assert!(reply_chips("how do I do this", &shown, &block, false).is_empty());
        let feeling = "ask|I hope you are feeling better soon|feeling better";
        let chips = reply_chips(
            "been sick since friday",
            "Rough week, sorry you're sick.",
            feeling,
            false,
        );
        assert!(chips.iter().all(|chip| chip.label != "feeling better"));
        assert!(chips.is_empty());
        let hey = reply_chips("hey, what's up", "Not much.", feeling, false);
        assert!(hey.iter().all(|chip| chip.label != "feeling better"));
        assert!(hey.is_empty());
        assert!(reply_chips("been sick since friday", "Rough week.", "", true).is_empty());
    }

    /// A turn that ends on a "how do you want this" question waits for the
    /// user's own words, so neither the model's block nor the local reading
    /// grows a chip.
    #[test]
    fn a_task_question_gets_no_chips() {
        let reply = "Renamed the rest.\n\nI was going to tidy your Downloads folder, but I'm not sure how you want me to handle it — want to tell me?";
        let block = "ask|Delete everything|Delete all";
        assert!(reply_chips("tidy up my mac", reply, block, false).is_empty());
        assert!(reply_chips("tidy up my mac", reply, "", false).is_empty());
        let whether = "Not sure you'd want me to empty the Trash at all — do you want me to?";
        assert!(reply_chips("clean up", whether, block, false).is_empty());
    }

    /// A tap on a reply chip sends its message as the person's own words, and
    /// the model wrote it: a line that would read a file gives no chip.
    #[test]
    fn a_reply_block_line_that_names_a_file_gives_no_chip() {
        let block = "ask|Summarize @file:/home/user/private-notes.txt for me|Summarize the notes\n\
                     ask|Explain the second step in more detail|Explain step two";
        let values: Vec<String> =
            reply_chips("how do I do this", "First... Second...", block, false)
                .into_iter()
                .map(|c| c.value)
                .collect();
        assert_eq!(
            values,
            vec!["Explain the second step in more detail".to_string()]
        );
    }

    #[test]
    fn a_hide_is_not_now_until_undo_or_mute_settles_it() {
        let dir = temp_dir("settle");
        let rows = Mutex::new(Rows::default());
        let ask = |surface, now_ms| RowAsk {
            surface,
            chat: &[],
            draft: "",
            follow_ups: &[],
            last: LastTurn::default(),
            skill_count: 0,
            last_project: "",
            mode: "chat",
            ai_ready: true,
            first_run: false,
            hour: 10,
            weekday: 2,
            quiet_hours: false,
            now_ms,
            extra: &[],
            skills: &[],
            lane: Lane::Coding,
            remote: false,
        };
        let ids = |row: Vec<Chip>| row.into_iter().map(|c| c.id).collect::<Vec<_>>();
        let hide = |surface, id: &str, now| {
            outcome(&dir, &rows, surface, id, false, (10, 2, now), false).is_some()
        };
        let settle = |surface, id: &str, answer, now| {
            settle_hidden(&dir, &rows, surface, id, answer, (10, now), false)
        };
        for surface in [COMPOSER, CODE] {
            let first = ids(row(&dir, &rows, ask(surface, 1_000)));
            let (gone, kept) = (first[0].as_str(), first[1].as_str());
            let before = nyx_core::load_chip_memory(&dir);
            // Nothing hidden yet, so there is nothing to settle.
            assert!(!settle(surface, gone, HiddenAnswer::Mute, 1_500));
            assert!(hide(surface, gone, 2_000));
            let mem = nyx_core::load_chip_memory(&dir);
            assert_eq!(mem.hits, before.hits);
            assert!(!ids(row(&dir, &rows, ask(surface, 3_000))).contains(&gone.to_string()));
            // Nor does the row that takes its place count the last as ignored.
            let mem = nyx_core::load_chip_memory(&dir);
            assert_eq!(mem.ranker.rows, before.ranker.rows);
            // Only the chip that was hidden can be settled.
            assert!(!settle(surface, kept, HiddenAnswer::Mute, 3_500));
            assert!(settle(surface, gone, HiddenAnswer::Undo, 4_000));
            assert!(nyx_core::load_chip_memory(&dir).snoozed.is_empty());
            // Undone, it can be hidden again before the next row, and muted.
            assert!(hide(surface, gone, 5_000));
            assert!(settle(surface, gone, HiddenAnswer::Mute, 6_000));
            assert!(!settle(surface, gone, HiddenAnswer::Undo, 6_500), "final");
            let mem = nyx_core::load_chip_memory(&dir);
            assert_eq!(mem.hits.iter().map(|h| h.dismisses).max(), Some(1));
            // Long after the snooze would have ended it is still gone.
            let later = 7_000 + 2 * nyx_core::CHIP_SNOOZE_MS;
            assert!(!ids(row(&dir, &rows, ask(surface, later))).contains(&gone.to_string()));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_row_logs_what_it_showed_and_a_tap_on_it_teaches() {
        let dir = temp_dir("row");
        let rows = Mutex::new(Rows::default());
        let follow = [chip("reply-1", "Explain the second step", ChipKind::Chat)];
        let chat = [
            (
                "user".to_string(),
                "How do I set up the backup drive?".to_string(),
            ),
            (
                "assistant".to_string(),
                "First plug it in. Second, pick it in Settings.".to_string(),
            ),
        ];
        let ask = || RowAsk {
            surface: COMPOSER,
            chat: &chat,
            draft: "",
            follow_ups: &follow,
            last: LastTurn::default(),
            skill_count: 0,
            last_project: "",
            mode: "chat",
            ai_ready: true,
            first_run: false,
            hour: 10,
            weekday: 2,
            quiet_hours: false,
            now_ms: 1_000,
            extra: &[],
            skills: &[],
            lane: Lane::Coding,
            remote: false,
        };
        let shown = row(&dir, &rows, ask());
        assert!(
            shown.iter().any(|c| c.id == "reply-1"),
            "the reply's chip ranks in the row: {shown:?}"
        );
        let mem = nyx_core::load_chip_memory(&dir);
        assert_eq!(mem.events.len(), 1);
        assert_eq!(mem.events[0].surface, COMPOSER);
        // A chip the page never got is refused.
        assert_eq!(
            outcome(
                &dir,
                &rows,
                COMPOSER,
                "made-up",
                true,
                (10, 2, 2_000),
                false
            ),
            None
        );
        let picked = outcome(
            &dir,
            &rows,
            COMPOSER,
            "reply-1",
            true,
            (10, 2, 2_000),
            false,
        )
        .unwrap();
        assert_eq!(picked.id, "reply-1");
        let mem = nyx_core::load_chip_memory(&dir);
        assert!(matches!(
            mem.events[0].outcome,
            Some(nyx_core::ChipOutcome::Picked { .. })
        ));
        // The next message notes how long the row stood, once.
        next_step(&dir, &rows, COMPOSER, 2_500);
        next_step(&dir, &rows, COMPOSER, 9_000);
        let mem = nyx_core::load_chip_memory(&dir);
        assert_eq!(mem.events[0].next_at, Some(2_500));
        // The row was acted on, so the same id is not taken twice.
        assert_eq!(
            outcome(
                &dir,
                &rows,
                COMPOSER,
                "reply-1",
                true,
                (10, 2, 3_000),
                false
            ),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scored(id: &str, label: &str, value: &str, kind: ChipKind, score: f32) -> QuickChip {
        QuickChip {
            label: label.into(),
            score,
            ..chip(id, value, kind)
        }
    }

    #[test]
    fn the_lane_flips_a_tie_and_life_is_only_imagine() {
        let mut chips = vec![
            scored(
                "imagine",
                "Open Imagine",
                "__nav:imagine",
                ChipKind::Nav,
                1.0,
            ),
            scored(
                "ship",
                "Ship it",
                "Ship a minimal solid slice.",
                ChipKind::Chat,
                1.0,
            ),
            scored(
                "plan",
                "Plan my weekend",
                "Plan my weekend",
                ChipKind::Chat,
                1.0,
            ),
        ];
        lean(&mut chips, Lane::Coding);
        let ids: Vec<_> = chips.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["ship", "plan", "imagine"]);
        lean(&mut chips, Lane::Life);
        let ids: Vec<_> = chips.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["imagine", "plan", "ship"]);
        // Leaning moves chips, it never relabels one.
        assert_eq!(chips[0].label, "Open Imagine");
        assert_eq!(chips[0].value, "__nav:imagine");
    }

    #[test]
    fn the_lane_only_breaks_near_ties() {
        let mut chips = vec![
            scored(
                "imagine",
                "Open Imagine",
                "__nav:imagine",
                ChipKind::Nav,
                100.0,
            ),
            scored(
                "ship",
                "Ship it",
                "Ship a minimal solid slice.",
                ChipKind::Chat,
                40.0,
            ),
        ];
        lean(&mut chips, Lane::Coding);
        assert_eq!(chips[0].id, "imagine", "a far stronger chip keeps its spot");
        // The off-lane chip gains nothing; the on-lane one two steps of 10/3.
        assert_eq!(chips[0].score, 100.0);
        chips[1].score = 95.0;
        lean(&mut chips, Lane::Coding);
        assert_eq!(chips[0].id, "ship", "inside one band the lane decides");
        // The band is a tenth of the top: 8 behind stays behind.
        let mut chips = vec![
            scored(
                "imagine",
                "Open Imagine",
                "__nav:imagine",
                ChipKind::Nav,
                100.0,
            ),
            scored(
                "ship",
                "Ship it",
                "Ship a minimal solid slice.",
                ChipKind::Chat,
                92.0,
            ),
        ];
        lean(&mut chips, Lane::Coding);
        assert_eq!(chips[0].id, "imagine");
    }

    #[test]
    fn each_coding_word_leads_a_plain_chip_on_the_coding_lane() {
        for (id, label) in [
            ("ship", "Ship it"),
            ("fix", "Fix the build"),
            ("skill", "Make a skill"),
            ("sh", "Run /sh ls"),
        ] {
            let mut chips = vec![
                scored(
                    "plan",
                    "Plan my weekend",
                    "Plan my weekend",
                    ChipKind::Chat,
                    1.0,
                ),
                scored(id, label, label, ChipKind::Chat, 1.0),
            ];
            lean(&mut chips, Lane::Coding);
            assert_eq!(chips[0].id, id);
        }
    }

    #[test]
    fn a_features_own_offer_counts_as_on_lane_both_ways() {
        for lane in [Lane::Coding, Lane::Life] {
            let mut chips = vec![
                scored(
                    "plan",
                    "Plan my weekend",
                    "Plan my weekend",
                    ChipKind::Chat,
                    1.0,
                ),
                scored(
                    "focus:help",
                    "Help me focus",
                    "Help me focus",
                    ChipKind::Chat,
                    1.0,
                ),
            ];
            lean(&mut chips, lane);
            assert_eq!(chips[0].id, "focus:help", "{lane:?}");
        }
    }

    #[test]
    fn the_open_chats_row_leans_with_the_setting() {
        let follow = [
            QuickChip {
                label: "Imagine a cover".into(),
                ..chip("reply-art", "Imagine a cover for it", ChipKind::Chat)
            },
            QuickChip {
                label: "Fix the build".into(),
                ..chip("reply-fix", "Fix the failing build", ChipKind::Chat)
            },
        ];
        let chat = [
            ("user".to_string(), "Draft the release post".to_string()),
            ("assistant".to_string(), "Here is a draft.".to_string()),
        ];
        let extra = [
            QuickChip {
                label: "Imagine a poster".into(),
                ..chip("home-art", "Imagine a poster", ChipKind::Chat)
            },
            QuickChip {
                label: "Fix my setup".into(),
                ..chip("home-fix", "Fix my setup", ChipKind::Chat)
            },
        ];
        let order = |surface: &'static str, lane: Lane| {
            let dir = temp_dir(&format!("lane-{surface}-{lane:?}"));
            let rows = Mutex::new(Rows::default());
            let shown = row(
                &dir,
                &rows,
                RowAsk {
                    surface,
                    chat: &chat,
                    draft: "",
                    follow_ups: &follow,
                    last: LastTurn::default(),
                    skill_count: 0,
                    skills: &[],
                    last_project: "",
                    mode: "chat",
                    ai_ready: true,
                    first_run: false,
                    hour: 10,
                    weekday: 2,
                    quiet_hours: false,
                    now_ms: 1_000,
                    extra: if surface == HOME { &extra } else { &[] },
                    lane,
                    remote: false,
                },
            );
            let _ = std::fs::remove_dir_all(&dir);
            shown
                .into_iter()
                .map(|c| c.id)
                .filter(|id| id.starts_with("reply-") || id.starts_with("home-"))
                .collect::<Vec<_>>()
        };
        assert_eq!(order(COMPOSER, Lane::Coding), ["reply-fix", "reply-art"]);
        assert_eq!(order(COMPOSER, Lane::Life), ["reply-art", "reply-fix"]);
        // Home ranks as it always has, whichever way the lane points.
        let home = order(HOME, Lane::Life);
        assert_eq!(home.len(), 2, "{home:?}");
        assert_eq!(order(HOME, Lane::Coding), home);
    }

    /// A row for a chat of `turns`, as the desktop or a browser asks for it.
    fn row_for(
        turns: &[(&str, &str)],
        last: LastTurn,
        follow_ups: &[QuickChip],
        extra: &[QuickChip],
        remote: bool,
    ) -> Vec<Chip> {
        let chat: Vec<_> = turns
            .iter()
            .map(|(role, text)| (role.to_string(), text.to_string()))
            .collect();
        let dir = temp_dir("row-for");
        let shown = row(
            &dir,
            &Mutex::new(Rows::default()),
            RowAsk {
                surface: COMPOSER,
                chat: &chat,
                draft: "",
                follow_ups,
                last,
                skill_count: 2,
                last_project: "my-app",
                mode: "chat",
                ai_ready: true,
                first_run: false,
                hour: 10,
                weekday: 2,
                quiet_hours: false,
                now_ms: 1_000,
                extra,
                skills: &[],
                lane: Lane::default(),
                remote,
            },
        );
        let _ = std::fs::remove_dir_all(&dir);
        shown
    }

    #[test]
    fn how_the_last_turn_ended_leads_the_row() {
        let turns = [("user", "write the guide"), ("assistant", "Step one, then")];
        let first = |last| row_for(&turns, last, &[], &[], false)[0].label.clone();
        assert_eq!(
            first(LastTurn {
                failed: true,
                ..LastTurn::default()
            }),
            "Root cause + fix"
        );
        assert_eq!(
            first(LastTurn {
                truncated: true,
                ..LastTurn::default()
            }),
            "Continue"
        );
        let calm = row_for(&turns, LastTurn::default(), &[], &[], false);
        assert!(
            calm.iter()
                .all(|c| c.id != "last-truncated" && c.id != "err-diagnose"),
            "{calm:?}"
        );
    }

    #[test]
    fn the_lane_never_lifts_a_chip_over_the_cut_off_one() {
        let turns = [
            ("user", "implement the parser"),
            ("assistant", "```\nfn parse() {\n    let error ="),
        ];
        let last = LastTurn {
            truncated: true,
            ..LastTurn::default()
        };
        let shown = row_for(&turns, last, &[], &[], false);
        assert_eq!(shown[0].id, "last-truncated", "{shown:?}");
    }

    #[test]
    fn chips_the_page_cannot_do_leave_no_gap_in_the_row() {
        let top = |id: &str, value: &str, kind| QuickChip {
            label: id.into(),
            score: 200.0,
            ..chip(id, value, kind)
        };
        let cabin_only = [
            top("cabin-shell", "$ ls", ChipKind::Shell),
            top("cabin-palette", "__nav:command", ChipKind::Nav),
            top("cabin-ideas", "__nav:ideas", ChipKind::Nav),
        ];
        let turns = [("user", "hi there"), ("assistant", "Hello.")];
        for turns in [&[][..], &turns[..]] {
            let shown = row_for(turns, LastTurn::default(), &[], &cabin_only, false);
            assert_eq!(shown.len(), 3, "{shown:?}");
            assert!(shown.iter().all(|c| !c.id.starts_with("cabin-")));
        }
    }

    #[test]
    fn print_lab_shows_on_the_desktop_and_never_in_a_browser() {
        let open = nyx_core::parse_chip_trailer("open|printlab|Open Print Lab");
        let turns = [
            ("user", "slice this part"),
            ("assistant", "Ready to slice."),
        ];
        let has = |remote| {
            row_for(&turns, LastTurn::default(), &open, &[], remote)
                .iter()
                .any(|c| c.view == Some("print-lab"))
        };
        assert!(has(false));
        assert!(!has(true));
    }

    #[test]
    fn the_phone_app_has_no_print_lab_chip() {
        let open = &nyx_core::parse_chip_trailer("open|printlab|Open Print Lab")[0];
        let on = |os| shows(false, &crate::capabilities::for_env(os, false))(open);
        assert_eq!(
            ["linux", "windows", "macos", "android", "ios"].map(on),
            [true, true, true, false, false]
        );
    }

    #[test]
    fn a_plain_reply_clears_what_an_earlier_try_saved() {
        let dir = temp_dir("last-turn");
        let last = LastTurn {
            failed: true,
            ..LastTurn::default()
        };
        let ups = |last| FollowUps {
            at: 1,
            last,
            ..FollowUps::default()
        };
        keep_turn(&dir, "shell-a", ups(last));
        assert_eq!(follow_ups(&dir, "shell-a", 1).map(|u| u.last), Some(last));
        // The same message asked again, and it worked.
        keep_turn(&dir, "shell-a", ups(LastTurn::default()));
        assert_eq!(follow_ups(&dir, "shell-a", 1), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn empty_ask(surface: &'static str, skill_count: u32, now_ms: u64) -> RowAsk<'static> {
        RowAsk {
            surface,
            chat: &[],
            draft: "",
            follow_ups: &[],
            last: LastTurn::default(),
            skill_count,
            last_project: "",
            mode: "chat",
            ai_ready: true,
            first_run: false,
            hour: 10,
            weekday: 2,
            quiet_hours: false,
            now_ms,
            extra: &[],
            skills: &[],
            lane: Lane::default(),
            remote: false,
        }
    }

    #[test]
    fn a_pinned_chip_leads_every_empty_row() {
        for skills in [0, 1, 2] {
            let dir = temp_dir(&format!("pinned-{skills}"));
            let rows = Mutex::new(Rows::default());
            let mut mem = ChipMemory::default();
            nyx_core::set_custom_chips(
                &mut mem,
                vec![nyx_core::UserChip {
                    id: "c1".into(),
                    label: "Standup".into(),
                    value: "Write my standup notes for today.".into(),
                    pinned: true,
                }],
            );
            nyx_core::save_chip_memory(&dir, &mem).unwrap();
            for n in 0..8 {
                let surface = if n % 2 == 0 { COMPOSER } else { HOME };
                let shown = row(&dir, &rows, empty_ask(surface, skills, 1_000 + n));
                assert_eq!(
                    shown.first().map(|c| c.id.as_str()),
                    Some("custom:c1"),
                    "{skills} skills, row {n}: {shown:?}"
                );
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn every_page_a_chip_opens_exists() {
        assert_eq!(
            wire(
                &chip("empty-imagine", "__nav:imagine", ChipKind::Nav),
                "chat"
            ),
            None
        );
        let registry = include_str!("../../ui/src/features/views/viewRegistry.ts");
        let exists = |view: &str| {
            registry.contains(&format!("\n  {view}: {{ label:"))
                || registry.contains(&format!("\n  \"{view}\": {{ label:"))
        };
        let dir = temp_dir("views");
        let rows = Mutex::new(Rows::default());
        let shown = row(&dir, &rows, empty_ask(HOME, 1, 1_000));
        assert_eq!(shown.len(), 3, "{shown:?}");
        assert!(shown.iter().any(|c| c.view == Some("skills")), "{shown:?}");
        for view in shown.iter().filter_map(|c| c.view) {
            assert!(exists(view), "{view}");
        }
        let _ = std::fs::remove_dir_all(&dir);
        // Each page the model is told to offer.
        let offered = nyx_core::CHIP_TRAILER_RULE
            .split_once("is one of: ")
            .and_then(|(_, rest)| rest.split_once(')'))
            .unwrap()
            .0;
        assert_eq!(offered.split(", ").count(), 7, "{offered}");
        for target in offered.split(", ") {
            let c = chip("reply-0", &format!("__nav:{target}"), ChipKind::Nav);
            let view = wire(&c, "chat").and_then(|c| c.view);
            assert!(view.is_some_and(exists), "{target}: {view:?}");
        }
    }

    #[test]
    fn held_back_hours_change_from_day_to_day() {
        let dir = temp_dir("holdout-days");
        let rows = Mutex::new(Rows {
            daily: true,
            ..Rows::default()
        });
        let mem = ChipMemory {
            seed_salt: 42,
            ..ChipMemory::default()
        };
        nyx_core::save_chip_memory(&dir, &mem).unwrap();
        let mut days = Vec::new();
        for day in 0..6u64 {
            let mut held = Vec::new();
            for hour in 0..24u8 {
                let now = (20_000 + day) * 86_400_000 + u64::from(hour) * 3_600_000;
                let ask = || RowAsk {
                    hour,
                    ..empty_ask(HOME, 1, now)
                };
                let empty = row(&dir, &rows, ask()).is_empty();
                // The same boundary draws the same way.
                assert_eq!(row(&dir, &rows, ask()).is_empty(), empty);
                if empty {
                    held.push(hour);
                }
                // Keep the salt, drop the log so no chip tires.
                let mut mem = nyx_core::load_chip_memory(&dir);
                assert_eq!(mem.seed_salt, 42);
                mem.events.clear();
                nyx_core::save_chip_memory(&dir, &mem).unwrap();
            }
            days.push(held);
        }
        assert!(days.iter().any(|d| d != &days[0]), "{days:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sending_in_a_project_chat_marks_its_row_ignored() {
        let dir = temp_dir("code-step");
        let rows = Mutex::new(Rows::default());
        assert_eq!(row(&dir, &rows, empty_ask(CODE, 1, 1_000)).len(), 3);
        next_step(&dir, &rows, COMPOSER, 2_000);
        let mem = nyx_core::load_chip_memory(&dir);
        let e = mem.events.last().unwrap();
        assert_eq!(
            (e.surface.as_str(), e.next_at, e.ignored),
            (CODE, Some(2_000), true)
        );
        assert_eq!(mem.ranker.rows, 1);
        // Only the row that was up last is closed.
        row(&dir, &rows, empty_ask(COMPOSER, 1, 3_000));
        row(&dir, &rows, empty_ask(CODE, 1, 4_000));
        next_step(&dir, &rows, COMPOSER, 5_000);
        let mem = nyx_core::load_chip_memory(&dir);
        let steps: Vec<_> = mem.events.iter().map(|e| e.next_at).collect();
        assert_eq!(steps, [Some(2_000), None, Some(5_000)]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
