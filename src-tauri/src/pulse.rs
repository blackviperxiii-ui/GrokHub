//! Pulse (cross-platform recode, Phase 3f): the cabin's Feed and Ideas from
//! the same `updates.json`, ranked by the same rules in `nyx_core::pulse`.
//! Not this, Love and Accept write the same MEMORY.md ledger line the cabin
//! writes, so the next ranking learns from them. Like (Love) and Not interested
//! also train card taste (`nyx_core::card_taste`) and the learning engine;
//! Pulse orders the feed from trait beliefs (`rank_live`) and the writer
//! still reads the taste summary (`pulse_feed`). Dismiss and Delete only
//! remove: they carry no weight.
//! Ideas take Let's do it (Accept), More like this and Not interested; the
//! last two move the interest topics the idea names and steer the next idea
//! run.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use nyx_core::card_chips::{card_chips, remind_later, ChipAct, DayShape};
use nyx_core::card_report::{card_context, card_headline, card_summary, report_more};
use nyx_core::card_taste::{self, Reaction};
use nyx_core::interests::InterestSignal;
use nyx_core::pc_health_advice as advice;
use nyx_core::pulse::{self as pc, LedgerReason};
use nyx_core::pulse_sources::{self as ps, SavedFind};
use nyx_core::pulse_writer::TasteKind;
use nyx_core::reactions::{self, Outcome};
use nyx_core::update_feed::UpdateStatus;
use nyx_core::{CardReaction, UpdateCard, UpdateKind};

use crate::pulse_feed;
use serde::{Deserialize, Serialize};

const FILE: &str = "updates.json";
/// The cabin's own cap for its JSON stores.
const STORE_CAP: u64 = 32 * 1024 * 1024;
/// The Memory page's cap for a notes file.
const NOTES_CAP: u64 = 1024 * 1024;

/// One writer at a time in this process; the temp file is this process's own.
static STORE: Mutex<()> = Mutex::new(());

fn store() -> MutexGuard<'static, ()> {
    STORE.lock().unwrap_or_else(|err| err.into_inner())
}

fn path(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE)
}

/// Saved Finds: their own file, shared with the cabin. The feed never reads it.
fn saved_path(config_dir: &Path) -> PathBuf {
    config_dir.join(ps::SAVED_FILE)
}

/// One card on the Saved page, as the page reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub title: String,
    pub url: String,
    pub source_name: String,
    pub summary: String,
    pub because: Option<String>,
    pub saved_ms: u64,
}

fn saved_view(list: Vec<SavedFind>) -> Vec<Saved> {
    list.into_iter()
        .map(|f| Saved {
            title: f.title,
            url: f.url,
            source_name: f.source_name,
            summary: f.summary,
            because: f.because,
            saved_ms: f.saved_ms,
        })
        .collect()
}

/// The Saved page: every saved find, newest first.
pub fn saved(config_dir: &Path) -> Result<Vec<Saved>, String> {
    let _store = store();
    Ok(saved_view(ps::load_saved(&saved_path(config_dir))?))
}

// Protected by STORE along with the saved file; never hold it across an await.
static SAVED_UNDO: Mutex<ps::SavedUndo> = Mutex::new(ps::SavedUndo::new());

/// Remove from saved, retaining a short-lived snapshot for Undo.
pub fn unsave(config_dir: &Path, url: &str) -> Result<Vec<Saved>, String> {
    let _store = store();
    let mut undo = SAVED_UNDO.lock().unwrap_or_else(|err| err.into_inner());
    Ok(saved_view(undo.remove(
        &saved_path(config_dir),
        url,
        std::time::Instant::now(),
    )?))
}

/// Undo a recent removal without requiring the original feed card.
pub fn restore_saved(config_dir: &Path, url: &str) -> Result<Vec<Saved>, String> {
    let _store = store();
    let mut undo = SAVED_UNDO.lock().unwrap_or_else(|err| err.into_inner());
    Ok(saved_view(undo.restore(
        &saved_path(config_dir),
        url,
        std::time::Instant::now(),
    )?))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Post {
    pub id: String,
    /// "Automation", or the source's own name.
    pub source: String,
    pub title: String,
    pub summary: String,
    /// Why a fetched post is here, in words ("You play Helldivers 2").
    /// Empty on other posts.
    pub because: String,
    /// A written post's topic emoji. Empty on older posts.
    pub icon: String,
    /// A written post's "why you're seeing this" line, to the reader.
    pub why: String,
    /// Cached image files for the gallery, read with `pulse_image`.
    pub images: Vec<String>,
    /// Unix ms, for the menu's full date.
    pub created_at: u64,
    pub ago: String,
    /// The first source link the research step returned.
    pub link: String,
    /// A catalog upgrade card's model id, for Open in Settings. Empty on
    /// other posts.
    pub model: String,
    pub loved: bool,
    /// One line on what the card's numbers mean, when it has one.
    pub verdict: Option<Verdict>,
    /// The full report and the facts behind it, as markdown, for the card's
    /// Show the full report. Empty when the card has nothing past its summary.
    pub more: String,
    /// A digest's updates, each with the card it opens.
    pub items: Vec<Item>,
    /// The quick chips under the card: its fixes, Discuss, Ignore for now,
    /// Remind me later.
    pub chips: Vec<Chip>,
    /// Offer Snooze in the row: the card is tied to a time, or it is unclear.
    pub snooze: bool,
    /// Offer Delete in the row: the card is stale, a repeat or a finished
    /// one-off, or it is unclear.
    pub delete: bool,
    /// Save in the row: a source post with a link (it goes to Saved).
    pub save: bool,
    /// Its link is already on the Saved page.
    pub saved: bool,
    /// A weekly self-review card's Apply button ("Apply change", "Revert"
    /// or "Save idea"). Empty on other posts.
    pub review: String,
    /// A code-idea card also offers Copy as GitHub issue.
    pub issue: bool,
    /// A Done for you card: its Undo and Stop doing this show until answered.
    pub done: Option<DoneView>,
    /// Less / Mute label: the because-topic, else the area name.
    pub topic: String,
    /// `forecast` or `alert` on a Pulse Weather card. Empty on other posts.
    pub weather_kind: String,
    /// NWS severity on an alert card. Empty otherwise.
    pub weather_severity: String,
    /// Local expiry line on an alert, empty when none.
    pub weather_until: String,
    /// A weather alert still in force. The page keeps it on top even when
    /// it was posted on an earlier day. False on every other post.
    pub weather_alert_active: bool,
    /// Starter pack or Pulse category for the area filter.
    pub area: String,
    /// Human label for `area`.
    pub area_label: String,
    /// Details for a card in the 3D Prints section.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub print3d: Option<nyx_core::pulse_print3d::view::View>,
}

/// A Done for you card's state, as the page needs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoneView {
    pub answered: bool,
}

/// One update inside a digest card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub card_id: String,
    pub found: String,
    pub summary: String,
}

/// One chip under a card. `act` is "offer", "discuss", "ignore", "remind"
/// or "pause" (Pause it on a failing automation's card); `index` is the
/// offer's place on the card. `mode` is how an offer runs: "chat", "live",
/// "background", or "tidy" (Downloads Recycle Bin approve-then-move; empty
/// on non-offer chips).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Chip {
    pub label: String,
    pub act: &'static str,
    pub index: usize,
    pub mode: &'static str,
}

fn offer_mode(card: &UpdateCard, index: usize) -> &'static str {
    use nyx_core::action_mode::{action_mode, offer_shape, ActionMode};
    if card.source_id == nyx_core::downloads_tidy::SOURCE_ID
        && card
            .pulse
            .report
            .as_ref()
            .and_then(|r| r.offers.get(index))
            .is_some()
    {
        return "tidy";
    }
    match card
        .pulse
        .report
        .as_ref()
        .and_then(|r| r.offers.get(index))
        .map(|o| action_mode(&offer_shape(o)))
    {
        Some(ActionMode::Live) => "live",
        Some(ActionMode::Background) => "background",
        Some(ActionMode::Chat) | None => "chat",
    }
}

fn chips(card: &UpdateCard, now_ms: u64) -> Vec<Chip> {
    // Only the kinds of chip matter here; Remind me later's time is worked
    // out from the page's clock when it is tapped.
    let day = DayShape {
        now_ms,
        hour: 0,
        minute: 0,
        wind_down: None,
        start: None,
    };
    let mut out: Vec<Chip> = card_chips(card, &day, None)
        .into_iter()
        .map(|c| {
            let (act, index, mode) = match c.act {
                ChipAct::Offer(i) => ("offer", i, offer_mode(card, i)),
                ChipAct::Discuss | ChipAct::Primary => ("discuss", 0, ""),
                ChipAct::Ignore => ("ignore", 0, ""),
                ChipAct::RemindAt(_) => ("remind", 0, ""),
            };
            Chip {
                label: c.label,
                act,
                index,
                mode,
            }
        })
        .collect();
    // Pause it sits right after the card's own fixes (Find out why).
    if crate::done_for_you::offers_pause(card) {
        let at = out
            .iter()
            .rposition(|c| c.act == "offer")
            .map_or(0, |i| i + 1);
        out.insert(
            at,
            Chip {
                label: "Pause it".into(),
                act: "pause",
                index: 0,
                mode: "",
            },
        );
    }
    out
}

/// A card's one-line read of its own numbers, with how worried to be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
    /// "fine", "watch" or "act".
    pub tone: &'static str,
    pub line: String,
}

