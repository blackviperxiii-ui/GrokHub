//! Pulse feed, digests, interests, live checklist, and learning IPC commands.

use tauri::State;

use crate::{
    capabilities, done_for_you, interests, model_wait, off_main, pulse, pulse_digests, pulse_live,
    review_cards, self_improve, ShellState,
};

/// Settings → Privacy & data → What the app learned: the learning engine's
/// beliefs as lines (`grokhub_core::learn::view`), the same ones the cabin's
/// `/learned` prints.
#[tauri::command]
pub(crate) async fn get_learned() -> Result<grokhub_core::learn::view::View, String> {
    off_main(|| grokhub_core::learn::hub::view(grokhub_core::now_ms())).await
}

/// Any button on the page, a trust dial included. Saved at once; the list comes
/// back as it is after.
#[tauri::command]
pub(crate) async fn learned_act(
    act: grokhub_core::learn::view::Act,
) -> Result<grokhub_core::learn::view::View, String> {
    off_main(move || grokhub_core::learn::view::act(act, grokhub_core::now_ms())).await?
}

/// The fault report, and backup and move: one of the page's four `/learned`
/// lines, answered with the text the cabin's chat shows. Nothing is sent.
#[tauri::command]
pub(crate) async fn learned_say(line: String) -> Result<String, String> {
    off_main(move || grokhub_core::learn::view::page_say(&line, grokhub_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn get_pulse_sources(
    state: State<'_, ShellState>,
) -> Result<pulse_digests::SourcesView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || Ok(pulse_digests::sources_view(&dir))).await?
}

#[tauri::command]
pub(crate) async fn save_pulse_sources(
    state: State<'_, ShellState>,
    view: pulse_digests::SourcesView,
) -> Result<pulse_digests::SourcesView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse_digests::save_sources(&dir, view)).await?
}

#[tauri::command]
pub(crate) async fn get_interests(state: State<'_, ShellState>) -> Result<interests::Page, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || interests::load(&dir)).await
}

#[tauri::command]
pub(crate) async fn add_interest(
    state: State<'_, ShellState>,
    text: String,
) -> Result<interests::Page, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || interests::add(&dir, &text)).await?
}

#[tauri::command]
pub(crate) async fn interest_act(
    state: State<'_, ShellState>,
    topic: String,
    act: interests::Act,
) -> Result<interests::Page, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || interests::act(&dir, &topic, act)).await?
}

#[tauri::command]
pub(crate) async fn get_pulse(
    state: State<'_, ShellState>,
    day: Option<pulse::Day>,
) -> Result<pulse::Page, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::load(&dir, day.as_ref(), grokhub_core::now_ms())).await?
}

/// Keeps a card's report for its chat's next message and hands back the rest.
fn card_seed(state: &ShellState, seed: pulse::Seed) -> pulse::Seed {
    if let Some(carry) = seed.carry.clone() {
        state
            .card_carry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(seed.conversation_id.clone(), carry);
    }
    seed
}

/// Discuss: the card's own chat and the words for its box, carrying the card.
#[tauri::command]
pub(crate) async fn pulse_discuss(
    state: State<'_, ShellState>,
    id: String,
) -> Result<pulse::Seed, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    let seed = off_main(move || pulse::discuss(&dir, &id, grokhub_core::now_ms())).await??;
    Ok(card_seed(&state, seed))
}

/// A card's fix chip: its words in the card's own chat. Nothing runs until sent.
/// Live offers open the checklist dialog via `pulse_live_open` instead.
#[tauri::command]
pub(crate) async fn pulse_offer(
    state: State<'_, ShellState>,
    id: String,
    index: usize,
) -> Result<pulse::Seed, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    let seed = off_main(move || pulse::offer(&dir, &id, index, grokhub_core::now_ms())).await??;
    Ok(card_seed(&state, seed))
}

/// Open a Live offer's checklist dialog.
#[tauri::command]
pub(crate) async fn pulse_live_open(
    state: State<'_, ShellState>,
    id: String,
    index: usize,
) -> Result<pulse_live::LiveView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse_live::open(&dir, &id, index, grokhub_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn pulse_live_current() -> Result<Option<pulse_live::LiveView>, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    pulse_live::current()
}

/// Start the live checklist: every step runs with no OK asked per step.
#[tauri::command]
pub(crate) async fn pulse_live_allow(
    state: State<'_, ShellState>,
) -> Result<pulse_live::LiveView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse_live::start(&dir, grokhub_core::now_ms())).await?
}

/// Kept for the page: no step of a live fix waits for an OK.
#[tauri::command]
pub(crate) async fn pulse_live_deny() -> Result<pulse_live::LiveView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    pulse_live::deny()
}

/// Kept for the page: Start finishes before it returns, so nothing runs.
#[tauri::command]
pub(crate) async fn pulse_live_stop() -> Result<pulse_live::LiveView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    pulse_live::stop()
}

#[tauri::command]
pub(crate) async fn pulse_live_undo(
    state: State<'_, ShellState>,
) -> Result<pulse_live::LiveView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse_live::undo(&dir, grokhub_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn pulse_live_close() -> Result<(), String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    pulse_live::close()
}

