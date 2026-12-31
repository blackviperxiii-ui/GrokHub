//! Pulse feed, digests, interests, live checklist, and learning IPC commands.

use tauri::State;

use crate::{
    capabilities, done_for_you, interests, model_wait, off_main, pulse, pulse_live, pulse_weather,
    review_cards, self_improve, ShellState,
};

/// Settings → Privacy & data → What the app learned: the learning engine's
/// beliefs as lines (`nyx_core::learn::view`), the same ones the cabin's
/// `/learned` prints.
#[tauri::command]
pub(crate) async fn get_learned() -> Result<nyx_core::learn::view::View, String> {
    off_main(|| nyx_core::learn::hub::view(nyx_core::now_ms())).await
}

/// Any button on the page, a trust dial included. Saved at once; the list comes
/// back as it is after.
#[tauri::command]
pub(crate) async fn learned_act(
    act: nyx_core::learn::view::Act,
) -> Result<nyx_core::learn::view::View, String> {
    let forget_all = matches!(act, nyx_core::learn::view::Act::ForgetAll);
    let out = off_main(move || nyx_core::learn::view::act(act, nyx_core::now_ms())).await?;
    #[cfg(desktop)]
    if forget_all {
        crate::situational::bump_generation();
        // Generation is part of the Forget contract for queued learning work.
        let _ = crate::situational::generation();
    }
    out
}

/// Settings → Privacy & data → Forget learned patterns: clears all learned
/// stores, resets caches, checkpoints WALs, and returns the refreshed view.
#[tauri::command]
pub(crate) async fn forget_learned_patterns(
    state: State<'_, ShellState>,
) -> Result<nyx_core::learn::view::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        crate::settings::forget_learned_patterns(&dir)?;
        Ok(nyx_core::learn::hub::view(nyx_core::now_ms()))
    })
    .await?
}

/// Local-only playbook mismatch review (developer diagnostic). No Chat, no
/// notifications — hashed ids and counts only.
#[tauri::command]
pub(crate) async fn playbook_mismatch_summary(
    state: State<'_, ShellState>,
    limit: Option<u32>,
) -> Result<nyx_core::learn::playbook_log::MismatchSummary, String> {
    let dir = state.config_dir.clone();
    let lim = limit.unwrap_or(nyx_core::learn::playbook_log::MISMATCH_TOP_N as u32) as usize;
    off_main(move || nyx_core::learn::playbook_log::summarize(&dir, lim)).await?
}

/// Local-only private learning timeline; not part of paired-web commands.
#[tauri::command]
pub(crate) async fn get_growth(
    state: State<'_, ShellState>,
) -> Result<Vec<nyx_agent::growth::Entry>, String> {
    let dir = state.config_dir.clone();
    off_main(move || nyx_agent::growth::list(&dir, nyx_core::now_ms())).await
}

#[tauri::command]
pub(crate) async fn growth_act(
    state: State<'_, ShellState>,
    id: String,
    action: nyx_agent::growth::Action,
) -> Result<Vec<nyx_agent::growth::Entry>, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        nyx_agent::growth::act(&dir, &id, action, nyx_agent::harness::UndoAsk::from_click())?;
        Ok(nyx_agent::growth::list(&dir, nyx_core::now_ms()))
    })
    .await?
}

/// The fault report, and backup and move: one of the page's four `/learned`
/// lines, answered with the text the cabin's chat shows. Nothing is sent.
#[tauri::command]
pub(crate) async fn learned_say(line: String) -> Result<String, String> {
    off_main(move || nyx_core::learn::view::page_say(&line, nyx_core::now_ms())).await?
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
    off_main(move || pulse::load(&dir, day.as_ref(), nyx_core::now_ms())).await?
}

/// Balanced or More variety for Today's Pulse page.
#[tauri::command]
pub(crate) async fn pulse_set_variety(
    state: State<'_, ShellState>,
    more: bool,
) -> Result<pulse::Page, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::set_variety(&dir, more)).await?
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
    let seed = off_main(move || pulse::discuss(&dir, &id, nyx_core::now_ms())).await??;
    Ok(card_seed(&state, seed))
}