fn verdict(card: &UpdateCard) -> Option<Verdict> {
    card.pulse.verdict.as_ref().map(|v| Verdict {
        tone: match v.tone {
            pc::VerdictTone::Fine => "fine",
            pc::VerdictTone::Watch => "watch",
            pc::VerdictTone::Act => "act",
        },
        line: v.line.clone(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Idea {
    pub id: String,
    /// The bold line: a written idea's own title, else "I can …".
    pub title: String,
    /// A written idea's topic emoji. Empty on older ideas.
    pub icon: String,
    pub summary: String,
    /// Do, Automate, Learn or Watch.
    pub kind: String,
    /// What Let's do it puts in the chat box.
    pub action: String,
    pub verdict: Option<Verdict>,
    /// "Fix it" or "Options" on a PC health card, whose main button opens
    /// the options window instead of Let's do it. Empty on other ideas.
    pub fix: String,
    /// A card that found something: its full report, opened under the summary.
    pub more: String,
    /// A card that found something: its chips in place of the two buttons.
    /// Empty on other ideas.
    pub chips: Vec<Chip>,
    /// Like was tapped and is still on: the row shows a filled heart.
    pub loved: bool,
    /// Evidence line for repeated-ask routine offers ("You asked this on ...").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub evidence: String,
    /// A skill the nightly review suggested: the main button is Add skill,
    /// which saves it.
    pub skill: bool,
}

/// A PC health card's options window: the verdict, what to try, and the
/// last few sessions side by side. Read only: settings rows stay in the
/// desktop app, which owns them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FixView {
    pub title: String,
    pub verdict: Option<Verdict>,
    pub options: Vec<advice::FixOption>,
    pub compare: Vec<advice::CompareRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    /// Empty for the unlabeled top group.
    pub label: String,
    pub ideas: Vec<Idea>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub feed: Vec<Post>,
    /// How many of `feed` are the curated selection that ranking put first
    /// (recent, capped per source and in total). It is not a calendar day:
    /// the Pulse view places "That's all for today" from each post's own
    /// `created_at` in the viewer's time zone.
    pub today: usize,
    pub ideas: Vec<Group>,
    /// What the feed writer's last run did, for an empty feed.
    pub note: String,
    /// One line when Pulse Weather is on and no place is set yet.
    pub weather_note: String,
    /// Areas present on this page, for the filter pills.
    pub areas: Vec<AreaPill>,
    /// `balanced` or `more`.
    pub variety: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AreaPill {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Act {
    /// Off the page. Carries no weight: nothing is noted or learned.
    Dismiss,
    /// Not interested: off the page, and card taste learns from its traits.
    Dislike,
    NotThis,
    /// Older pages still send "like".
    #[serde(alias = "like")]
    Love,
    /// Love pressed again: the heart goes. Writes no ledger line.
    Unlove,
    /// Takes the post away. A small "less of this" in card taste unless
    /// the card was stale or a finished one-off (then it is housekeeping).
    Delete,
    /// Hidden until 9 AM; a small "wanted, just not now" in card taste.
    Snooze,
    /// Read it: the post's source opened. Counts as engagement.
    Opened,
    /// Let's do it (or Run) took the idea to chat.
    Accept,
    /// Add skill on a skill idea: the skill is saved and the idea goes.
    AddSkill,
    /// More like this: the next idea run writes more in its spirit.
    MoreLike,
    /// Not interested: the idea goes, and so does some of its topics' weight.
    NotInterested,
    /// Ignore for now: off the page, with no "less of this".
    Ignore,
    /// Save: the post goes to the Saved page (and counts as a Like).
    Save,
    /// The card stayed on screen long enough to count as a look. Once per
    /// card per day, and skipped if the card already got a reaction that day.
    Dwell,
    /// Less of this topic: hide the card and ease matching interests down.
    Less,
    /// Mute this topic and its area, so Pulse stops following that pack.
    Mute,
    /// Take back Less: restore the card and the interest weights.
    UndoLess,
    /// Take back Mute: restore the card and unmute the topic and area.
    UndoMute,
}

/// The local wall clock from the page: today's date for the ledger line and
/// the time Snooze counts to 09:00 from.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Day {
    pub date: String,
    pub hour: u32,
    pub minute: u32,
}

fn load_unlocked(config_dir: &Path) -> Result<Vec<UpdateCard>, String> {
    if !path(config_dir).is_file() {
        return Ok(Vec::new());
    }
    Ok(read_unlocked(config_dir)?.unwrap_or_default())
}

/// The store as written: `None` when it is blank, an error when it is
/// missing, too large, unreadable or not a feed.
fn read_unlocked(config_dir: &Path) -> Result<Option<Vec<UpdateCard>>, String> {
    let path = path(config_dir);
    let len = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if len > STORE_CAP {
        return Err(format!("{FILE} is too large to be a feed."));
    }
    let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    if raw.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str(&raw)
        .map(Some)
        .map_err(|e| format!("{FILE}: {e}"))
}

/// Writes through a temp file and a rename, like the cabin. Callers hold
/// [`STORE`].
fn save(config_dir: &Path, cards: &[UpdateCard]) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let raw = serde_json::to_string_pretty(cards).map_err(|e| e.to_string())?;
    let tmp = config_dir.join(format!("{FILE}.shell-{}.tmp", std::process::id()));
    std::fs::write(&tmp, raw).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path(config_dir)).map_err(|e| e.to_string())
}

/// MEMORY.md under `config_dir`: [`nyx_agent::global_memory_path`] with that
/// folder pinned, so a worker thread reads the folder it was handed.
fn memory_md(config_dir: &Path) -> PathBuf {
    let _pinned = nyx_agent::perm::ConfigGuard::set(config_dir);
    nyx_agent::global_memory_path()
}

/// The Pulse ledger's own file beside MEMORY.md, shared with the cabin.
fn ledger_path(config_dir: &Path) -> PathBuf {
    memory_md(config_dir).with_file_name(pc::LEDGER_FILE)
}

/// The ledger file, with any lines an older build left in MEMORY.md in front.
/// The cabin moves those over; the shell only reads them.
fn ledger(config_dir: &Path) -> Vec<pc::LedgerEntry> {
    let own = std::fs::read_to_string(ledger_path(config_dir)).unwrap_or_default();
    let notes = std::fs::read_to_string(memory_md(config_dir)).unwrap_or_default();
    let (_, older) = pc::split_ledger(&notes);
    pc::parse_ledger(&pc::merge_ledger(&own, &older))
}

/// Tells apart the temp files of ledger writes in flight in this process.
static NOTE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Appends one ledger line through a temp file and a rename, so a crash never
/// leaves the ledger half written. A line that would carry a secret is left
/// out, as the cabin's `append_memory` does; the card action still goes on.
fn note(config_dir: &Path, title: &str, reason: LedgerReason, date: &str) -> Result<(), String> {
    let line = pc::ledger_line(date, title, reason);
    if !nyx_core::is_plain_text(&line) {
        return Ok(());
    }
    let path = ledger_path(config_dir);
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!(
            "The Pulse ledger is a link to another file. {} does not follow it.",
            nyx_core::brand::product_name()
        ));
    }
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > NOTES_CAP) {
        return Err("The Pulse ledger is too large to add to. Nothing was changed.".into());
    }
    let mut body = std::fs::read_to_string(&path).unwrap_or_default();
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    body.push_str(&line);
    body.push('\n');
    let parent = path.parent().ok_or("The Pulse ledger has no folder.")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let tmp = parent.join(format!(
        "{}.shell-{}-{}.tmp",
        pc::LEDGER_FILE,
        std::process::id(),
        NOTE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// Every card in the store, for the writer's repeat and seen checks.
pub fn cards(config_dir: &Path) -> Result<Vec<UpdateCard>, String> {
    let _store = store();
    load_unlocked(config_dir)
}

/// The cards for a caller that deletes what no card names: a missing or
/// blank store is an error here, not an empty feed, since a crash or another
/// process's rename can leave it that way for a moment.
pub fn stored_cards(config_dir: &Path) -> Result<Vec<UpdateCard>, String> {
    let _store = store();
    read_unlocked(config_dir)?.ok_or_else(|| format!("{FILE} is blank."))
}

/// Add one written post.
pub fn add_post(config_dir: &Path, card: UpdateCard) -> Result<bool, String> {
    let _store = store();
    let mut cards = load_unlocked(config_dir)?;
    let added = nyx_core::post_update(&mut cards, card);
    if added {
        save(config_dir, &cards)?;
    }
    Ok(added)
}

/// Post a digest card, retiring the previous live card of the same digest
/// first (by source prefix, or by exact source id when no prefix is
/// given) — the shell twin of the cabin's digest posting.
pub fn post_digest(
    config_dir: &Path,
    card: UpdateCard,
    retire_prefix: Option<&str>,
    retire_exact: Option<&str>,
) -> Result<bool, String> {
    let _store = store();
    let mut cards = load_unlocked(config_dir)?;
    let source = card.source_id.clone();
    cards.retain(|c| {
        let hits = match retire_prefix {
            Some(prefix) => c.source_id.starts_with(prefix),
            None => retire_exact.is_some_and(|exact| c.source_id == exact),
        };
        !hits
            || c.kind != UpdateKind::Digest
            || c.status == UpdateStatus::Dismissed
            || c.source_id == source
    });
    let added = nyx_core::post_update(&mut cards, card);
    if added {
        save(config_dir, &cards)?;
    }
    Ok(added)
}

/// Change the store under its lock: `f` edits the cards and returns how
/// many it added; the store is saved only when that is above zero. The
/// weekly self-review posts its cards through this.
pub fn edit_cards(
    config_dir: &Path,
    f: &mut dyn FnMut(&mut Vec<UpdateCard>) -> usize,
) -> Result<usize, String> {
    let _store = store();
    let mut cards = load_unlocked(config_dir)?;
    let added = f(&mut cards);
    if added > 0 {
        save(config_dir, &cards)?;
    }
    Ok(added)
}

/// Remove invalid/legacy `askoffer:` cards under the store lock and save when
/// any were dropped.
pub fn prune_ask_offers(config_dir: &Path, now_ms: u64) -> Result<usize, String> {
    let _store = store();
    let mut cards = load_unlocked(config_dir)?;
    let removed = crate::pulse_digests::cleanup_ask_offers(config_dir, &mut cards, now_ms);
    if removed > 0 {
        save(config_dir, &cards)?;
    }
    Ok(removed)
}

/// Add one idea run's ideas. Returns how many landed.
pub fn add_ideas(
    config_dir: &Path,
    ideas: &[nyx_core::pulse_ideas::MuseIdea],
    now_ms: u64,
) -> Result<usize, String> {
    let _store = store();
    let mut cards = load_unlocked(config_dir)?;
    let added = nyx_core::pulse_ideas::post_ideas(&mut cards, ideas, now_ms);
    if added > 0 {
        save(config_dir, &cards)?;
    }
    Ok(added)
}

fn post(
    config_dir: &Path,
    card: &UpdateCard,
    shown: &[UpdateCard],
    saved: &[SavedFind],
    now_ms: u64,
) -> Post {
    let save = ps::is_source_post(card) && ps::saved_from_card(card, now_ms).is_some();
    let saved = save
        && card
            .citations
            .first()
            .is_some_and(|url| ps::is_saved(saved, url));
    let offers = nyx_core::card_offers::offers(card, shown, now_ms);
    let images = pulse_feed::images_dir(config_dir);
    let source = card
        .pulse
        .source_name
        .clone()
        .unwrap_or_else(|| card.kind.label().to_string());
    Post {
        id: card.id.clone(),
        source,
        title: card_headline(card),
        summary: card_summary(card),
        because: pc::plain_why(card).unwrap_or_default(),
        icon: card.pulse.icon.clone().unwrap_or_default(),
        why: card.why.clone().unwrap_or_default(),
        images: card
            .pulse
            .image_urls
            .iter()
            .map(|url| pc::image_cache_name(url))
            .filter(|name| images.join(name).is_file())
            .collect(),
        created_at: card.created_at,
        ago: pc::ago_label(card.created_at, now_ms),
        link: card
            .citations
            .iter()
            .find(|url| nyx_core::public_http_url(url))
            .cloned()
            .unwrap_or_default(),
        model: upgrade_model(card).unwrap_or_default().to_string(),
        loved: card.reaction == Some(CardReaction::Up),
        verdict: verdict(card),
        more: report_more(card)
            .or_else(|| crate::review_cards::details(card))
            .unwrap_or_default(),
        items: card
            .pulse
            .report
            .iter()
            .flat_map(|r| r.items.iter())
            .map(|i| Item {
                card_id: i.card_id.clone(),
                found: i.found.trim().to_string(),
                summary: i.summary.trim().to_string(),
            })
            .collect(),
        chips: chips(card, now_ms),
        snooze: offers.snooze,
        delete: offers.delete,
        save,
        saved,
        review: if nyx_core::is_model_wait_card(card) {
            crate::model_wait::RETRY_LABEL.to_string()
        } else {
            crate::review_cards::label(card).to_string()
        },
        issue: crate::review_cards::copies_issue(card),
        done: card.done_for_you.as_ref().map(|d| DoneView {
            answered: d.answered,
        }),
        topic: pc::preference_label(card),
        weather_kind: card
            .pulse
            .weather
            .as_ref()
            .map(|w| w.kind.clone())
            .unwrap_or_default(),
        weather_severity: card
            .pulse
            .weather
            .as_ref()
            .map(|w| w.severity.clone())
            .unwrap_or_default(),
        weather_until: card
            .pulse
            .weather
            .as_ref()
            .and_then(|w| w.expires_at)
            .map(|ms| {
                let offset = pulse_feed::state(config_dir)
                    .utc_offset_min
                    .or_else(crate::scheduler::utc_offset)
                    .unwrap_or(0);
                format!("Until {}", nyx_core::pulse_weather::local_clock(ms, offset))
            })
            .unwrap_or_default(),
        weather_alert_active: nyx_core::pulse_weather::alert_active(card, now_ms),
        area: pc::pulse_area(card),
        area_label: pc::preference_label(card),
        print3d: None,
    }
}

/// The catalog model a Local models upgrade card offers. Only an id this
/// app's catalog knows, so the page never focuses a made-up row.
fn upgrade_model(card: &UpdateCard) -> Option<&str> {
    use nyx_core::local_model_news as lm;
    match &card.action {
        Some(nyx_core::UpdateAction::DeepLink { href }) if lm::is_upgrade_card(card) => {
            lm::picker_link_id(href)
        }
        _ => None,
    }
}

fn idea(card: &UpdateCard, now_ms: u64) -> Idea {
    let action = card.idea_action();
    let reported = card.pulse.report.is_some();
    Idea {
        id: card.id.clone(),
        title: pc::i_can_title(card),
        icon: card.pulse.icon.clone().unwrap_or_default(),
        summary: if reported {
            card_summary(card)
        } else {
            card.body.clone().unwrap_or_default().trim().to_string()
        },
        kind: pc::pulse_type(card).label().to_string(),
        action: if action.is_empty() {
            card.title.trim().to_string()
        } else {
            action
        },
        verdict: verdict(card),
        fix: advice::fix_label(card).unwrap_or_default().to_string(),
        more: report_more(card).unwrap_or_default(),
        chips: if reported {
            chips(card, now_ms)
        } else {
            Vec::new()
        },
        loved: card.reaction == Some(CardReaction::Up),
        evidence: if nyx_core::ask_offers::is_ask_offer_card(card) {
            card.why.clone().unwrap_or_default().trim().to_string()
        } else {
            String::new()
        },
        skill: card.skill.is_some(),
    }
}

fn reactions_path(config_dir: &Path) -> PathBuf {
    config_dir.join(reactions::FILE_NAME)
}

/// Note what the person did with a card in what Pulse learned. `shift` is
/// More (`Some(true)`) or Less (`Some(false)`) like this on top of the outcome.
fn react(config_dir: &Path, card: &UpdateCard, outcome: Outcome, shift: Option<bool>, now_ms: u64) {
    let Some((category, tag)) = reactions::card_category_tag(card) else {
        return;
    };
    let path = reactions_path(config_dir);
    let mut learned = reactions::load(&path);
    learned.record(outcome, &category, &tag, now_ms);
    match shift {
        Some(true) => learned.more(&category),
        Some(false) => learned.less(&category),
        None => {}
    }
    if let Err(e) = reactions::save(&path, &learned) {
        eprintln!("pulse: {e}");
    }
}

fn page(config_dir: &Path, cards: &[UpdateCard], now_ms: u64) -> Page {
    let mut learned = reactions::load(&reactions_path(config_dir));
    let before = learned.clone();
    learned.sweep_ignored(cards, now_ms);
    if learned != before {
        if let Err(e) = reactions::save(&reactions_path(config_dir), &learned) {
            eprintln!("pulse: {e}");
        }
    }
    build(config_dir, cards, now_ms, &learned)
}

/// Home's Pulse tile: the page as it stands. Unlike opening Pulse, it counts
/// no visit, expires nothing and notes no card as ignored.
pub fn peek(config_dir: &Path, now_ms: u64) -> Result<Page, String> {
    let cards = cards(config_dir)?;
    let learned = reactions::load(&reactions_path(config_dir));
    Ok(build(config_dir, &cards, now_ms, &learned))
}

fn build(
    config_dir: &Path,
    cards: &[UpdateCard],
    now_ms: u64,
    learned: &reactions::Reactions,
) -> Page {
    let ledger = ledger(config_dir);
    let memory = pc::PulseMemoryContext::from_store(
        &nyx_core::amr::AmrStore::at(config_dir.join("amr")),
        now_ms,
    );
    let inputs = pc::PulseInputs {
        ledger: &ledger,
        now_ms,
        reactions: Some(learned),
        continue_learning: &memory.continue_learning,
        ..Default::default()
    };
    let by_id = |id: &str| cards.iter().find(|c| c.id == id);
    let mut profile = nyx_core::interests::load(&config_dir.join(nyx_core::interests::FILE_NAME));
    nyx_core::area_taste::decay_all(&mut profile.area_betas, now_ms);
    if nyx_core::area_taste::locked_in(&profile.area_betas, now_ms) && profile.lock_in_pages == 0 {
        profile.lock_in_pages = nyx_core::area_taste::LOCK_IN_PAGES;
    }
    let taste = card_taste::load(config_dir);
    let source_cache = ps::load_cache(&config_dir.join(ps::CACHE_FILE));
    let signals = card_taste::PulseSignals::from_stores(
        &profile,
        &taste,
        &source_cache.source_bias,
        learned,
        now_ms,
    );
    // Rank before Today quotas so an eligible, relevant post can win a slot
    // rather than being left under Earlier by the pre-ranking time sort.
    let muted_areas = muted_pack_ids(&profile);
    let (mut today, mut older) = pc::feed_day_ranked_for(
        cards,
        &inputs,
        |c| signals.allows_card(c) && !muted_areas.iter().any(|area| area == &pc::pulse_area(c)),
        |posts| card_taste::rank_live_with_signals(posts, &signals, now_ms),
        &profile,
    );
    nyx_core::pulse_weather::pin_alerts(&mut today, &mut older, now_ms, pc::TODAY_MAX);
    for card in &today {
        nyx_core::area_taste::note_impression(
            &mut profile.area_betas,
            &pc::pulse_area(card),
            now_ms,
        );
    }
    if profile.lock_in_pages > 0 {
        profile.lock_in_pages -= 1;
    }
    let _ = nyx_core::interests::save(&config_dir.join(nyx_core::interests::FILE_NAME), &profile);
    let shown: Vec<UpdateCard> = today.iter().chain(older.iter()).cloned().collect();
    // Only marks which posts are saved; a damaged file shows on the Saved page.
    let saved_list = ps::load_saved(&saved_path(config_dir)).unwrap_or_default();
    Page {
        today: today.len(),
        feed: {
            let mut feed: Vec<Post> = shown
                .iter()
                .map(|c| post(config_dir, c, &shown, &saved_list, now_ms))
                .collect();
            crate::pulse_prints::attach(config_dir, &shown, &mut feed);
            feed
        },
        note: pulse_feed::state(config_dir).note,
        weather_note: crate::pulse_weather::page_note(config_dir),
        areas: {
            let mut seen = Vec::new();
            for card in &shown {
                let id = pc::pulse_area(card);
                if seen.iter().any(|p: &AreaPill| p.id == id) {
                    continue;
                }
                let label = nyx_core::pulse_starter::pack(&id)
                    .map(|p| p.label.to_string())
                    .unwrap_or_else(|| pc::card_category(card).label().to_string());
                seen.push(AreaPill { id, label });
            }
            seen
        },
        variety: if profile.variety_more {
            "more".into()
        } else {
            "balanced".into()
        },
        ideas: pc::group_ideas(cards, &inputs)
            .into_iter()
            .map(|(cat, rows)| Group {
                label: cat.map(|c| c.label().to_string()).unwrap_or_default(),
                ideas: rows
                    .iter()
                    .filter_map(|r| by_id(&r.id))
                    .map(|c| idea(c, now_ms))
                    .collect(),
            })
            .collect(),
    }
}

/// Opening Pulse counts as engagement for the writer's cadence; the page's
/// clock, when it sends one, places quiet hours.
pub fn load(config_dir: &Path, day: Option<&Day>, now_ms: u64) -> Result<Page, String> {
    pulse_feed::with_state(config_dir, |s| {
        s.note_engaged(now_ms);
        if let Some(day) = day {
            let offset = nyx_core::pulse_writer::utc_offset_min(day.hour, day.minute, now_ms);
            nyx_core::learn::hub::set_utc_offset_min(offset);
            s.utc_offset_min = Some(offset);
        }
    })?;
    let _store = store();
    let mut cards = load_unlocked(config_dir)?;
    let collapsed = nyx_core::collapse_feed(&mut cards);
    let pruned_offers = crate::pulse_digests::cleanup_ask_offers(config_dir, &mut cards, now_ms);
    if nyx_core::expire_ideas(&mut cards, now_ms) > 0 || collapsed || pruned_offers > 0 {
        save(config_dir, &cards)?;
    }
    Ok(page(config_dir, &cards, now_ms))
}

/// Not this or Dismiss on a feed post tells the writer's taste note "less
/// of this". Ideas learn through their own state instead.
fn note_less(config_dir: &Path, card: &UpdateCard, now_ms: u64) -> Result<(), String> {
    if card.kind == UpdateKind::Idea {
        return Ok(());
    }
    pulse_feed::with_state(config_dir, |s| {
        s.note_taste(TasteKind::Less, &card.title, now_ms);
    })
}

/// Note a Like or Not interested in card taste, or take a Like back.
fn learn_taste(
    config_dir: &Path,
    card: &UpdateCard,
    add: Option<Reaction>,
    undo: Option<Reaction>,
    now_ms: u64,
) -> Result<(), String> {
    let mut taste = card_taste::load(config_dir);
    if let Some(r) = undo {
        taste.undo(&card.id, r);
    }
    if let Some(r) = add {
        taste.record(&card.id, card_taste::card_traits(card), r, now_ms);
    }
    card_taste::save(config_dir, &taste)
}

/// True when `at_ms` falls on the local calendar day of `day`, treating
/// `now_ms` as `day.hour`:`day.minute` on that date.
fn same_local_day(at_ms: u64, day: &Day, now_ms: u64) -> bool {
    let since_midnight = u64::from(day.hour) * 3_600_000 + u64::from(day.minute) * 60_000;
    let start = now_ms.saturating_sub(since_midnight);
    let end = start.saturating_add(86_400_000);
    at_ms >= start && at_ms < end
}

fn reacted_today(config_dir: &Path, card_id: &str, day: &Day, now_ms: u64) -> bool {
    card_taste::load(config_dir)
        .events
        .iter()
        .any(|e| e.card_id == card_id && same_local_day(e.at_ms, day, now_ms))
}

/// Dismiss and Not this take the card off the page (an idea leaves the
/// store; an event leaves a tombstone so a repeat stays hidden for a day).
/// Like marks it. Snooze hides it until the next 09:00. Accept only notes it.
pub fn act(config_dir: &Path, id: &str, act: Act, day: &Day, now_ms: u64) -> Result<Page, String> {
    let _store = store();
    let mut cards = load_unlocked(config_dir)?;
    let Some(card) = cards.iter().find(|c| c.id == id).cloned() else {
        return Err("That card is gone. The page now shows what is left.".into());
    };
    let source = ps::is_source_post(&card);
    let feed_post = is_feed_post(&card);
    // Helper offers (posted by pulse_digests) answer through the helper's
    // own switch: Accept turns it on, Dismiss remembers the no.
    if let Some(offer) = crate::pulse_digests::HelperOffer::from_source(&card.source_id) {
        match act {
            Act::Accept => {
                let _ = crate::pulse_digests::apply_helper_accept(config_dir, offer);
            }
            Act::Dismiss | Act::Delete => {
                let _ = crate::pulse_digests::note_helper_dismissed(config_dir, offer);
            }
            _ => {}
        }
    }
    if nyx_core::ask_offers::is_ask_offer_card(&card) {
        match act {
            Act::Dismiss | Act::Delete | Act::Dislike | Act::NotThis => {
                crate::pulse_digests::dismiss_ask_offer(config_dir, &card, now_ms);
            }
            Act::NotInterested => {
                crate::pulse_digests::not_interested_ask_offer(config_dir, &card, now_ms);
            }
            _ => {}
        }
    } else if matches!(
        act,
        Act::Dismiss | Act::Delete | Act::Dislike | Act::NotThis | Act::NotInterested
    ) {
        crate::pulse_digests::record_surface_dismissed(
            config_dir,
            &card.title,
            card.prompt.as_deref(),
            now_ms,
        );
    }
    let (outcome, shift) = match act {
        // Dismiss absorbs Delete: no category outcome (Delete taste is below).
        // Not interested trains card taste only, so one or two clicks stay small.
        Act::Dismiss | Act::Delete | Act::Dislike | Act::Less | Act::Mute => (None, None),
        Act::UndoLess | Act::UndoMute => (None, None),
        Act::NotThis | Act::NotInterested => (Some(Outcome::Dismissed), Some(false)),
        // Like and Save share one positive reaction. A retry or a Save
        // on a post already Liked must not teach it twice.
        Act::Love | Act::Save if card.reaction == Some(CardReaction::Up) => (None, None),
        // Love on a source post also absorbs More like this (shift true).
        Act::Love if source => (Some(Outcome::Accepted), Some(true)),
        Act::Love | Act::Accept | Act::AddSkill | Act::Save => (Some(Outcome::Accepted), None),
        Act::Unlove => (None, None),
        Act::MoreLike if card.reaction == Some(CardReaction::Up) => (None, None),
        Act::MoreLike => (Some(Outcome::Accepted), Some(true)),
        Act::Snooze => (Some(Outcome::Snoozed), None),
        // Opened goes through `engaged`, which notes the tap itself.
        // Dwell never takes the card off the page.
        Act::Ignore | Act::Opened | Act::Dwell => (None, None),
    };
    let remove = |cards: &mut Vec<UpdateCard>| {
        if card.kind == UpdateKind::Idea {
            nyx_core::dismiss_idea(cards, id)
        } else {
            nyx_core::dismiss_update_at(cards, id, now_ms)
        }
    };
    // Save keeps the post on the Saved page (its own file), then counts as a Like.
    if act == Act::Save {
        let find = ps::saved_from_card(&card, now_ms)
            .ok_or_else(|| "This post has no link to save.".to_string())?;
        let path = saved_path(config_dir);
        let mut list = ps::load_saved(&path)?;
        if ps::save_find(&mut list, find) {
            ps::save_saved(&path, &list)?;
        }
    }
    let drop_card = |cards: &mut Vec<UpdateCard>| {
        if card.kind == UpdateKind::Idea {
            nyx_core::dismiss_idea(cards, id)
        } else {
            let before = cards.len();
            cards.retain(|c| c.id != id);
            cards.len() != before
        }
    };
    let changed = match act {
        Act::Dismiss => drop_card(&mut cards),
        Act::Delete => {
            let housekeeping = nyx_core::card_offers::stale(&card, now_ms)
                || nyx_core::card_offers::one_off(&card);
            if card.kind != UpdateKind::Idea && !housekeeping {
                learn_taste(config_dir, &card, Some(Reaction::Delete), None, now_ms)?;
            }
            drop_card(&mut cards)
        }
        Act::Dislike => {
            if card.kind != UpdateKind::Idea {
                learn_taste(config_dir, &card, Some(Reaction::Dislike), None, now_ms)?;
                if feed_post {
                    source_less_like(config_dir, &card, InterestSignal::NotInterested, now_ms)?;
                }
            }
            note_less(config_dir, &card, now_ms)?;
            remove(&mut cards)
        }
        Act::NotThis => {
            note(config_dir, &card.title, LedgerReason::NotThis, &day.date)?;
            if card.kind != UpdateKind::Idea && feed_post {
                source_less_like(config_dir, &card, InterestSignal::NotInterested, now_ms)?;
            }
            note_less(config_dir, &card, now_ms)?;
            remove(&mut cards)
        }
        Act::Love | Act::Save => {
            if card.reaction == Some(CardReaction::Up) {
                false
            } else {
                note(config_dir, &card.title, LedgerReason::Liked, &day.date)?;
                learn_taste(config_dir, &card, Some(Reaction::Like), None, now_ms)?;
                pulse_feed::with_state(config_dir, |s| {
                    s.note_engaged(now_ms);
                    s.note_taste(TasteKind::Love, &card.title, now_ms);
                })?;
                if let Some(saved) = cards.iter_mut().find(|c| c.id == id) {
                    saved.reaction = Some(CardReaction::Up);
                }
                // Like and Save steer interest weights, source bias, and related searches on feed posts.
                if feed_post {
                    source_more_like(config_dir, &card, now_ms)?;
                    if act == Act::Love {
                        pulse_feed::wake_debounced(config_dir, now_ms);
                    }
                }
                true
            }
        }
        Act::Unlove => {
            let loved = cards
                .iter_mut()
                .find(|c| c.id == id && c.reaction == Some(CardReaction::Up));
            match loved {
                Some(saved) => {
                    saved.reaction = None;
                    learn_taste(config_dir, &card, None, Some(Reaction::Like), now_ms)?;
                    pulse_feed::retract_love(config_dir, &card.title, now_ms)?;
                    if card.kind == UpdateKind::Idea {
                        idea_retract(config_dir, &card, InterestSignal::MoreLikeThis, now_ms)?;
                        pulse_feed::with_ideas_state(config_dir, |s| {
                            s.forget_more_like(&card.title)
                        })?;
                        retract_idea_like_learned(config_dir, &card);
                    } else if feed_post {
                        source_unlike_more(config_dir, &card, now_ms)?;
                    }
                    true
                }
                None => false,
            }
        }
        Act::Snooze => {
            if card.kind != UpdateKind::Idea {
                learn_taste(config_dir, &card, Some(Reaction::Snooze), None, now_ms)?;
            }
            let until = pc::snooze_until(now_ms, day.hour, day.minute);
            pc::snooze_card(&mut cards, id, until)
        }
        Act::Opened => {
            engaged(config_dir, &card, now_ms)?;
            nyx_core::mark_update_opened(&mut cards, id)
        }
        Act::Ignore => remove(&mut cards),
        Act::Accept => {
            note(config_dir, &card.title, LedgerReason::Accepted, &day.date)?;
            nyx_core::mark_update_opened(&mut cards, id)
        }
        Act::AddSkill => {
            // Checked before the ledger note, so a refusal changes nothing.
            let (md, write) = skill_to_add(config_dir, &card)?;
            note(config_dir, &card.title, LedgerReason::Accepted, &day.date)?;
            if write {
                nyx_agent::skill_write::save_skill_logged(
                    config_dir,
                    &md,
                    nyx_agent::harness::Origin::User,
                    "added from Suggested",
                )?;
            }
            nyx_core::dismiss_idea(&mut cards, id)
        }
        Act::MoreLike => {
            if card.reaction == Some(CardReaction::Up) {
                false
            } else {
                note(config_dir, &card.title, LedgerReason::Liked, &day.date)?;
                if feed_post {
                    source_more_like(config_dir, &card, now_ms)?;
                } else {
                    idea_feedback(config_dir, &card, InterestSignal::MoreLikeThis, now_ms)?;
                    pulse_feed::with_ideas_state(config_dir, |s| s.note_more_like(&card.title))?;
                }
                if let Some(saved) = cards.iter_mut().find(|c| c.id == id) {
                    saved.reaction = Some(CardReaction::Up);
                }
                true
            }
        }
        Act::NotInterested => {
            note(config_dir, &card.title, LedgerReason::NotThis, &day.date)?;
            // The one dislike button on an idea: card taste learns from it too.
            learn_taste(config_dir, &card, Some(Reaction::Dislike), None, now_ms)?;
            idea_feedback(config_dir, &card, InterestSignal::NotInterested, now_ms)?;
            pulse_feed::with_ideas_state(config_dir, |s| s.note_not_interested(&card.title))?;
            remove(&mut cards)
        }
        Act::Dwell => {
            if reacted_today(config_dir, id, day, now_ms) {
                false
            } else {
                learn_taste(config_dir, &card, Some(Reaction::Dwell), None, now_ms)?;
                note_area_reward(
                    config_dir,
                    &card,
                    nyx_core::area_taste::DWELL_REWARD,
                    true,
                    now_ms,
                )?;
                false
            }
        }
        Act::Less => apply_less(config_dir, &mut cards, &card, now_ms)?,
        Act::Mute => apply_mute(config_dir, &mut cards, &card, now_ms)?,
        Act::UndoLess => undo_less(config_dir, &mut cards, &card, now_ms)?,
        Act::UndoMute => undo_mute(config_dir, &mut cards, &card, now_ms)?,
    };
    // After the ledger note: a refused note must leave taste learning alone
    // too, so "Nothing was changed" stays true.
    if let Some(outcome) = outcome {
        react(config_dir, &card, outcome, shift, now_ms);
        #[cfg(desktop)]
        if outcome == Outcome::Dismissed {
            crate::situational::note_dismissal(now_ms);
        }
    }
    if changed {
        save(config_dir, &cards)?;
    }
    // The proactive budget and the nudge ledger hear what you did with their
    // cards. Every way of taking a card off the page counts, so it does not
    // come back on the next look. Only once the click's own work is saved: a
    // click that failed left the card up, and its retry must not count twice.
    let feedback = match act {
        Act::Delete | Act::Ignore => Some(crate::proactive::Feedback::Dismiss),
        Act::NotThis | Act::Dislike | Act::NotInterested | Act::Less | Act::Mute => {
            Some(crate::proactive::Feedback::NotThis)
        }
        Act::Snooze => Some(crate::proactive::Feedback::Later(pc::snooze_until(
            now_ms, day.hour, day.minute,
        ))),
        Act::Love if !changed => None,
        Act::Accept | Act::AddSkill | Act::Love => Some(crate::proactive::Feedback::Used),
        Act::Dismiss
        | Act::Unlove
        | Act::Opened
        | Act::MoreLike
        | Act::Save
        | Act::Dwell
        | Act::UndoLess
        | Act::UndoMute => None,
    };
    if let Some(feedback) = feedback {
        crate::proactive::card_acted(config_dir, &card, feedback, now_ms);
    }
    if matches!(act, Act::Dismiss | Act::Delete | Act::Ignore) {
        crate::nudges::dismissed(config_dir, &card);
    }
    Ok(page(config_dir, &cards, now_ms))
}

/// A skill idea's skill, with the steps as the idea now reads them, and
/// whether it still needs writing: `false` when that very skill is already
/// saved (an earlier Add whose card stayed up). A different skill you
/// already have by that name is left alone.
fn skill_to_add(config_dir: &Path, card: &UpdateCard) -> Result<(nyx_core::SkillMd, bool), String> {
    let mut skill = card
        .skill
        .clone()
        .ok_or_else(|| "This idea is not a skill.".to_string())?;
    let steps = card.idea_action();
    if !steps.is_empty() {
        skill.instructions = Some(steps);
    }
    let md = nyx_core::skill_from_suggestion(&skill)
        .ok_or_else(|| "Need a real skill name and steps.".to_string())?;
    let path = nyx_agent::skill_write::skill_folder(config_dir, &md.name).join("SKILL.md");
    if !path.exists() {
        return Ok((md, true));
    }
    match std::fs::read_to_string(&path) {
        Ok(saved) if saved == nyx_core::render_skill_md(&md) => Ok((md, false)),
        _ => Err(format!("You already have a skill called {}.", md.name)),
    }
}

fn muted_pack_ids(profile: &nyx_core::interests::InterestProfile) -> Vec<String> {
    let mut out = Vec::new();
    for topic in &profile.topics {
        if !topic.muted {
            continue;
        }
        if let Some(pack) = nyx_core::pulse_starter::PACKS
            .iter()
            .find(|pack| pack.named_in(&topic.topic))
        {
            if !out.iter().any(|id| id == pack.id) {
                out.push(pack.id.to_string());
            }
        }
    }
    out
}

fn is_feed_post(card: &UpdateCard) -> bool {
    ps::is_source_post(card) || card.source_id.starts_with("pulse:writer:")
}

fn hide_for_preference(cards: &mut [UpdateCard], id: &str, now_ms: u64) -> bool {
    let Some(card) = cards.iter_mut().find(|c| c.id == id) else {
        return false;
    };
    if card.status == UpdateStatus::Dismissed {
        return false;
    }
    card.status = UpdateStatus::Dismissed;
    card.dismissed_at = now_ms;
    true
}

fn restore_preference(cards: &mut [UpdateCard], id: &str) -> bool {
    let Some(card) = cards.iter_mut().find(|c| c.id == id) else {
        return false;
    };
    if card.status != UpdateStatus::Dismissed {
        return false;
    }
    card.status = UpdateStatus::Unread;
    card.dismissed_at = 0;
    true
}

fn preference_text(card: &UpdateCard) -> String {
    let mut text = format!(
        "{} {}",
        card.title,
        card.pulse.because.as_deref().unwrap_or("")
    );
    for word in pc::preference_words(card) {
        text.push(' ');
        text.push_str(&word);
    }
    text
}

fn apply_less(
    config_dir: &Path,
    cards: &mut [UpdateCard],
    card: &UpdateCard,
    now_ms: u64,
) -> Result<bool, String> {
    if card.kind != UpdateKind::Idea {
        learn_taste(config_dir, card, Some(Reaction::Dislike), None, now_ms)?;
        if is_feed_post(card) {
            source_less_like(config_dir, card, InterestSignal::NotInterested, now_ms)?;
        }
        let text = preference_text(card);
        crate::interests::feedback(config_dir, &text, InterestSignal::NotInterested, now_ms)?;
    }
    note_less(config_dir, card, now_ms)?;
    Ok(hide_for_preference(cards, &card.id, now_ms))
}

fn apply_mute(
    config_dir: &Path,
    cards: &mut [UpdateCard],
    card: &UpdateCard,
    now_ms: u64,
) -> Result<bool, String> {
    let before = crate::pulse_auto::snapshot(config_dir)?;
    let words = pc::preference_words(card);
    crate::interests::update(config_dir, |profile| {
        let mut changed = false;
        for word in &words {
            if profile.find(word).is_none() {
                changed |= profile.add(word, nyx_core::interests::InterestSource::Explicit, now_ms);
            }
            changed |= profile.set_muted(word, true);
        }
        changed
    })?;
    let profile = nyx_core::interests::load(&config_dir.join(nyx_core::interests::FILE_NAME));
    let cache = ps::load_cache(&config_dir.join(ps::CACHE_FILE));
    if let Err(why) = crate::pulse_auto::run(config_dir, &profile, &cache.source_bias) {
        eprintln!("pulse: sources not updated after mute: {why}");
    }
    remember_mute(config_dir, &card.id, &before)?;
    Ok(hide_for_preference(cards, &card.id, now_ms))
}

fn undo_less(
    config_dir: &Path,
    cards: &mut [UpdateCard],
    card: &UpdateCard,
    now_ms: u64,
) -> Result<bool, String> {
    if card.kind != UpdateKind::Idea {
        learn_taste(config_dir, card, None, Some(Reaction::Dislike), now_ms)?;
        if is_feed_post(card) {
            let text = format!(
                "{} {}",
                card.title,
                card.pulse.because.as_deref().unwrap_or("")
            );
            crate::interests::retract_feedback(
                config_dir,
                &text,
                InterestSignal::NotInterested,
                now_ms,
            )?;
            let cache_path = config_dir.join(ps::CACHE_FILE);
            pulse_feed::update_source_cache(&cache_path, |cache| {
                cache.nudge_source(card.pulse.source_name.as_deref().unwrap_or(""), 1);
                ((), true)
            })?;
        }
        let text = preference_text(card);
        crate::interests::retract_feedback(
            config_dir,
            &text,
            InterestSignal::NotInterested,
            now_ms,
        )?;
        pulse_feed::retract_less(config_dir, &card.title, now_ms)?;
    }
    Ok(restore_preference(cards, &card.id))
}

fn undo_mute(
    config_dir: &Path,
    cards: &mut [UpdateCard],
    card: &UpdateCard,
    now_ms: u64,
) -> Result<bool, String> {
    let words = pc::preference_words(card);
    crate::interests::update(config_dir, |profile| {
        let mut changed = false;
        for word in &words {
            changed |= profile.set_muted(word, false);
        }
        changed
    })?;
    if let Some((settings, auto)) = take_mute(config_dir, &card.id)? {
        crate::pulse_auto::restore_dropped_since(config_dir, &settings, &auto)?;
    }
    crate::pulse_auto::clear_auto_less(config_dir, &words)?;
    let profile = nyx_core::interests::load(&config_dir.join(nyx_core::interests::FILE_NAME));
    let cache = ps::load_cache(&config_dir.join(ps::CACHE_FILE));
    if let Err(why) = crate::pulse_auto::run(config_dir, &profile, &cache.source_bias) {
        eprintln!("pulse: sources not updated after unmute: {why}");
    }
    let _ = now_ms;
    Ok(restore_preference(cards, &card.id))
}

const MUTE_UNDO_FILE: &str = "pulse-mute-undo.json";

#[derive(Debug, Default, Serialize, Deserialize)]
struct MuteUndoFile {
    #[serde(default)]
    cards: std::collections::BTreeMap<String, MuteUndoSnap>,
}

#[derive(Debug, Serialize, Deserialize)]
struct MuteUndoSnap {
    settings: ps::SourceSettings,
    auto: nyx_core::pulse_auto::AutoState,
}

fn mute_undo_path(config_dir: &Path) -> PathBuf {
    config_dir.join(MUTE_UNDO_FILE)
}

fn load_mute_undo(config_dir: &Path) -> MuteUndoFile {
    std::fs::read_to_string(mute_undo_path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_mute_undo(config_dir: &Path, file: &MuteUndoFile) -> Result<(), String> {
    let raw = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
    nyx_core::pulse_writer::write_atomic(&mute_undo_path(config_dir), &raw)
}

fn remember_mute(
    config_dir: &Path,
    card_id: &str,
    before: &(ps::SourceSettings, nyx_core::pulse_auto::AutoState),
) -> Result<(), String> {
    let mut file = load_mute_undo(config_dir);
    file.cards.insert(
        card_id.to_string(),
        MuteUndoSnap {
            settings: before.0.clone(),
            auto: before.1.clone(),
        },
    );
    save_mute_undo(config_dir, &file)
}

fn take_mute(
    config_dir: &Path,
    card_id: &str,
) -> Result<Option<(ps::SourceSettings, nyx_core::pulse_auto::AutoState)>, String> {
    let mut file = load_mute_undo(config_dir);
    let Some(snap) = file.cards.remove(card_id) else {
        return Ok(None);
    };
    save_mute_undo(config_dir, &file)?;
    Ok(Some((snap.settings, snap.auto)))
}

fn note_area_reward(
    config_dir: &Path,
    card: &UpdateCard,
    reward: f64,
    implicit: bool,
    now_ms: u64,
) -> Result<(), String> {
    let path = config_dir.join(nyx_core::interests::FILE_NAME);
    let mut profile = nyx_core::interests::load(&path);
    nyx_core::area_taste::observe_area(
        &mut profile.area_betas,
        &pc::pulse_area(card),
        reward,
        implicit,
        now_ms,
    );
    nyx_core::interests::save(&path, &profile)
}

/// Persist Balanced / More variety for the next Pulse page.
pub fn set_variety(config_dir: &Path, more: bool) -> Result<Page, String> {
    let path = config_dir.join(nyx_core::interests::FILE_NAME);
    let mut profile = nyx_core::interests::load(&path);
    profile.variety_more = more;
    nyx_core::interests::save(&path, &profile)?;
    load(config_dir, None, nyx_core::now_ms())
}

/// More like this on a source or written Pulse post: topic weight, anchor edge,
/// source nudge, related search, and place follow.
fn source_more_like(config_dir: &Path, card: &UpdateCard, now_ms: u64) -> Result<(), String> {
    let text = format!(
        "{} {}",
        card.title,
        card.pulse.because.as_deref().unwrap_or("")
    );
    crate::interests::feedback_anchored(
        config_dir,
        &text,
        card.pulse.because.as_deref(),
        InterestSignal::MoreLikeThis,
        now_ms,
    )
    .map(|_| ())?;
    let cache_path = config_dir.join(ps::CACHE_FILE);
    let place = ps::place_from_card(card);
    let should_follow = pulse_feed::update_source_cache(&cache_path, |cache| {
        cache.nudge_source(card.pulse.source_name.as_deref().unwrap_or(""), 1);
        cache.queue_related_for_card(
            &card.id,
            &ps::related_query(&card.title),
            card.pulse.because.as_deref(),
        );
        let ready = place
            .as_ref()
            .is_some_and(|(kind, entry)| cache.note_place(*kind, entry));
        (ready, true)
    })?;
    if should_follow && let Some((kind, entry)) = place {
        follow_place(config_dir, kind, &entry)?;
    }
    Ok(())
}

/// Not interested or Not this on a source or written Pulse post: lower topic
/// weight, close anchor edge, and nudge source bias down.
fn source_less_like(
    config_dir: &Path,
    card: &UpdateCard,
    signal: InterestSignal,
    now_ms: u64,
) -> Result<(), String> {
    let text = format!(
        "{} {}",
        card.title,
        card.pulse.because.as_deref().unwrap_or("")
    );
    crate::interests::feedback_anchored(
        config_dir,
        &text,
        card.pulse.because.as_deref(),
        signal,
        now_ms,
    )
    .map(|_| ())?;
    let cache_path = config_dir.join(ps::CACHE_FILE);
    pulse_feed::update_source_cache(&cache_path, |cache| {
        cache.nudge_source(card.pulse.source_name.as_deref().unwrap_or(""), -1);
        ((), true)
    })?;
    Ok(())
}

/// After enough Save / Like hits, add the place to Pulse sources in app.json.
fn follow_place(config_dir: &Path, kind: ps::SourceKind, entry: &str) -> Result<(), String> {
    crate::pulse_auto::follow_place(config_dir, kind, entry)
}

/// Unlike on a source post: retract More like this weight and the source nudge.
fn source_unlike_more(config_dir: &Path, card: &UpdateCard, now_ms: u64) -> Result<(), String> {
    let text = format!(
        "{} {}",
        card.title,
        card.pulse.because.as_deref().unwrap_or("")
    );
    crate::interests::retract_feedback(config_dir, &text, InterestSignal::MoreLikeThis, now_ms)
        .map(|_| ())?;
    let cache_path = config_dir.join(ps::CACHE_FILE);
    pulse_feed::update_source_cache(&cache_path, |cache| {
        cache.nudge_source(card.pulse.source_name.as_deref().unwrap_or(""), -1);
        cache.retract_related_for_card(&card.id);
        ((), true)
    })?;
    // Take back Accepted + More like this category points Love wrote.
    retract_idea_like_learned(config_dir, card);
    Ok(())
}

/// Move the interest topics an idea's text names.
fn idea_feedback(
    config_dir: &Path,
    card: &UpdateCard,
    signal: InterestSignal,
    now_ms: u64,
) -> Result<(), String> {
    let text = format!(
        "{} {} {}",
        card.title,
        card.body.as_deref().unwrap_or(""),
        card.idea_action()
    );
    crate::interests::feedback(config_dir, &text, signal, now_ms).map(|_| ())
}

fn idea_retract(
    config_dir: &Path,
    card: &UpdateCard,
    signal: InterestSignal,
    now_ms: u64,
) -> Result<(), String> {
    let text = format!(
        "{} {} {}",
        card.title,
        card.body.as_deref().unwrap_or(""),
        card.idea_action()
    );
    crate::interests::retract_feedback(config_dir, &text, signal, now_ms).map(|_| ())
}

/// Take back the Accepted + More like this points an idea Like wrote.
fn retract_idea_like_learned(config_dir: &Path, card: &UpdateCard) {
    let Some((category, _)) = reactions::card_category_tag(card) else {
        return;
    };
    let path = reactions_path(config_dir);
    let mut learned = reactions::load(&path);
    learned.retract(Outcome::Accepted, &category);
    learned.less(&category);
    if let Err(e) = reactions::save(&path, &learned) {
        eprintln!("pulse: {e}");
    }
}

pub(crate) fn find(config_dir: &Path, id: &str) -> Result<UpdateCard, String> {
    cards(config_dir)?
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| "That card is gone. The page now shows what is left.".to_string())
}

/// What a card puts in the chat: the card's own conversation, the words for
/// the box, and the card's report, which the chat's first message carries
/// unseen (see `card_report::card_carry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Seed {
    pub conversation_id: String,
    pub text: String,
    #[serde(skip)]
    pub carry: Option<String>,
}

/// A card's own chat: the same conversation every time it is opened, so
/// "check into it" means this card. It carries History's prefix, so it lists,
/// reopens and deletes like any chat. Ids are folder names, so only letters,
/// digits, `-` and `_` stay, 64 at most.
pub fn card_chat_id(id: &str) -> String {
    let clean: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let mut out = format!("{}pulse-{clean}", crate::history::PREFIX);
    out.truncate(64);
    out
}

/// Words for the box when Discuss opens a reported card's chat.
pub const DISCUSS_ASK: &str = "Tell me more about this.";

pub(crate) fn engaged(config_dir: &Path, card: &UpdateCard, now_ms: u64) -> Result<(), String> {
    react(config_dir, card, Outcome::Tapped, None, now_ms);
    if card.kind != UpdateKind::Idea {
        learn_taste(config_dir, card, Some(Reaction::Engage), None, now_ms)?;
    }
    pulse_feed::with_state(config_dir, |s| {
        s.note_engaged(now_ms);
        s.note_taste(TasteKind::Discuss, &card.title, now_ms);
    })
}

/// Discuss: the card's own chat, carrying its report. A post with no report
/// puts the post itself in the box, as before. Counts as engagement and taste.
pub fn discuss(config_dir: &Path, id: &str, now_ms: u64) -> Result<Seed, String> {
    let card = find(config_dir, id)?;
    engaged(config_dir, &card, now_ms)?;
    let carry = card_context(&card);
    let text = if carry.is_some() {
        DISCUSS_ASK.to_string()
    } else {
        nyx_core::pulse_writer::discuss_seed(&card)
    };
    Ok(Seed {
        conversation_id: crate::history::live_pulse_chat(config_dir, &card_chat_id(&card.id)),
        text,
        carry,
    })
}

/// A card's offered fix: its words in the card's own chat, with the report.
/// Nothing runs until the person sends it. Live offers open the checklist
/// dialog instead (`pulse_live::open`). Downloads tidy offers approve then
/// move via [`tidy_move`], not chat.
pub fn offer(config_dir: &Path, id: &str, index: usize, now_ms: u64) -> Result<Seed, String> {
    use nyx_core::action_mode::{action_mode, offer_shape, ActionMode};
    let card = find(config_dir, id)?;
    let offer = card
        .pulse
        .report
        .as_ref()
        .and_then(|r| r.offers.get(index))
        .ok_or("That fix is gone from the card. The page now shows what is left.")?;
    if card.source_id == nyx_core::downloads_tidy::SOURCE_ID {
        return Err(
            "That fix moves files to the Recycle Bin after you approve the list, not in chat."
                .into(),
        );
    }
    if action_mode(&offer_shape(offer)) == ActionMode::Live {
        return Err("That fix opens as a live checklist, not in chat.".into());
    }
    let prompt = offer.prompt.trim().to_string();
    if prompt.is_empty() {
        return Err("That fix is gone from the card. The page now shows what is left.".into());
    }
    engaged(config_dir, &card, now_ms)?;
    Ok(Seed {
        conversation_id: crate::history::live_pulse_chat(config_dir, &card_chat_id(&card.id)),
        text: prompt,
        carry: card_context(&card),
    })
}

/// What the page shows before a Downloads tidy move: exact names and paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TidyPreview {
    pub label: String,
    pub names: Vec<String>,
    pub paths: Vec<String>,
}

fn tidy_offer(card: &UpdateCard, index: usize) -> Result<&nyx_core::card_report::FixOffer, String> {
    if card.source_id != nyx_core::downloads_tidy::SOURCE_ID {
        return Err("That fix is not a Downloads cleanup move.".into());
    }
    card.pulse
        .report
        .as_ref()
        .and_then(|r| r.offers.get(index))
        .ok_or_else(|| {
            "That fix is gone from the card. The page now shows what is left.".to_string()
        })
}

/// Exact file list for the approve dialog. Nothing is moved.
pub fn tidy_preview(config_dir: &Path, id: &str, index: usize) -> Result<TidyPreview, String> {
    let card = find(config_dir, id)?;
    let offer = tidy_offer(&card, index)?;
    let names: Vec<String> = offer
        .steps
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if names.is_empty() {
        return Err("That fix has no files left to move.".into());
    }
    let paths: Vec<String> = offer
        .prompt
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    Ok(TidyPreview {
        label: offer.label.trim().to_string(),
        names,
        paths,
    })
}

/// After approval: move the card's listed Downloads files through
/// `pc_tidy_trash` / `trash_paths` (native Recycle Bin), not chat/shell.
pub fn tidy_move(
    config_dir: &Path,
    id: &str,
    index: usize,
    now_ms: u64,
) -> Result<crate::pc_files_run::TidyDone, String> {
    let card = find(config_dir, id)?;
    let offer = tidy_offer(&card, index)?;
    let names: Vec<String> = offer
        .steps
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if names.is_empty() {
        return Err("That fix has no files left to move.".into());
    }
    engaged(config_dir, &card, now_ms)?;
    crate::pc_files_run::tidy_trash(&names)
}

/// Remind me later, tapped: what the page shows after, and when it is back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reminded {
    pub page: Page,
    pub note: String,
}