/// Remind me later: hidden until a time that fits the day.
#[tauri::command]
pub(crate) async fn pulse_remind(
    state: State<'_, ShellState>,
    id: String,
    day: pulse::Day,
) -> Result<pulse::Reminded, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::remind(&dir, &id, &day, grokhub_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn pulse_why(state: State<'_, ShellState>, id: String) -> Result<String, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::why(&dir, &id)).await?
}

/// The Pulse Saved page: every saved find, newest first.
#[tauri::command]
pub(crate) async fn pulse_saved(state: State<'_, ShellState>) -> Result<Vec<pulse::Saved>, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::saved(&dir)).await?
}

/// Remove from saved: the one action a saved find has. Returns what is left.
#[tauri::command]
pub(crate) async fn pulse_unsave(
    state: State<'_, ShellState>,
    url: String,
) -> Result<Vec<pulse::Saved>, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::unsave(&dir, &url)).await?
}

/// A PC health card's options window. Read only.
#[tauri::command]
pub(crate) async fn pulse_fix(
    state: State<'_, ShellState>,
    id: String,
) -> Result<pulse::FixView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::fix(&dir, &id)).await?
}

#[tauri::command]
pub(crate) async fn get_feed_prompt(state: State<'_, ShellState>) -> Result<pulse::Prompt, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::get_prompt(&dir)).await
}

/// Saving the feed prompt writes one new post right away.
#[tauri::command]
pub(crate) async fn save_feed_prompt(
    state: State<'_, ShellState>,
    text: String,
) -> Result<pulse::Prompt, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::save_prompt(&dir, &text)).await?
}

#[tauri::command]
pub(crate) async fn pulse_image(
    state: State<'_, ShellState>,
    name: String,
) -> Result<String, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::image(&dir, &name)).await?
}

#[tauri::command]
pub(crate) async fn pulse_act(
    state: State<'_, ShellState>,
    id: String,
    act: pulse::Act,
    day: pulse::Day,
) -> Result<pulse::Page, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::act(&dir, &id, act, &day, grokhub_core::now_ms())).await?
}

/// What a weekly self-review card's Apply did, and the page after it.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewDone {
    line: String,
    page: pulse::Page,
}

/// A weekly self-review card's Apply change, Revert or Save idea: noted like
/// the card's other accepts, then applied the way the cabin applies it.
#[tauri::command]
pub(crate) async fn pulse_review_apply(
    state: State<'_, ShellState>,
    id: String,
    day: pulse::Day,
) -> Result<ReviewDone, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        let now = grokhub_core::now_ms();
        // A no-route wait's Retry now: check again now; the card stays.
        if model_wait::is_wait_card(&dir, &id)? {
            let line = if model_wait::retry_now(now) {
                model_wait::RETRYING.to_string()
            } else {
                review_cards::GONE.to_string()
            };
            let page = pulse::load(&dir, Some(&day), now)?;
            return Ok(ReviewDone { line, page });
        }
        pulse::act(&dir, &id, pulse::Act::Accept, &day, now)?;
        let line = review_cards::apply(&dir, &id, now)?;
        let page = pulse::load(&dir, Some(&day), now)?;
        Ok(ReviewDone { line, page })
    })
    .await?
}

/// A failing automation card's Pause it: the tap pauses that job once.
#[tauri::command]
pub(crate) async fn pulse_pause_automation(
    state: State<'_, ShellState>,
    id: String,
    day: pulse::Day,
) -> Result<ReviewDone, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        let now = grokhub_core::now_ms();
        let line = done_for_you::pause_from_card(&dir, &id, now)?;
        let page = pulse::load(&dir, Some(&day), now)?;
        Ok(ReviewDone { line, page })
    })
    .await?
}

/// A Done for you card's Undo: turns the paused job back on.
#[tauri::command]
pub(crate) async fn pulse_done_undo(
    state: State<'_, ShellState>,
    id: String,
    day: pulse::Day,
) -> Result<ReviewDone, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        let line = done_for_you::undo(&dir, &id)?;
        let page = pulse::load(&dir, Some(&day), grokhub_core::now_ms())?;
        Ok(ReviewDone { line, page })
    })
    .await?
}

/// A Done for you card's Stop doing this: the switch goes off.
#[tauri::command]
pub(crate) async fn pulse_done_stop(
    state: State<'_, ShellState>,
    day: pulse::Day,
) -> Result<ReviewDone, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        let line = done_for_you::stop(&dir)?;
        let page = pulse::load(&dir, Some(&day), grokhub_core::now_ms())?;
        Ok(ReviewDone { line, page })
    })
    .await?
}

/// A code-idea card's Copy as GitHub issue: the text, redacted, for the
/// page to put on the clipboard. The card stays.
#[tauri::command]
pub(crate) async fn pulse_review_issue(
    state: State<'_, ShellState>,
    id: String,
) -> Result<self_improve::IssueText, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        let home = grokhub_core::user_home().map(|h| h.to_string_lossy().into_owned());
        Ok(self_improve::IssueText {
            text: review_cards::issue(&dir, &id, home.as_deref())?,
            copied: self_improve::issue_copied(),
        })
    })
    .await?
}