/// A card's fix chip: its words in the card's own chat. Nothing runs until sent.
/// Live offers open the checklist dialog via `pulse_live_open` instead.
/// Downloads tidy offers use `pulse_tidy_preview` / `pulse_tidy_move`.
#[tauri::command]
pub(crate) async fn pulse_offer(
    state: State<'_, ShellState>,
    id: String,
    index: usize,
) -> Result<pulse::Seed, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    let seed = off_main(move || pulse::offer(&dir, &id, index, nyx_core::now_ms())).await??;
    Ok(card_seed(&state, seed))
}

/// Exact Downloads tidy file list for the approve dialog. Nothing is moved.
#[tauri::command]
pub(crate) async fn pulse_tidy_preview(
    state: State<'_, ShellState>,
    id: String,
    index: usize,
) -> Result<pulse::TidyPreview, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::tidy_preview(&dir, &id, index)).await?
}

/// After approval: move listed Downloads files via native `pc_tidy_trash`.
#[tauri::command]
pub(crate) async fn pulse_tidy_move(
    state: State<'_, ShellState>,
    id: String,
    index: usize,
) -> Result<crate::pc_files_run::TidyDone, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::tidy_move(&dir, &id, index, nyx_core::now_ms())).await?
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
    off_main(move || pulse_live::open(&dir, &id, index, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn pulse_live_current() -> Result<Option<pulse_live::LiveView>, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    pulse_live::current()
}

/// The person ticked (or unticked) one row of the live checklist.
#[tauri::command]
pub(crate) async fn pulse_live_tick(
    state: State<'_, ShellState>,
    index: usize,
    done: bool,
) -> Result<pulse_live::LiveView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse_live::tick(&dir, index, done, nyx_core::now_ms())).await?
}

/// Ask Nyx Agent to help: the live fix's words in the card's own chat,
/// carrying the card. Nothing runs until the person sends it.
#[tauri::command]
pub(crate) async fn pulse_live_ask(state: State<'_, ShellState>) -> Result<pulse::Seed, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    let seed = off_main(move || pulse_live::ask(&dir)).await??;
    Ok(card_seed(&state, seed))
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
    off_main(move || pulse::remind(&dir, &id, &day, nyx_core::now_ms())).await?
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

/// Remove from saved; the recent removal can be undone.
#[tauri::command]
pub(crate) async fn pulse_unsave(
    state: State<'_, ShellState>,
    url: String,
) -> Result<Vec<pulse::Saved>, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::unsave(&dir, &url)).await?
}

/// Restore the exact find from a recent removal.
#[tauri::command]
pub(crate) async fn pulse_restore_saved(
    state: State<'_, ShellState>,
    url: String,
) -> Result<Vec<pulse::Saved>, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse::restore_saved(&dir, &url)).await?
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
    off_main(move || pulse::act(&dir, &id, act, &day, nyx_core::now_ms())).await?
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
        let now = nyx_core::now_ms();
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
        let now = nyx_core::now_ms();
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
        let page = pulse::load(&dir, Some(&day), nyx_core::now_ms())?;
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
        let page = pulse::load(&dir, Some(&day), nyx_core::now_ms())?;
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
        let home = nyx_core::user_home().map(|h| h.to_string_lossy().into_owned());
        Ok(self_improve::IssueText {
            text: review_cards::issue(&dir, &id, home.as_deref())?,
            copied: self_improve::issue_copied(),
        })
    })
    .await?
}

/// Settings → Pulse → Weather.
#[tauri::command]
pub(crate) async fn get_pulse_weather(
    state: State<'_, ShellState>,
) -> Result<pulse_weather::WeatherView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse_weather::view(&dir)).await
}

#[tauri::command]
pub(crate) async fn set_pulse_weather_enabled(
    state: State<'_, ShellState>,
    enabled: bool,
) -> Result<pulse_weather::WeatherView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse_weather::set_enabled(&dir, enabled)).await?
}

#[tauri::command]
pub(crate) async fn set_pulse_weather_units(
    state: State<'_, ShellState>,
    units: String,
) -> Result<pulse_weather::WeatherView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || pulse_weather::set_units(&dir, &units)).await?
}

#[tauri::command]
pub(crate) async fn set_pulse_weather_place(
    state: State<'_, ShellState>,
    query: String,
) -> Result<pulse_weather::WeatherView, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        let net = pulse_weather::LiveWeatherNet::new(&dir);
        pulse_weather::set_place(&dir, &query, &net)
    })
    .await?
}