/// The hour quiet hours start in the desktop app's `app.json`, the shell's
/// wind-down hour. `None` when quiet hours are off.
fn wind_down_hour(config_dir: &Path) -> Option<u32> {
    let raw = std::fs::read_to_string(config_dir.join("app.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let start = v.get("quietStart")?.as_str()?.trim().to_string();
    let end = v
        .get("quietEnd")
        .and_then(|e| e.as_str())
        .unwrap_or("")
        .trim();
    if start.is_empty() || start == end {
        return None;
    }
    nyx_core::organs::hm_min(&start).map(|m| m / 60)
}

/// Remind me later: the card hides until tonight before wind-down when there
/// is time, else when they next sit down (9 AM until the cabin learns it).
pub fn remind(config_dir: &Path, id: &str, day: &Day, now_ms: u64) -> Result<Reminded, String> {
    let _store = store();
    let mut cards = load_unlocked(config_dir)?;
    if !cards.iter().any(|c| c.id == id) {
        return Err("That card is gone. The page now shows what is left.".into());
    }
    let later = remind_later(&DayShape {
        now_ms,
        hour: day.hour,
        minute: day.minute,
        wind_down: wind_down_hour(config_dir),
        start: None,
    });
    if let Some(card) = cards
        .iter()
        .find(|c| c.id == id && c.kind != UpdateKind::Idea)
    {
        learn_taste(config_dir, card, Some(Reaction::Snooze), None, now_ms)?;
    }
    // A proactive card's topic waits with it, so the next look leaves it alone.
    if let Some(card) = cards.iter().find(|c| c.id == id) {
        crate::proactive::card_acted(
            config_dir,
            card,
            crate::proactive::Feedback::Later(later.at_ms),
            now_ms,
        );
    }
    if pc::snooze_card(&mut cards, id, later.at_ms) {
        save(config_dir, &cards)?;
    }
    let mut label = later.label;
    if let Some(first) = label.get(..1) {
        let lower = first.to_lowercase();
        label.replace_range(..1, &lower);
    }
    Ok(Reminded {
        page: page(config_dir, &cards, now_ms),
        note: format!("Back {label}."),
    })
}

/// The options window for a PC health card. Sessions come from the same
/// ledger the desktop app writes; nothing here changes the PC.
pub fn fix(config_dir: &Path, id: &str) -> Result<FixView, String> {
    let card = find(config_dir, id)?;
    if !nyx_core::is_pc_health_card(&card) {
        return Err("That card has no options.".into());
    }
    let ledger: nyx_core::PcHealthLedger =
        std::fs::read_to_string(config_dir.join(nyx_core::pc_health::LEDGER_FILE))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
    let settings = crate::pc_health::settings(config_dir);
    let stat = advice::card_session(&card.source_id, &ledger.history);
    let options = advice::sheet_options(stat, &ledger.history, &settings)
        .into_iter()
        // The fan fix runs in the desktop app only until the shell can run fixes.
        .filter(|o| !o.kind.is_setting() && o.kind != advice::FixKind::FansFull)
        .collect();
    let compare = if stat.is_some() {
        advice::compare_rows(stat, &ledger.history)
    } else {
        Vec::new()
    };
    Ok(FixView {
        title: card.title.trim().to_string(),
        verdict: verdict(&card),
        options,
        compare,
    })
}

/// Why this post is in the feed: the writer's line, else the interest it
/// matched, then what Pulse learned about its kind.
pub fn why(config_dir: &Path, id: &str) -> Result<String, String> {
    let card = find(config_dir, id)?;
    let learned = reactions::card_category_tag(&card).map(|(category, tag)| {
        let state = reactions::load(&reactions_path(config_dir));
        reactions::why_line(&state, &category, &tag)
    });
    let because = card
        .why
        .clone()
        .or_else(|| nyx_core::pulse::plain_why(&card).map(|w| format!("{w}.")))
        .or_else(|| {
            card.pulse
                .because
                .clone()
                .map(|b| format!("It matched your interest in {b}."))
        })
        .unwrap_or_else(|| "It came from your Pulse sources.".into());
    Ok(match learned {
        Some(line) => format!("{because} {line}"),
        None => because,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Prompt {
    pub text: String,
    /// True while the person has not written their own.
    pub is_default: bool,
    /// What the writer's last run did.
    pub note: String,
}

pub fn get_prompt(config_dir: &Path) -> Prompt {
    let state = pulse_feed::state(config_dir);
    Prompt {
        text: state.prompt_or_default().to_string(),
        is_default: state.prompt.trim().is_empty(),
        note: state.note,
    }
}

/// Save the feed prompt and owe one new post right away.
pub fn save_prompt(config_dir: &Path, text: &str) -> Result<Prompt, String> {
    pulse_feed::with_state(config_dir, |s| s.save_prompt(text))?;
    pulse_feed::wake();
    Ok(get_prompt(config_dir))
}

/// A cached gallery image as a data URL, so no page (desktop or web) ever
/// loads it from the source site. Only names the writer made are read, and
/// the type comes from the file's own bytes: a URL with no image extension
/// is cached as `.img`.
pub fn image(config_dir: &Path, name: &str) -> Result<String, String> {
    let (stem, ext) = name.split_once('.').ok_or("Not a Pulse image.")?;
    if !matches!(ext, "jpg" | "png" | "webp" | "img")
        || stem.len() != 16
        || !stem.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Not a Pulse image.".into());
    }
    let bytes = std::fs::read(pulse_feed::images_dir(config_dir).join(name))
        .map_err(|_| "That image is no longer cached.".to_string())?;
    let mime = pc::image_mime(&bytes).ok_or("Not a Pulse image.")?;
    use base64::Engine as _;
    Ok(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::{automation_done_card, idea_card};

    const NOW: u64 = 1_800_000_000_000;

    struct Dirs {
        config: PathBuf,
        _guard: nyx_agent::perm::ConfigGuard,
    }

    fn dirs(name: &str, cards: &[UpdateCard]) -> Dirs {
        let config = std::env::temp_dir().join(format!(
            "grokhub-shell-pulse-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&config);
        std::fs::create_dir_all(&config).expect("cfg");
        let guard = nyx_agent::perm::ConfigGuard::set(&config);
        std::fs::write(
            config.join(FILE),
            serde_json::to_string(cards).expect("json"),
        )
        .expect("updates.json");
        Dirs {
            config,
            _guard: guard,
        }
    }

    fn day() -> Day {
        Day {
            date: "2026-10-25".into(),
            hour: 14,
            minute: 30,
        }
    }

    /// The Pulse ledger file.
    fn memory() -> String {
        std::fs::read_to_string(ledger_path(&nyx_agent::perm::config_dir())).unwrap_or_default()
    }

    /// MEMORY.md itself.
    fn notes() -> String {
        std::fs::read_to_string(nyx_agent::global_memory_path()).unwrap_or_default()
    }

    fn sample() -> Vec<UpdateCard> {
        let mut idea = idea_card(
            "idea-src",
            "Tidy the workboard",
            "Close the done cards",
            NOW - 60_000,
        );
        idea.id = "idea-1".into();
        idea.prompt = Some("close every done card on the workboard".into());
        let mut post =
            automation_done_card("loop-1", "Board", "summarized 3 cards", NOW - 7_200_000);
        post.id = "post-1".into();
        post.citations = vec!["https://example.com/board".into()];
        vec![idea, post]
    }

    /// A crash card with a report: two fixes, the facts behind it.
    fn reported() -> UpdateCard {
        use nyx_core::card_report::{CardReport, FixOffer, OfferKind};
        let mut card = automation_done_card(
            "watch-bt",
            "Crash watch",
            "bluetoothd crashed",
            NOW - 60_000,
        );
        card.id = "crash-1".into();
        card.kind = UpdateKind::Suggestion;
        card.pulse.report = Some(CardReport {
            found: "bluetoothd crashed 4 times today".into(),
            summary: "Your Bluetooth service keeps restarting.".into(),
            details: "It stopped with a segfault each time.".into(),
            evidence: vec!["4 crash reports since 9 AM".into()],
            offers: vec![
                FixOffer {
                    label: "Find out why".into(),
                    prompt: "Read bluetoothd's crash history.".into(),
                    kind: OfferKind::Look,
                    fix_type: None,
                    steps: vec![],
                },
                FixOffer {
                    label: "Restart bluetooth".into(),
                    prompt: "Restart the bluetooth service.".into(),
                    kind: OfferKind::Chat,
                    fix_type: None,
                    steps: vec![],
                },
            ],
            ..Default::default()
        });
        card
    }

    #[test]
    fn a_reported_card_shows_its_report_chips_and_own_chat() {
        let d = dirs("reported", &[reported()]);
        let page = load(&d.config, None, NOW).expect("load");
        // A crash card is an idea row, not a feed post.
        assert!(page.feed.is_empty(), "{page:?}");
        let post = page
            .ideas
            .iter()
            .flat_map(|g| &g.ideas)
            .find(|i| i.id == "crash-1")
            .expect("idea row");
        assert_eq!(post.title, "bluetoothd crashed 4 times today");
        assert_eq!(post.summary, "Your Bluetooth service keeps restarting.");
        assert_eq!(
            post.more,
            "It stopped with a segfault each time.\n\n**What was checked**\n- 4 crash reports since 9 AM"
        );
        let chips: Vec<(&str, &str, usize, &str)> = post
            .chips
            .iter()
            .map(|c| (c.label.as_str(), c.act, c.index, c.mode))
            .collect();
        assert_eq!(
            chips,
            vec![
                ("Find out why", "offer", 0, "background"),
                ("Restart bluetooth", "offer", 1, "chat"),
                ("Ignore for now", "ignore", 0, ""),
                ("Remind me later", "remind", 0, ""),
            ]
        );

        // Discuss and the fixes open the card's own chat, carrying its report.
        let seed = discuss(&d.config, "crash-1", NOW).expect("discuss");
        assert_eq!(seed.conversation_id, "shell-pulse-crash-1");
        assert_eq!(seed.text, DISCUSS_ASK);
        let carry = seed.carry.expect("carry");
        assert!(
            carry.starts_with("Pulse card: bluetoothd crashed 4 times today"),
            "{carry}"
        );
        let fix = offer(&d.config, "crash-1", 1, NOW).expect("offer");
        assert_eq!(fix.conversation_id, "shell-pulse-crash-1");
        assert_eq!(fix.text, "Restart the bluetooth service.");
        assert_eq!(fix.carry.as_deref(), Some(carry.as_str()));
        assert_eq!(
            offer(&d.config, "crash-1", 2, NOW).map(|s| s.text),
            Err("That fix is gone from the card. The page now shows what is left.".to_string())
        );
        assert_eq!(card_chat_id("a/b:c"), "shell-pulse-abc");
        assert_eq!(card_chat_id(&"x".repeat(80)).len(), 64);
    }

    /// A Downloads tidy card's Discuss carry includes the flagged paths.
    #[test]
    fn a_tidy_card_discuss_carries_its_file_list() {
        use nyx_core::downloads_tidy::{self as dt, FileInfo, Finding, Kind};
        const MB: u64 = 1024 * 1024;
        let found = vec![
            Finding {
                file: FileInfo {
                    path: std::path::PathBuf::from("/home/user/Downloads/OldAppSetup.exe"),
                    name: "OldAppSetup.exe".into(),
                    bytes: 120 * MB,
                    modified_ms: NOW - 20 * 24 * 60 * 60 * 1000,
                },
                kind: Kind::Installer,
                why: "OldApp is already installed".into(),
            },
            Finding {
                file: FileInfo {
                    path: std::path::PathBuf::from("/home/user/Downloads/ToolInstaller.msi"),
                    name: "ToolInstaller.msi".into(),
                    bytes: 47 * MB,
                    modified_ms: NOW - 12 * 24 * 60 * 60 * 1000,
                },
                kind: Kind::Installer,
                why: "Tool is already installed".into(),
            },
        ];
        let mut card = dt::card(&found, NOW).expect("card");
        card.id = "tidy-1".into();
        let d = dirs("tidy-discuss", &[card]);
        let seed = discuss(&d.config, "tidy-1", NOW).expect("discuss");
        assert_eq!(seed.text, DISCUSS_ASK);
        let carry = seed.carry.expect("carry");
        assert!(
            carry.contains("/home/user/Downloads/OldAppSetup.exe"),
            "{carry}"
        );
        assert!(
            carry.contains("/home/user/Downloads/ToolInstaller.msi"),
            "{carry}"
        );
        assert!(
            carry.contains("Flagged by the weekly Downloads check"),
            "{carry}"
        );
        assert!(
            !carry.starts_with("Let's talk about this post"),
            "must not fall back to discuss_seed: {carry}"
        );

        let page = load(&d.config, None, NOW).expect("load");
        let chips = page
            .feed
            .iter()
            .find(|p| p.id == "tidy-1")
            .map(|p| &p.chips)
            .or_else(|| {
                page.ideas
                    .iter()
                    .flat_map(|g| &g.ideas)
                    .find(|i| i.id == "tidy-1")
                    .map(|i| &i.chips)
            })
            .expect("tidy card on page");
        let move_chip = chips
            .iter()
            .find(|c| c.act == "offer")
            .expect("move offer chip");
        assert_eq!(move_chip.mode, "tidy");
        assert_eq!(move_chip.label, "Move these 2 files to the Recycle Bin");
        assert!(
            offer(&d.config, "tidy-1", 0, NOW)
                .unwrap_err()
                .contains("approve the list"),
            "tidy offers must not dump a chat/shell prompt"
        );
        let preview = tidy_preview(&d.config, "tidy-1", 0).expect("preview");
        assert_eq!(preview.label, "Move these 2 files to the Recycle Bin");
        assert_eq!(
            preview.names,
            vec![
                "OldAppSetup.exe".to_string(),
                "ToolInstaller.msi".to_string()
            ]
        );
        assert!(
            preview
                .paths
                .iter()
                .any(|p| p.contains("/home/user/Downloads/OldAppSetup.exe")),
            "{:?}",
            preview.paths
        );
    }

    #[test]
    fn ignore_for_now_and_remind_me_later_leave_no_less_of_this() {
        let d = dirs("ignore", &[reported()]);
        std::fs::write(
            d.config.join("app.json"),
            r#"{"quietStart":"22:00","quietEnd":"07:00"}"#,
        )
        .expect("app.json");
        let before = memory();
        // 14:30 local, winds down at 10 PM: back tonight at 9:30.
        let r = remind(&d.config, "crash-1", &day(), NOW).expect("remind");
        assert_eq!(r.note, "Back tonight, 9:30 PM before you wind down.");
        let shown = |p: &Page| {
            p.ideas
                .iter()
                .flat_map(|g| &g.ideas)
                .any(|i| i.id == "crash-1")
        };
        assert!(!shown(&r.page), "{:?}", r.page);
        assert_eq!(memory(), before, "Remind me later writes no ledger line");

        let d = dirs("ignore2", &[reported()]);
        assert!(shown(&load(&d.config, None, NOW).expect("load")));
        let page = act(&d.config, "crash-1", Act::Ignore, &day(), NOW).expect("ignore");
        assert!(!shown(&page), "{page:?}");
        assert_eq!(memory(), before, "Ignore writes no ledger line");
        assert!(pulse_feed::state(&d.config).taste_events.is_empty());
        assert_eq!(
            remind(&d.config, "gone-1", &day(), NOW),
            Err("That card is gone. The page now shows what is left.".to_string())
        );
    }

    #[test]
    fn the_page_splits_feed_and_ideas_like_the_cabin() {
        let d = dirs("page", &sample());
        let page = load(&d.config, None, NOW).expect("load");
        assert_eq!(page.feed.len(), 1, "{page:?}");
        let post = &page.feed[0];
        assert_eq!(post.id, "post-1");
        assert_eq!(post.source, "Automation");
        assert_eq!(post.ago, "2h ago");
        assert_eq!(post.link, "https://example.com/board");
        assert!(!post.loved);
        assert_eq!(post.because, "", "an automation's post has no fetched why");
        assert_eq!(page.today, 1, "two hours old is today's set");
        assert_eq!(page.note, "");

        let ideas: Vec<&Idea> = page.ideas.iter().flat_map(|g| &g.ideas).collect();
        assert_eq!(ideas.len(), 1, "{page:?}");
        assert_eq!(ideas[0].id, "idea-1");
        assert!(ideas[0].title.starts_with("I can "), "{:?}", ideas[0]);
        assert_eq!(ideas[0].action, "close every done card on the workboard");
        assert!(!ideas[0].loved);
        assert_eq!(
            page.ideas[0].label, "",
            "the first three ideas lead with no header"
        );
    }

    fn rust_topic(config: &Path) {
        let mut profile = nyx_core::interests::InterestProfile::default();
        profile.add(
            "workboard",
            nyx_core::interests::InterestSource::Explicit,
            NOW,
        );
        nyx_core::interests::save(&config.join(nyx_core::interests::FILE_NAME), &profile)
            .expect("interests");
    }

    fn weight(config: &Path) -> u8 {
        nyx_core::interests::load(&config.join(nyx_core::interests::FILE_NAME))
            .find("workboard")
            .expect("topic")
            .weight
    }

    #[test]
    fn not_interested_removes_the_idea_and_lowers_its_topic() {
        let d = dirs("not-interested", &sample());
        rust_topic(&d.config);
        let before = weight(&d.config);
        let page = act(&d.config, "idea-1", Act::NotInterested, &day(), NOW).expect("act");
        assert!(page.ideas.is_empty(), "{page:?}");
        assert_eq!(weight(&d.config), before - 15);
        assert!(memory().contains("pulse: dismissed \"Tidy the workboard\" reason=not-this"));
        let state = pulse_feed::with_ideas_state(&d.config, |s| s.clone()).expect("state");
        assert_eq!(state.turned_down, vec!["Tidy the workboard"]);
    }

    #[test]
    fn more_like_this_keeps_the_idea_and_is_kept_for_the_next_run() {
        let d = dirs("more-like", &sample());
        rust_topic(&d.config);
        let before = weight(&d.config);
        let page = act(&d.config, "idea-1", Act::MoreLike, &day(), NOW).expect("act");
        let ideas: Vec<&Idea> = page.ideas.iter().flat_map(|g| &g.ideas).collect();
        assert_eq!(ideas.len(), 1, "{page:?}");
        assert!(ideas[0].loved, "{page:?}");
        assert_eq!(weight(&d.config), before + 12);
        let state = pulse_feed::with_ideas_state(&d.config, |s| s.clone()).expect("state");
        assert_eq!(state.more_like, vec!["Tidy the workboard"]);
        let acts: Vec<Act> = ["\"moreLike\"", "\"notInterested\"", "\"accept\""]
            .iter()
            .map(|raw| serde_json::from_str(raw).expect("act"))
            .collect();
        assert_eq!(acts, vec![Act::MoreLike, Act::NotInterested, Act::Accept]);
        // A second Like while it is already loved sends no second signal.
        act(&d.config, "idea-1", Act::MoreLike, &day(), NOW + 1).expect("again");
        assert_eq!(weight(&d.config), before + 12);
        let state = pulse_feed::with_ideas_state(&d.config, |s| s.clone()).expect("state");
        assert_eq!(state.more_like, vec!["Tidy the workboard"]);
        assert_eq!(memory().matches("reason=liked").count(), 1, "{}", memory());
    }

    #[test]
    fn unlove_on_an_idea_takes_the_heart_and_its_taste_signal_back() {
        let d = dirs("idea-unlove", &sample());
        rust_topic(&d.config);
        let before = weight(&d.config);
        act(&d.config, "idea-1", Act::MoreLike, &day(), NOW).expect("like");
        assert_eq!(
            reactions::load(&d.config.join(reactions::FILE_NAME)).score("automations ideas"),
            5
        );
        let before_ledger = memory();
        let page = act(&d.config, "idea-1", Act::Unlove, &day(), NOW + 1).expect("unlove");
        let ideas: Vec<&Idea> = page.ideas.iter().flat_map(|g| &g.ideas).collect();
        assert_eq!(ideas.len(), 1, "{page:?}");
        assert!(!ideas[0].loved, "{page:?}");
        assert_eq!(weight(&d.config), before);
        let state = pulse_feed::with_ideas_state(&d.config, |s| s.clone()).expect("state");
        assert!(state.more_like.is_empty(), "{state:?}");
        assert_eq!(
            reactions::load(&d.config.join(reactions::FILE_NAME)).score("automations ideas"),
            0
        );
        assert_eq!(memory(), before_ledger, "Unlove writes no ledger line");
        // Already unliked: nothing changes.
        let again = act(&d.config, "idea-1", Act::Unlove, &day(), NOW + 2).expect("again");
        assert_eq!(again, page);
        assert_eq!(weight(&d.config), before);
        // A Like after unlike sends the signal once more.
        let page = act(&d.config, "idea-1", Act::MoreLike, &day(), NOW + 3).expect("relike");
        let ideas: Vec<&Idea> = page.ideas.iter().flat_map(|g| &g.ideas).collect();
        assert!(ideas[0].loved);
        assert_eq!(weight(&d.config), before + 12);
        assert_eq!(
            pulse_feed::with_ideas_state(&d.config, |s| s.more_like.clone()).expect("state"),
            vec!["Tidy the workboard"]
        );
        assert_eq!(
            reactions::load(&d.config.join(reactions::FILE_NAME)).score("automations ideas"),
            5
        );
        assert_eq!(memory().matches("reason=liked").count(), 2, "{}", memory());
    }

    #[test]
    fn a_liked_idea_stays_loved_after_the_page_is_read_again() {
        let d = dirs("idea-loved-persist", &sample());
        act(&d.config, "idea-1", Act::MoreLike, &day(), NOW).expect("like");
        let page = load(&d.config, None, NOW + 1).expect("reload");
        let ideas: Vec<&Idea> = page.ideas.iter().flat_map(|g| &g.ideas).collect();
        assert_eq!(ideas.len(), 1, "{page:?}");
        assert!(ideas[0].loved, "{page:?}");
        assert_eq!(ideas[0].id, "idea-1");
    }

    #[test]
    fn acts_teach_pulse_and_why_says_what_it_learned() {
        let d = dirs("learn", &sample());
        act(&d.config, "idea-1", Act::MoreLike, &day(), NOW).expect("more");
        let learned = reactions::load(&d.config.join(reactions::FILE_NAME));
        // Accepted (+2) and More like this (+3).
        assert_eq!(learned.score("automations ideas"), 5, "{learned:?}");
        assert_eq!(
            why(&d.config, "idea-1").expect("why"),
            "It came from your Pulse sources. From Pulse ideas. You've liked ideas about automations before, so they rank higher."
        );
        act(&d.config, "idea-1", Act::Snooze, &day(), NOW).expect("snooze");
        let learned = reactions::load(&d.config.join(reactions::FILE_NAME));
        assert_eq!(learned.score("automations ideas"), 4);
        // A post Pulse has no category for leaves nothing behind.
        act(&d.config, "post-1", Act::Love, &day(), NOW).expect("love");
        let learned = reactions::load(&d.config.join(reactions::FILE_NAME));
        assert_eq!(learned.log.len(), 2);
    }

    #[test]
    fn not_this_writes_the_ledger_and_takes_the_idea_away() {
        let d = dirs("not", &sample());
        let page = act(&d.config, "idea-1", Act::NotThis, &day(), NOW).expect("act");
        assert!(page.ideas.is_empty(), "{page:?}");
        assert_eq!(
            memory(),
            "- [2026-10-25] pulse: dismissed \"Tidy the workboard\" reason=not-this\n"
        );
        let saved = std::fs::read_to_string(d.config.join(FILE)).expect("read");
        assert!(!saved.contains("idea-1"), "{saved}");
        assert!(saved.contains("post-1"), "{saved}");
    }

    #[test]
    fn the_ledger_note_lands_in_the_folder_it_was_handed() {
        let d = dirs("handed", &sample());
        let other = d.config.with_extension("other");
        std::fs::create_dir_all(&other).expect("other");
        let config = d.config.clone();
        std::thread::spawn(move || {
            // A worker thread whose own pinned folder is another one.
            let _elsewhere = nyx_agent::perm::ConfigGuard::set(&other);
            act(&config, "idea-1", Act::Accept, &day(), NOW).expect("accept");
            assert!(!other.join("memory").join(pc::LEDGER_FILE).exists());
            let _ = std::fs::remove_dir_all(&other);
        })
        .join()
        .expect("worker");
        assert_eq!(
            std::fs::read_to_string(d.config.join("memory").join(pc::LEDGER_FILE)).expect("ledger"),
            "- [2026-10-25] pulse: accepted \"Tidy the workboard\" reason=accepted\n"
        );
    }

    #[test]
    fn a_refused_ledger_note_leaves_taste_learning_and_the_card_alone() {
        let d = dirs("refused", &sample());
        let path = ledger_path(&d.config);
        std::fs::create_dir_all(path.parent().expect("dir")).expect("mkdir");
        std::fs::write(&path, vec![b'-'; NOTES_CAP as usize + 1]).expect("big ledger");
        let err = act(&d.config, "idea-1", Act::NotThis, &day(), NOW).expect_err("refused");
        assert_eq!(
            err,
            "The Pulse ledger is too large to add to. Nothing was changed."
        );
        assert!(
            !reactions_path(&d.config).exists(),
            "a refused note must not score the card"
        );
        let saved = std::fs::read_to_string(d.config.join(FILE)).expect("read");
        assert!(saved.contains("idea-1"), "{saved}");
    }

    #[test]
    fn save_onto_a_damaged_saved_file_is_refused_and_leaves_it_be() {
        let mut find =
            automation_done_card("src", "Rust 1.99 released", "Faster builds.", NOW - 60_000);
        find.id = "find-1".into();
        find.source_id = "source:rss:rust".into();
        find.citations = vec!["https://blog.rust-lang.org/1.99".into()];
        let d = dirs("saved-damaged", &[find]);
        let path = saved_path(&d.config);
        std::fs::create_dir_all(path.parent().expect("dir")).expect("mkdir");
        let damaged = b"[{\"title\":\"Old find\",\"url\":\"https://a.test/old\"";
        std::fs::write(&path, damaged).expect("damaged file");

        let err = act(&d.config, "find-1", Act::Save, &day(), NOW).expect_err("refused");
        assert!(err.contains("saved-finds.json is damaged"), "{err}");
        assert_eq!(std::fs::read(&path).expect("original"), damaged.to_vec());
        let page = load(&d.config, None, NOW).expect("load");
        assert!(
            !page.feed[0].loved,
            "a refused Save doesn't count as a Like"
        );
        assert_eq!(saved(&d.config).expect_err("page shows the error"), err);
        let refused = unsave(&d.config, "https://a.test/old").expect_err("refused");
        assert_eq!(refused, err);
        assert_eq!(std::fs::read(&path).expect("original"), damaged.to_vec());
    }

    #[test]
    fn save_puts_a_source_post_on_the_saved_page_apart_from_the_feed() {
        let mut find =
            automation_done_card("src", "Rust 1.99 released", "Faster builds.", NOW - 60_000);
        find.id = "find-1".into();
        find.source_id = "source:rss:rust".into();
        find.citations = vec!["https://blog.rust-lang.org/1.99".into()];
        let d = dirs("saved", &[find]);
        let page = load(&d.config, None, NOW).expect("load");
        assert!(page.feed[0].save && !page.feed[0].saved);
        let page = act(&d.config, "find-1", Act::Save, &day(), NOW).expect("save");
        assert!(page.feed[0].saved && page.feed[0].loved, "{page:?}");
        let list = saved(&d.config).expect("saved");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Rust 1.99 released");
        // Feed delete never touches the Saved page.
        act(&d.config, "find-1", Act::Delete, &day(), NOW).expect("delete");
        assert_eq!(saved(&d.config).expect("saved").len(), 1);
        // Remove from saved is its one way out.
        let left = unsave(&d.config, "https://blog.rust-lang.org/1.99").expect("unsave");
        assert!(left.is_empty());
        assert!(saved(&d.config).expect("saved").is_empty());
        let restored = restore_saved(&d.config, "https://blog.rust-lang.org/1.99").expect("undo");
        assert_eq!(restored, list);
        assert_eq!(saved(&d.config).expect("saved after undo"), list);
        // A post with no source link offers no Save.
        let d = dirs("saved-none", &sample());
        let page = load(&d.config, None, NOW).expect("load");
        assert!(page.feed.iter().all(|p| !p.save));
    }

    #[test]
    fn saved_page_outlives_feed_cleanup_and_keeps_more_than_two_hundred() {
        let mut find =
            automation_done_card("src", "Rust 1.99 released", "Faster builds.", NOW - 60_000);
        find.id = "find-1".into();
        find.source_id = "source:rss:rust".into();
        find.citations = vec!["https://blog.rust-lang.org/1.99".into()];
        let d = dirs("saved-cleanup", &[find]);
        act(&d.config, "find-1", Act::Save, &day(), NOW).expect("save");
        assert_eq!(saved(&d.config).expect("saved").len(), 1);

        // The feed is cleaned out entirely (expiry, archive, delete all end
        // here): the Saved page keeps its card.
        std::fs::write(d.config.join(FILE), "[]").expect("empty feed");
        let page = load(&d.config, None, NOW + 30 * 86_400_000).expect("load");
        assert!(page.feed.is_empty());
        let list = saved(&d.config).expect("saved");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].url, "https://blog.rust-lang.org/1.99");
        assert_eq!(list[0].title, "Rust 1.99 released");

        // No cap: 250 more saves are all kept.
        let path = saved_path(&d.config);
        let mut all = ps::load_saved(&path).expect("read");
        for i in 0..250u64 {
            assert!(ps::save_find(
                &mut all,
                SavedFind {
                    title: format!("Find {i}"),
                    url: format!("https://a.test/{i}"),
                    source_name: "Example Feed".into(),
                    summary: String::new(),
                    because: None,
                    saved_ms: NOW + i,
                },
            ));
        }
        ps::save_saved(&path, &all).expect("write");
        assert_eq!(saved(&d.config).expect("saved").len(), 251);

        // Remove from saved takes out exactly that card.
        let left = unsave(&d.config, "https://a.test/7").expect("unsave");
        assert_eq!(left.len(), 250);
        assert!(left.iter().all(|f| f.url != "https://a.test/7"));
        assert!(left.iter().any(|f| f.url == "https://a.test/6"));
        assert!(left.iter().any(|f| f.url == "https://a.test/8"));
        assert!(left
            .iter()
            .any(|f| f.url == "https://blog.rust-lang.org/1.99"));
        assert_eq!(saved(&d.config).expect("saved").len(), 250);
        // Removing a link that is not saved changes nothing.
        assert_eq!(
            unsave(&d.config, "https://a.test/7").expect("again").len(),
            250
        );
    }

    #[test]
    fn dismiss_like_and_snooze_change_the_post() {
        let d = dirs("post", &sample());
        let loved = act(&d.config, "post-1", Act::Love, &day(), NOW).expect("love");
        assert!(loved.feed[0].loved);
        let learned = reactions::load(&reactions_path(&d.config));
        // A retry adds neither another ledger line nor another ranking vote.
        act(&d.config, "post-1", Act::Love, &day(), NOW).expect("love again");
        assert_eq!(reactions::load(&reactions_path(&d.config)), learned);
        assert_eq!(
            memory(),
            "- [2026-10-25] pulse: liked \"Board\" reason=liked\n"
        );

        let snoozed = act(&d.config, "post-1", Act::Snooze, &day(), NOW).expect("snooze");
        assert!(snoozed.feed.is_empty(), "{snoozed:?}");
        // Back the next morning at nine.
        let tomorrow = pc::snooze_until(NOW, 14, 30);
        assert_eq!(load(&d.config, None, tomorrow).expect("load").feed.len(), 1);

        let gone = act(&d.config, "post-1", Act::Dismiss, &day(), tomorrow).expect("dismiss");
        assert!(gone.feed.is_empty());
        // Housekeeping one-off: Dismiss records no Delete taste (and no ledger).
        // Compare on LF: Windows checkouts may leave CRLF in the ledger.
        let mem = memory().replace("\r\n", "\n");
        assert!(mem.ends_with("reason=liked\n"), "{mem:?}");
        let taste = card_taste::load(&d.config);
        let kinds: Vec<Reaction> = taste.events.iter().map(|e| e.reaction).collect();
        assert_eq!(
            kinds,
            [Reaction::Like, Reaction::Snooze],
            "none from housekeeping Dismiss"
        );
        assert_eq!(
            act(&d.config, "nope", Act::Dismiss, &day(), NOW),
            Err("That card is gone. The page now shows what is left.".to_string())
        );
    }

    #[test]
    fn like_and_dislike_train_card_taste_and_dismiss_does_not() {
        let d = dirs("taste", &sample());
        act(&d.config, "post-1", Act::Love, &day(), NOW).expect("like");
        let taste = card_taste::load(&d.config);
        assert_eq!(taste.events.len(), 1);
        assert_eq!(taste.events[0].reaction, Reaction::Like);
        act(&d.config, "post-1", Act::Unlove, &day(), NOW).expect("unlike");
        assert!(
            card_taste::load(&d.config).events.is_empty(),
            "Like taken back"
        );
        let page = act(&d.config, "post-1", Act::Dislike, &day(), NOW).expect("dislike");
        assert!(page.feed.is_empty(), "Not interested takes it off the page");
        let taste = card_taste::load(&d.config);
        assert_eq!(taste.events.len(), 1);
        assert_eq!(taste.events[0].reaction, Reaction::Dislike);
        assert!(!taste.events[0].traits.is_empty());
    }

    #[test]
    fn each_post_says_whether_its_row_offers_snooze_and_delete() {
        // A finished run is a one-off: Delete only.
        let d = dirs("offers", &sample());
        let page = load(&d.config, None, NOW).expect("load");
        let post = &page.feed[0];
        assert!(post.delete && !post.snooze, "{post:?}");
        // A schedule gets Snooze only; an unclear digest gets both.
        let mut remind = sample();
        remind[1].kind = UpdateKind::ScheduleCreated;
        let d = dirs("offers-remind", &remind);
        let post = &load(&d.config, None, NOW).expect("load").feed[0];
        assert!(post.snooze && !post.delete, "{post:?}");
        let mut plain = sample();
        plain[1].kind = UpdateKind::Digest;
        let d = dirs("offers-plain", &plain);
        let post = &load(&d.config, None, NOW).expect("load").feed[0];
        assert!(post.snooze && post.delete, "{post:?}");
    }

    /// Standing rule: Pulse Dismiss (×) clears the card and writes nothing to
    /// reactions.json or learn::hub. Only Not this / dislike / Less train.
    #[test]
    fn pulse_dismiss_writes_nothing_to_reactions_or_learn_hub() {
        let d = dirs("dismiss-neutral", &sample());
        let learn = d.config.join("learn");
        std::fs::create_dir_all(&learn).expect("learn");
        let beliefs = learn.join("beliefs.json");
        let signals = learn.join("signals.jsonl");
        // Fresh config: no prior reactions or learn files.
        assert!(!reactions_path(&d.config).exists());
        assert!(!beliefs.exists());
        assert!(!signals.exists());

        let page = act(&d.config, "post-1", Act::Dismiss, &day(), NOW).expect("dismiss");
        assert!(page.feed.is_empty(), "{page:?}");
        assert!(
            !reactions_path(&d.config).exists(),
            "Dismiss × must not create reactions.json"
        );
        assert!(!beliefs.exists(), "Dismiss × must not write learn beliefs");
        assert!(!signals.exists(), "Dismiss × must not append learn signals");
        // Explicit Not this does train reactions.
        let d2 = dirs("not-this-trains", &sample());
        act(&d2.config, "idea-1", Act::NotInterested, &day(), NOW).expect("not interested");
        assert!(
            reactions_path(&d2.config).exists(),
            "Not interested must write reactions.json"
        );
    }

    #[test]
    fn open_snooze_and_dismiss_feed_card_taste_lightly() {
        let mut cards = sample();
        cards[1].kind = UpdateKind::Suggestion;
        let d = dirs("signals", &cards);
        act(&d.config, "post-1", Act::Opened, &day(), NOW).expect("opened");
        act(&d.config, "post-1", Act::Snooze, &day(), NOW).expect("snooze");
        let kinds: Vec<Reaction> = card_taste::load(&d.config)
            .events
            .iter()
            .map(|e| e.reaction)
            .collect();
        assert_eq!(kinds, [Reaction::Engage, Reaction::Snooze]);
        // Dismiss is zero-penalty: removes fresh cards and ideas without taste or negative learning.
        let d = dirs("signals-dismiss", &cards);
        let page = act(&d.config, "post-1", Act::Dismiss, &day(), NOW).expect("dismiss");
        assert!(page.feed.is_empty(), "{page:?}");
        assert!(
            card_taste::load(&d.config).events.is_empty(),
            "Dismiss must not record negative card taste"
        );
        let page = act(&d.config, "idea-1", Act::Dismiss, &day(), NOW).expect("dismiss idea");
        assert!(page.ideas.is_empty(), "{page:?}");
        assert!(
            card_taste::load(&d.config).events.is_empty(),
            "Idea Dismiss must not record negative card taste"
        );
        assert!(
            !d.config.join("proactive-budget.json").exists(),
            "Dismiss must not alter proactive budget"
        );
        // Delete still records Reaction::Delete on fresh cards.
        let d = dirs("signals-delete", &cards);
        act(&d.config, "post-1", Act::Delete, &day(), NOW).expect("delete");
        assert_eq!(
            card_taste::load(&d.config).events[0].reaction,
            Reaction::Delete
        );
        // A finished run dismissed is housekeeping: nothing learned.
        let d = dirs("signals-housekeeping", &sample());
        act(&d.config, "post-1", Act::Dismiss, &day(), NOW).expect("dismiss");
        assert!(card_taste::load(&d.config).events.is_empty());
    }

    #[test]
    fn not_interested_on_an_idea_is_the_one_dislike_for_card_taste() {
        let d = dirs("idea-dislike", &sample());
        act(&d.config, "idea-1", Act::NotInterested, &day(), NOW).expect("not interested");
        let taste = card_taste::load(&d.config);
        assert_eq!(taste.events.len(), 1);
        assert_eq!(taste.events[0].reaction, Reaction::Dislike);
    }

    #[test]
    fn accept_notes_the_idea_and_keeps_it() {
        let d = dirs("accept", &sample());
        let page = act(&d.config, "idea-1", Act::Accept, &day(), NOW).expect("accept");
        assert_eq!(page.ideas.iter().map(|g| g.ideas.len()).sum::<usize>(), 1);
        assert_eq!(
            memory(),
            "- [2026-10-25] pulse: accepted \"Tidy the workboard\" reason=accepted\n"
        );
    }

    #[test]
    fn a_secret_in_a_title_never_reaches_the_notes() {
        let mut cards = sample();
        cards[1].title = "Rotated sk-abcdefghijklmnopqrstuv".into();
        let d = dirs("secret", &cards);
        std::fs::create_dir_all(nyx_agent::global_memory_path().parent().unwrap())
            .expect("memory dir");
        std::fs::write(
            nyx_agent::global_memory_path(),
            "- earlier note\n- [2026-10-24] pulse: liked \"Old board\" reason=liked\n",
        )
        .expect("seed");
        let page = act(&d.config, "post-1", Act::Dismiss, &day(), NOW).expect("dismiss");
        assert!(page.feed.is_empty(), "{page:?}");
        assert_eq!(memory(), "");

        act(&d.config, "idea-1", Act::Accept, &day(), NOW).expect("accept");
        assert_eq!(
            memory(),
            "- [2026-10-25] pulse: accepted \"Tidy the workboard\" reason=accepted\n"
        );
        assert_eq!(
            notes(),
            "- earlier note\n- [2026-10-24] pulse: liked \"Old board\" reason=liked\n",
            "the shell never rewrites MEMORY.md"
        );
        let titles: Vec<String> = ledger(&d.config).into_iter().map(|e| e.title).collect();
        assert_eq!(
            titles,
            ["Old board", "Tidy the workboard"],
            "a line still in MEMORY.md reads in front"
        );
        let dir = nyx_agent::global_memory_path()
            .parent()
            .unwrap()
            .to_path_buf();
        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            vec!["MEMORY.md".to_string(), pc::LEDGER_FILE.to_string()],
            "no temp file is left"
        );
    }

    #[test]
    fn a_post_says_whether_it_is_an_active_weather_alert() {
        use nyx_core::pulse_weather::{Alert, AlertKind, alert_card};
        const DAY_MS: u64 = 24 * 60 * 60 * 1000;
        let alert = |id: &str, headline: &str, expires_ms: u64| Alert {
            id: id.into(),
            event: "Winter Storm Warning".into(),
            headline: headline.into(),
            severity: "Severe".into(),
            effective_ms: None,
            expires_ms: Some(expires_ms),
            summary: String::new(),
            details: String::new(),
            url: String::new(),
            kind: AlertKind::Warning,
        };
        // Posted two days ago and still in force for another hour.
        let mut active = alert_card(
            &alert("urn:oid:active", "Storm still in force", NOW + 3_600_000),
            NOW - 2 * DAY_MS,
            0,
            false,
        );
        active.id = "alert-active".into();
        // Posted this morning and already over, but not yet retired.
        let mut expired = alert_card(
            &alert("urn:oid:expired", "Storm that has passed", NOW - 60_000),
            NOW - 3_600_000,
            0,
            false,
        );
        expired.id = "alert-expired".into();
        let mut news = automation_done_card("loop-1", "Board", "summarized 3 cards", NOW - 60_000);
        news.id = "news".into();

        let d = dirs("alert-active", &[active, expired, news]);
        let page = load(&d.config, None, NOW).expect("load");
        assert_eq!(page.feed[0].id, "alert-active", "the active alert leads");
        // Ranking orders the rest; read each post by its id.
        let mut flags: Vec<(&str, &str, bool)> = page
            .feed
            .iter()
            .map(|p| {
                (
                    p.id.as_str(),
                    p.weather_kind.as_str(),
                    p.weather_alert_active,
                )
            })
            .collect();
        flags.sort();
        assert_eq!(
            flags,
            vec![
                ("alert-active", "alert", true),
                ("alert-expired", "alert", false),
                ("news", "", false),
            ],
            "only the alert still in force is marked"
        );

        let json = serde_json::to_value(&page).expect("json");
        let sent: std::collections::BTreeMap<&str, &serde_json::Value> = json["feed"]
            .as_array()
            .expect("feed")
            .iter()
            .map(|p| (p["id"].as_str().expect("id"), &p["weatherAlertActive"]))
            .collect();
        assert_eq!(sent["alert-active"], &serde_json::Value::Bool(true));
        assert_eq!(sent["alert-expired"], &serde_json::Value::Bool(false));
        assert_eq!(sent["news"], &serde_json::Value::Bool(false));
        // Stored timestamps go out unchanged, in Unix milliseconds.
        assert_eq!(json["feed"][0]["createdAt"], NOW - 2 * DAY_MS);
    }

    #[test]
    fn no_feed_file_is_an_empty_page() {
        let d = dirs("empty", &[]);
        std::fs::remove_file(d.config.join(FILE)).expect("rm");
        assert_eq!(
            load(&d.config, None, NOW),
            Ok(Page {
                feed: Vec::new(),
                today: 0,
                ideas: Vec::new(),
                note: String::new(),
                weather_note: nyx_core::pulse_weather::UNSET_NOTE.to_string(),
                areas: Vec::new(),
                variety: "balanced".into(),
            })
        );
    }

    #[test]
    fn love_and_discuss_feed_the_taste_summary_and_delete_does_not() {
        let d = dirs("taste", &sample());
        let page = act(&d.config, "post-1", Act::Love, &day(), NOW).expect("love");
        assert!(page.feed[0].loved);
        let seed = discuss(&d.config, "post-1", NOW + 1).expect("discuss");
        assert_eq!(seed.conversation_id, "shell-pulse-post-1");
        assert_eq!(seed.carry, None);
        assert_eq!(
            seed.text,
            "Let's talk about this post from my Pulse feed.\n\n**Board**\nsummarized 3 cards\n\nSource: https://example.com/board\n"
        );
        let state = pulse_feed::state(&d.config);
        let kinds: Vec<(TasteKind, &str)> = state
            .taste_events
            .iter()
            .map(|e| (e.kind, e.text.as_str()))
            .collect();
        assert_eq!(
            kinds,
            vec![(TasteKind::Love, "Board"), (TasteKind::Discuss, "Board")]
        );
        assert_eq!(state.last_engaged_ms, NOW + 1);

        let before = memory();
        let page = act(&d.config, "post-1", Act::Delete, &day(), NOW + 2).expect("delete");
        assert!(page.feed.is_empty(), "{page:?}");
        assert_eq!(memory(), before, "Delete writes no ledger line");
        assert_eq!(pulse_feed::state(&d.config).taste_events.len(), 2);
        let saved = std::fs::read_to_string(d.config.join(FILE)).expect("read");
        assert!(!saved.contains("post-1"), "{saved}");
        assert_eq!(
            discuss(&d.config, "post-1", NOW).map(|s| s.text),
            Err("That card is gone. The page now shows what is left.".to_string())
        );
    }

    #[test]
    fn unlike_retracts_its_unclaimed_search_but_not_another_cards_contribution() {
        let mut cards = sample();
        let post = cards.iter_mut().find(|card| card.id == "post-1").unwrap();
        post.source_id = "pulse:writer:unlike-search".into();
        post.pulse.because = Some("Rust".into());
        let d = dirs("unlike-search", &cards);
        let path = d.config.join(ps::CACHE_FILE);
        act(&d.config, "post-1", Act::Love, &day(), NOW).expect("love");
        let queued = ps::load_cache(&path);
        assert_eq!(queued.related[0].cards[0].card_id, "post-1");
        let query = queued.related[0].query.clone();
        pulse_feed::update_source_cache(&path, |cache| {
            cache.queue_related_for_card("other-post", &query, Some("another anchor"));
            ((), true)
        })
        .unwrap();
        act(&d.config, "post-1", Act::Unlove, &day(), NOW + 1).expect("unlike");
        let queued = ps::load_cache(&path);
        assert_eq!(queued.related.len(), 1);
        assert_eq!(queued.related[0].cards.len(), 1);
        assert_eq!(queued.related[0].cards[0].card_id, "other-post");
        assert_eq!(
            queued.related[0].topics().collect::<Vec<_>>(),
            [Some("another anchor")]
        );
    }

    #[test]
    fn love_pressed_again_takes_the_heart_and_its_taste_line_away() {
        let d = dirs("unlove", &sample());
        let page = act(&d.config, "post-1", Act::Love, &day(), NOW).expect("love");
        assert!(page.feed[0].loved);
        let before = memory();
        let page = act(&d.config, "post-1", Act::Unlove, &day(), NOW + 1).expect("unlove");
        assert!(!page.feed[0].loved);
        assert_eq!(memory(), before, "Unlove writes no ledger line");
        assert!(pulse_feed::state(&d.config).taste_events.is_empty());
        // Pressed on a post that isn't loved, nothing changes.
        let again = act(&d.config, "post-1", Act::Unlove, &day(), NOW + 2).expect("again");
        assert_eq!(again, page);
    }

    #[test]
    fn not_this_on_a_post_tells_the_writer_less_of_this_and_an_idea_does_not() {
        let d = dirs("less", &sample());
        act(&d.config, "idea-1", Act::NotThis, &day(), NOW).expect("idea");
        assert!(pulse_feed::state(&d.config).taste_events.is_empty());
        act(&d.config, "post-1", Act::NotThis, &day(), NOW + 1).expect("post");
        let state = pulse_feed::state(&d.config);
        let kinds: Vec<(TasteKind, &str)> = state
            .taste_events
            .iter()
            .map(|e| (e.kind, e.text.as_str()))
            .collect();
        assert_eq!(kinds, vec![(TasteKind::Less, "Board")]);
        assert!(state.taste_stale());
    }

    #[test]
    fn opening_pulse_counts_as_engagement_and_sets_the_clock() {
        let d = dirs("open", &sample());
        let noon = NOW - NOW % 86_400_000 + 12 * 3_600_000;
        load(&d.config, Some(&day()), noon).expect("load");
        let state = pulse_feed::state(&d.config);
        assert_eq!(state.last_engaged_ms, noon);
        // The page said 14:30 at 12:00 UTC.
        assert_eq!(state.utc_offset_min, Some(150));
    }

    #[test]
    fn the_prompt_saves_once_and_owes_one_post() {
        let d = dirs("prompt", &[]);
        let first = get_prompt(&d.config);
        assert!(first.is_default);
        assert_eq!(first.text, pc::DEFAULT_FEED_INSTRUCTIONS);
        let saved = save_prompt(&d.config, "  Only Rust news.  ").expect("save");
        assert_eq!(
            saved,
            Prompt {
                text: "Only Rust news.".into(),
                is_default: false,
                note: String::new()
            }
        );
        let state = pulse_feed::state(&d.config);
        assert!(state.queued);
    }

    #[test]
    fn why_prefers_the_writers_line() {
        let mut cards = sample();
        cards[1].why = Some("You run this board every day.".into());
        let d = dirs("why", &cards);
        assert_eq!(
            why(&d.config, "post-1"),
            Ok("You run this board every day.".to_string())
        );
        // An automation post keeps its own line.
        let d = dirs("why-run", &sample());
        assert_eq!(
            why(&d.config, "post-1"),
            Ok("Your automation “Board” finished.".to_string())
        );
        // A source post with neither line names the interest it matched.
        let mut cards = sample();
        cards[1].why = None;
        cards[1].pulse.because = Some("rust".into());
        let d = dirs("why-source", &cards);
        assert_eq!(
            why(&d.config, "post-1"),
            Ok("It matched your interest in rust.".to_string())
        );
    }

    #[test]
    fn images_are_read_from_the_cache_by_their_own_names_only() {
        let mut cards = sample();
        let url = "https://example.com/hero.jpg";
        cards[1].pulse.image_urls = vec![url.into(), "https://example.com/missing.png".into()];
        let d = dirs("images", &cards);
        let name = pc::image_cache_name(url);
        let dir = pulse_feed::images_dir(&d.config);
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join(&name), [0xFF, 0xD8, 0xFF]).expect("img");
        let page = load(&d.config, None, NOW).expect("load");
        assert_eq!(page.feed[0].images, vec![name.clone()], "only cached ones");
        assert_eq!(
            image(&d.config, &name),
            Ok("data:image/jpeg;base64,/9j/".to_string())
        );
        assert!(image(&d.config, "../updates.json").is_err());
        assert!(image(&d.config, "0123456789abcdef.svg").is_err());
    }

    #[test]
    fn an_img_file_serves_by_its_bytes() {
        let d = dirs("images-img", &[]);
        let dir = pulse_feed::images_dir(&d.config);
        std::fs::create_dir_all(&dir).expect("dir");
        let png = [0x89, b'P', b'N', b'G'];
        std::fs::write(dir.join("0123456789abcdef.img"), png).expect("img");
        std::fs::write(dir.join("fedcba9876543210.jpg"), png).expect("jpg");
        std::fs::write(dir.join("1111111111111111.img"), b"<html>").expect("html");
        assert_eq!(
            image(&d.config, "0123456789abcdef.img"),
            Ok("data:image/png;base64,iVBORw==".to_string())
        );
        assert_eq!(
            image(&d.config, "fedcba9876543210.jpg"),
            Ok("data:image/png;base64,iVBORw==".to_string())
        );
        assert_eq!(
            image(&d.config, "1111111111111111.img"),
            Err("Not a Pulse image.".to_string())
        );
    }

    /// A PC health card reads its verdict on the Ideas row and opens an
    /// options window from the desktop app's session ledger. The window
    /// leaves out the settings rows, which only the desktop app changes.
    #[test]
    fn a_pc_health_card_shows_its_verdict_and_opens_its_options() {
        let at = NOW - 60_000;
        let mut card = nyx_core::suggestion_card(
            &format!("pchealth:hades:{at}"),
            "PC health after Hades",
            "Max GPU 88°C.",
            at,
        );
        card.pulse.verdict = Some(nyx_core::pulse::PulseVerdict {
            tone: pc::VerdictTone::Watch,
            line: "Warmer than usual: GPU peaked at 88°C.".into(),
        });
        let d = dirs("pchealth", &[card.clone()]);
        let stat = |ms: u64, gpu: u8| advice::SessionStat {
            at_ms: ms,
            game: "hades".into(),
            label: "Hades".into(),
            mins: 40,
            max_gpu_c: Some(gpu),
            max_cpu_c: Some(70),
            avg_gpu_pct: Some(90),
            bound: "gpu".into(),
            ..Default::default()
        };
        let ledger = nyx_core::PcHealthLedger {
            history: vec![stat(at - 3_600_000, 78), stat(at, 88)],
            ..Default::default()
        };
        std::fs::write(
            d.config.join(nyx_core::pc_health::LEDGER_FILE),
            serde_json::to_string(&ledger).expect("json"),
        )
        .expect("ledger");

        let page = load(&d.config, None, NOW).expect("load");
        let idea = page
            .ideas
            .iter()
            .flat_map(|g| &g.ideas)
            .find(|i| i.id == card.id)
            .expect("the card is an Ideas row");
        assert_eq!(idea.fix, "Fix it");
        assert_eq!(idea.verdict.as_ref().map(|v| v.tone), Some("watch"));

        let view = fix(&d.config, &card.id).expect("fix");
        let kinds: Vec<advice::FixKind> = view.options.iter().map(|o| o.kind).collect();
        assert!(kinds.contains(&advice::FixKind::Compare), "{kinds:?}");
        assert!(kinds.contains(&advice::FixKind::FpsCap), "{kinds:?}");
        assert!(kinds.contains(&advice::FixKind::Ask), "{kinds:?}");
        assert!(!kinds.iter().any(|k| k.is_setting()), "{kinds:?}");
        assert_eq!(view.compare.len(), 2);
        assert_eq!(view.compare[0].session, "This one");
        assert_eq!(view.compare[0].gpu_peak, "88°C");

        let other = &sample()[1];
        let d2 = dirs("pchealth-other", &sample());
        assert!(
            fix(&d2.config, &other.id).is_err(),
            "only PC health cards have options"
        );
    }

    #[test]
    fn dwell_is_once_per_card_per_day() {
        let d = dirs("dwell-once", &sample());
        let before = memory();
        let page = act(&d.config, "post-1", Act::Dwell, &day(), NOW).expect("dwell");
        assert!(
            page.feed.iter().any(|p| p.id == "post-1"),
            "dwell leaves the post on the page"
        );
        assert_eq!(memory(), before, "dwell writes no ledger line");
        let taste = card_taste::load(&d.config);
        assert_eq!(taste.events.len(), 1);
        assert_eq!(taste.events[0].card_id, "post-1");
        assert_eq!(taste.events[0].reaction, Reaction::Dwell);
        assert_eq!(taste.events[0].at_ms, NOW);

        act(&d.config, "post-1", Act::Dwell, &day(), NOW + 1_000).expect("again");
        assert_eq!(card_taste::load(&d.config).events.len(), 1);

        act(&d.config, "post-1", Act::Dwell, &day(), NOW + 86_400_000).expect("next day");
        let taste = card_taste::load(&d.config);
        assert_eq!(taste.events.len(), 2);
        assert_eq!(taste.events[1].reaction, Reaction::Dwell);
        assert_eq!(taste.events[1].at_ms, NOW + 86_400_000);
    }

    #[test]
    fn dwell_is_skipped_if_the_card_already_got_a_reaction_that_day() {
        let d = dirs("dwell-after-like", &sample());
        act(&d.config, "post-1", Act::Love, &day(), NOW).expect("love");
        assert_eq!(card_taste::load(&d.config).events.len(), 1);
        act(&d.config, "post-1", Act::Dwell, &day(), NOW + 1_000).expect("dwell");
        let taste = card_taste::load(&d.config);
        assert_eq!(taste.events.len(), 1);
        assert_eq!(taste.events[0].reaction, Reaction::Like);
    }

    #[test]
    fn an_old_written_post_without_a_report_has_no_more() {
        let d = dirs("old-written", &[]);
        let json = r#"{"id":"w","kind":"digest","title":"Async closures are stable","body":"Rust 1.99 makes [them stable](https://blog.rust-lang.org/).","sourceId":"pulse:writer:1","citations":["https://blog.rust-lang.org/"],"createdAt":1,"status":"unread"}"#;
        let card: UpdateCard = serde_json::from_str(json).expect("an old post loads");
        assert_eq!(card.pulse.report, None);
        let p = post(&d.config, &card, &[], &[], NOW);
        assert_eq!(p.more, "");
        assert_eq!(
            p.summary,
            "Rust 1.99 makes [them stable](https://blog.rust-lang.org/)."
        );
        assert_eq!(p.title, "Async closures are stable");
    }

    #[test]
    fn an_upgrade_card_names_its_model_and_a_release_card_only_links_out() {
        use nyx_core::local_model_news::{self as lm, Suggestion};
        use nyx_core::local_picker::{BenchCache, CpuSimd, Memory, Profile};
        let d = dirs("local-model-post", &[]);
        let gpu24 = Profile {
            gpus_vram_mb: vec![24_576],
            unified: false,
            ram_mb: 32_768,
            free_disk_mb: 200_000,
            simd: CpuSimd::Avx2,
            llama_build: Some(99_999),
            gpu_name: String::new(),
            amd_windows: false,
        };
        let up = lm::upgrade(
            &gpu24,
            "gemma-4-e4b-it-abliterated-q4_k",
            &BenchCache::new(),
        )
        .expect("the 26B fits")
        .card(5);
        let p = post(&d.config, &up, &[], &[], NOW);
        assert_eq!(p.model, "gemma-4-26b-a4b-it-abliterated-q4_k");
        assert_eq!(p.link, "");
        assert_eq!(p.title, "Gemma 4 26B-A4B fits this PC");
        assert_eq!(p.source, "Local models");

        let release = Suggestion::Release {
            repo: "huihui-ai/Huihui-Qwen3-14B-abliterated-GGUF".into(),
            run_mb: 10_020,
            budget_mb: 16_384,
            mem: Memory::Gpu,
            like: None,
        }
        .card(5);
        let p = post(&d.config, &release, &[], &[], NOW);
        assert_eq!(
            p.link,
            "https://huggingface.co/huihui-ai/Huihui-Qwen3-14B-abliterated-GGUF"
        );
        assert_eq!(p.model, "");

        // A hand-edited card naming a model this app doesn't ship.
        let mut edited = up.clone();
        edited.action = Some(nyx_core::UpdateAction::DeepLink {
            href: "grokhub://local-model/not-a-model".into(),
        });
        assert_eq!(post(&d.config, &edited, &[], &[], NOW).model, "");
        // The link alone isn't enough: only a Local models upgrade card offers it.
        let mut other = edited.clone();
        other.source_id = "release-radar:gemma".into();
        other.action = up.action.clone();
        assert_eq!(post(&d.config, &other, &[], &[], NOW).model, "");
    }

    #[test]
    fn writer_posts_feed_interests_source_bias_related_queue_and_wake() {
        let mut cards = sample();
        cards[1].source_id = "pulse:writer:1".into();
        cards[1].title = "Async closures in Rust".into();
        cards[1].pulse.because = Some("Rust".into());
        cards[1].pulse.source_name = Some("Rust Blog".into());
        cards[1].citations = vec!["https://blog.rust-lang.org/1.99.html".into()];

        let mut second = cards[1].clone();
        second.id = "post-2".into();
        second.source_id = "pulse:writer:2".into();
        cards.push(second);

        let d = dirs("writer-feedback", &cards);
        let mut profile = nyx_core::interests::InterestProfile::default();
        profile.add("Rust", nyx_core::interests::InterestSource::Explicit, NOW);
        profile.add("async", nyx_core::interests::InterestSource::Memory, NOW);
        profile.graph.edges.push(nyx_core::interests::InterestEdge {
            from: "Rust".into(),
            to: "async".into(),
            kind: nyx_core::interests::EdgeKind::Related,
            weight: nyx_core::interests::EDGE_WEIGHT_PROBE,
            chat_ids: vec!["c1".into(), "c2".into()],
            closed: false,
            last_seen_ms: NOW,
        });
        nyx_core::interests::save(&d.config.join(nyx_core::interests::FILE_NAME), &profile)
            .expect("interests");

        let before = nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME))
            .find("Rust")
            .unwrap()
            .weight;

        act(&d.config, "post-1", Act::Love, &day(), NOW).expect("love");
        let after_love = nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME));
        assert!(after_love.find("Rust").unwrap().weight > before);
        let cache = ps::load_cache(&d.config.join(ps::CACHE_FILE));
        assert_eq!(cache.source_bias.get("Rust Blog").copied(), Some(1));
        assert!(!cache.related.is_empty());
        assert_eq!(pulse_feed::state(&d.config).refresh_requested_ms, Some(NOW));

        act(&d.config, "post-1", Act::Dislike, &day(), NOW + 1).expect("dislike");
        let after_dislike =
            nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME));
        assert!(
            after_dislike.find("Rust").unwrap().weight < after_love.find("Rust").unwrap().weight
        );
        let cache = ps::load_cache(&d.config.join(ps::CACHE_FILE));
        assert_eq!(cache.source_bias.get("Rust Blog").copied(), None);

        act(&d.config, "post-2", Act::NotThis, &day(), NOW + 2).expect("not this");
        let cache = ps::load_cache(&d.config.join(ps::CACHE_FILE));
        assert_eq!(cache.source_bias.get("Rust Blog").copied(), Some(-1));
    }

    #[test]
    fn build_ranks_feed_from_unified_signals_and_dismiss_remains_zero_penalty() {
        let mut plain = nyx_core::update_feed::digest_card(
            "pulse:writer:plain",
            "Routine update",
            "Daily summary",
            NOW - 10_000,
        );
        plain.id = "plain".into();

        let mut preferred = nyx_core::update_feed::digest_card(
            "pulse:writer:pref",
            "Deep dive into woodshop joinery",
            "Mortise and tenon guide",
            NOW - 120_000,
        );
        preferred.id = "preferred".into();
        preferred.pulse.source_name = Some("Woodshop".into());
        preferred.pulse.traits = vec!["topic:woodworking".into()];

        let mut muted = nyx_core::update_feed::digest_card(
            "pulse:writer:muted",
            "Crypto pump alert",
            "Token rally",
            NOW - 5_000,
        );
        muted.id = "muted".into();

        let d = dirs(
            "unified-rank",
            &[plain.clone(), preferred.clone(), muted.clone()],
        );

        let mut profile = nyx_core::interests::InterestProfile::default();
        profile.add(
            "woodworking",
            nyx_core::interests::InterestSource::Explicit,
            NOW,
        );
        profile.set_pinned("woodworking", true);
        profile.add("crypto", nyx_core::interests::InterestSource::Explicit, NOW);
        profile.set_muted("crypto", true);
        nyx_core::interests::save(&d.config.join(nyx_core::interests::FILE_NAME), &profile)
            .expect("save profile");

        let mut taste = card_taste::Taste::default();
        for i in 0..3 {
            taste.record(
                &format!("l{i}"),
                vec!["topic:woodworking".into()],
                Reaction::Like,
                NOW,
            );
        }
        card_taste::save(&d.config, &taste).expect("save taste");

        let mut cache = ps::SourceCache::default();
        cache.nudge_source("Woodshop", 2);
        ps::save_cache(&d.config.join(ps::CACHE_FILE), &cache).expect("save cache");

        let p = peek(&d.config, NOW).expect("peek");
        let ids: Vec<&str> = p.feed.iter().map(|c| c.id.as_str()).collect();
        assert!(
            !ids.contains(&"muted"),
            "muted topic card should hide: {ids:?}"
        );
        assert_eq!(ids.first().copied(), Some("preferred"), "{ids:?}");

        // Dismissing remains strictly zero-penalty across all signal stores.
        // Reloading the page may note another impression, but it must not move
        // topic weights or the area Beta mass.
        let before_taste = card_taste::load(&d.config);
        let before_interests =
            nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME));
        let before_cache = ps::load_cache(&d.config.join(ps::CACHE_FILE));
        act(&d.config, "plain", Act::Dismiss, &day(), NOW + 1).expect("dismiss");
        assert_eq!(card_taste::load(&d.config), before_taste);
        let after_interests =
            nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME));
        assert_eq!(after_interests.topics, before_interests.topics);
        assert_eq!(after_interests.graph, before_interests.graph);
        for beta in after_interests.area_betas.values() {
            assert_eq!((beta.s, beta.f), (0.0, 0.0));
        }
        assert_eq!(
            ps::load_cache(&d.config.join(ps::CACHE_FILE)).source_bias,
            before_cache.source_bias
        );
    }

    #[test]
    fn pulse_page_boosts_continue_learning_goals_and_ignores_noise_nodes() {
        use nyx_core::amr::{remember_context, AmrStore, ContextCard, NodeDraft, NodeType};

        let mut matching = nyx_core::update_feed::idea_card(
            "pulse:idea-rust",
            "Check Rust 1.99 async closures migration",
            "I can audit async closures in your crates.",
            NOW - 10_000,
        );
        matching.id = "idea-match".into();
        let mut other = nyx_core::update_feed::idea_card(
            "pulse:idea-other",
            "Organize desktop screenshots",
            "I can tidy your screenshots folder.",
            NOW - 1_000,
        );
        other.id = "idea-other".into();

        let d = dirs("continue-learning-rank", &[other, matching]);
        let store = AmrStore::at(d.config.join("amr"));
        remember_context(
            &store,
            &ContextCard {
                summary: "Migrating async runtime helpers to Rust 1.99".into(),
                why_saved: "Active workspace upgrade".into(),
                learned: "Prefers incremental Rust 1.99 upgrades".into(),
                continue_learning: "Audit Rust 1.99 async closures migration across crates".into(),
                category: "work".into(),
                source: "reflect:context".into(),
                confidence: 0.9,
                node_type: Some(NodeType::Need),
                ..Default::default()
            },
            NOW,
        )
        .expect("remember context");

        // Write a noisy card into AMR nodes directly; Pulse must ignore it.
        let _ = store.remember(&NodeDraft {
            id: "qa-noise-card".into(),
            node_type: NodeType::Fact,
            created: "2026-12-01T00:00:00Z".into(),
            updated: "2026-12-01T00:00:00Z".into(),
            source: "chat:qa#1".into(),
            confidence: 0.9,
            tags: vec!["chat".into()],
            body: "QA check: reply with just the word ok.".into(),
            ..Default::default()
        });

        let page = peek(&d.config, NOW).expect("peek");
        let top_ids: Vec<&str> = page
            .ideas
            .iter()
            .flat_map(|g| g.ideas.iter().map(|i| i.id.as_str()))
            .collect();
        assert_eq!(top_ids.first().copied(), Some("idea-match"), "{top_ids:?}");
    }

    #[test]
    fn less_and_mute_hide_a_card_map_to_its_area_and_undo_restores_it() {
        let mut card = automation_done_card(
            "src",
            "Async closures in Rust",
            "Faster builds.",
            NOW - 60_000,
        );
        card.id = "post-1".into();
        card.source_id = "pulse:writer:1".into();
        card.kind = UpdateKind::Digest;
        card.pulse.because = Some("Rust".into());
        card.pulse.source_name = Some("Rust Blog".into());
        let d = dirs("less-mute", &[card]);
        let mut profile = nyx_core::interests::InterestProfile::default();
        profile.add("Rust", nyx_core::interests::InterestSource::Memory, NOW);
        nyx_core::interests::save(&d.config.join(nyx_core::interests::FILE_NAME), &profile)
            .expect("interests");

        let page = load(&d.config, None, NOW).expect("load");
        assert_eq!(page.feed[0].topic, "Rust");

        let after_less = act(&d.config, "post-1", Act::Less, &day(), NOW).expect("less");
        assert!(after_less.feed.is_empty(), "Less hides the card");
        let rust = nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME));
        assert!(rust.find("Rust").unwrap().weight < 60);
        assert!(!rust.find("Rust").unwrap().muted);

        let rust = nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME));
        assert_eq!(rust.find("Rust").unwrap().weight, 30);
        assert_eq!(
            ps::load_cache(&d.config.join(ps::CACHE_FILE))
                .source_bias
                .get("Rust Blog"),
            Some(&-1)
        );
        assert_eq!(
            pulse_feed::state(&d.config)
                .taste_events
                .iter()
                .filter(|e| e.kind == TasteKind::Less)
                .count(),
            1
        );

        let restored = act(&d.config, "post-1", Act::UndoLess, &day(), NOW + 1).expect("undo less");
        assert_eq!(restored.feed.len(), 1);
        assert_eq!(restored.feed[0].id, "post-1");
        let rust = nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME));
        assert_eq!(rust.find("Rust").unwrap().weight, 60);
        assert_eq!(
            ps::load_cache(&d.config.join(ps::CACHE_FILE))
                .source_bias
                .get("Rust Blog"),
            None
        );
        assert!(pulse_feed::state(&d.config).taste_events.is_empty());

        let profile = nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME));
        crate::pulse_auto::run(&d.config, &profile, &Default::default()).expect("seed sources");
        let before = crate::pulse_auto::snapshot(&d.config).expect("sources");
        assert!(
            before
                .0
                .feeds
                .iter()
                .any(|feed| feed == "https://blog.rust-lang.org/feed.xml"),
            "seed follows the Rust feed"
        );

        let after_mute = act(&d.config, "post-1", Act::Mute, &day(), NOW + 2).expect("mute");
        assert!(after_mute.feed.is_empty(), "Mute hides the card");
        let muted = nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME));
        assert!(muted.find("Rust").unwrap().muted);
        assert!(
            muted.find("Programming").is_some_and(|t| t.muted),
            "Mute maps the card to its area label"
        );
        let muted_sources = crate::pulse_auto::snapshot(&d.config).expect("muted sources");
        assert!(
            !muted_sources
                .0
                .feeds
                .iter()
                .any(|feed| feed == "https://blog.rust-lang.org/feed.xml"),
            "Mute drops the Programming feed Pulse added"
        );

        let back = act(&d.config, "post-1", Act::UndoMute, &day(), NOW + 3).expect("undo mute");
        assert_eq!(back.feed.len(), 1);
        let open = nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME));
        assert!(!open.find("Rust").unwrap().muted);
        assert!(!open.find("Programming").unwrap().muted);
        let restored_sources = crate::pulse_auto::snapshot(&d.config).expect("restored sources");
        assert!(
            restored_sources
                .0
                .feeds
                .iter()
                .any(|feed| feed == "https://blog.rust-lang.org/feed.xml"),
            "Undo Mute puts the Programming feed back"
        );
    }
}
