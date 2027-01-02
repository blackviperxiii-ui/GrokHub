//! Pulse ActionMode::Live: a card-fix dialog with a guided checklist.
//!
//! Nyx Agent runs nothing here. Each row is a step the person does and ticks
//! off. "Finished" and the card's receipt come only once every row is ticked,
//! in words that say the person did the steps. Ask Nyx Agent to help hands the
//! fix to the card's own chat, where nothing runs until the person sends it.

use std::path::Path;
use std::sync::Mutex;

use nyx_core::action_mode::{action_mode, offer_shape, ActionMode};
use nyx_core::card_report::{add_receipt, card_context, card_headline, CardReceipt, FixOffer};
use serde::Serialize;

use crate::pulse;

/// Where one checklist row stands: the person ticked it, or not yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StepMark {
    Pending,
    Done,
}

/// One line of the live checklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveStep {
    pub plain: String,
    pub mark: StepMark,
}

/// What the page paints for the live dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveView {
    pub card_id: String,
    pub label: String,
    pub title: String,
    pub summary: String,
    pub steps: Vec<LiveStep>,
    /// "done" once every row is ticked, else "ready".
    pub phase: &'static str,
    pub result: Option<String>,
}

#[derive(Debug, Clone)]
struct LiveRun {
    card_id: String,
    label: String,
    title: String,
    summary: String,
    steps: Vec<LiveStep>,
    /// The card got its receipt in this dialog; unticking and ticking again
    /// does not add a second one.
    receipted: bool,
}

impl LiveRun {
    fn finished(&self) -> bool {
        self.steps.iter().all(|s| s.mark == StepMark::Done)
    }
}

static RUN: Mutex<Option<LiveRun>> = Mutex::new(None);

const CLOSED: &str = "That live fix closed. Open it again from the card.";

fn with_run<T>(f: impl FnOnce(&mut Option<LiveRun>) -> Result<T, String>) -> Result<T, String> {
    let mut guard = RUN
        .lock()
        .map_err(|_| "The live fix is busy. Try again.".to_string())?;
    f(&mut guard)
}

fn steps_for(offer: &FixOffer) -> Vec<String> {
    let named: Vec<String> = offer
        .steps
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if !named.is_empty() {
        return named;
    }
    // Older Live offers may only carry the chat prompt; split numbered lines.
    offer
        .prompt
        .lines()
        .filter_map(|line| {
            let t = line.trim();
            let rest = t
                .strip_prefix(|c: char| c.is_ascii_digit())
                .and_then(|s| s.strip_prefix('.').or_else(|| s.strip_prefix(')')))
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            Some(rest.to_string())
        })
        .collect()
}

/// The result line, and the receipt's last line, once every row is ticked.
fn finished_line(label: &str) -> String {
    format!("Finished \"{label}\": you did every step and ticked it off.")
}

fn view_of(run: &LiveRun) -> LiveView {
    let finished = run.finished();
    LiveView {
        card_id: run.card_id.clone(),
        label: run.label.clone(),
        title: run.title.clone(),
        summary: run.summary.clone(),
        steps: run.steps.clone(),
        phase: if finished { "done" } else { "ready" },
        result: finished.then(|| finished_line(&run.label)),
    }
}

/// Open the live dialog for a Live offer, every row unticked. Replaces any
/// open dialog.
pub fn open(config_dir: &Path, id: &str, index: usize, now_ms: u64) -> Result<LiveView, String> {
    let card = pulse::find(config_dir, id)?;
    let offer = card
        .pulse
        .report
        .as_ref()
        .and_then(|r| r.offers.get(index))
        .cloned()
        .ok_or_else(|| {
            "That fix is gone from the card. The page now shows what is left.".to_string()
        })?;
    if action_mode(&offer_shape(&offer)) != ActionMode::Live {
        return Err("That fix opens in chat, not as a live checklist.".into());
    }
    let mut steps = steps_for(&offer);
    if steps.is_empty() {
        steps.push(offer.prompt.trim().to_string());
    }
    if steps.iter().all(|s| s.is_empty()) {
        return Err("That fix has no steps left to show.".into());
    }
    pulse::engaged(config_dir, &card, now_ms)?;
    let run = LiveRun {
        card_id: card.id.clone(),
        label: offer.label.trim().to_string(),
        title: card_headline(&card),
        summary: offer.prompt.trim().to_string(),
        steps: steps
            .into_iter()
            .map(|plain| LiveStep {
                plain,
                mark: StepMark::Pending,
            })
            .collect(),
        receipted: false,
    };
    let view = view_of(&run);
    with_run(|slot| {
        *slot = Some(run);
        Ok(view)
    })
}

/// The dialog still open, if any.
pub fn current() -> Result<Option<LiveView>, String> {
    with_run(|slot| Ok(slot.as_ref().map(view_of)))
}

/// The person ticked (or unticked) one row. Ticking the last open row
/// finishes the checklist and leaves the card its receipt, once per dialog.
pub fn tick(config_dir: &Path, index: usize, done: bool, now_ms: u64) -> Result<LiveView, String> {
    with_run(|slot| {
        let run = slot.as_mut().ok_or_else(|| CLOSED.to_string())?;
        let step = run.steps.get_mut(index).ok_or_else(|| {
            "That step is gone from the checklist. Open the fix again from the card.".to_string()
        })?;
        let before = step.mark;
        step.mark = if done {
            StepMark::Done
        } else {
            StepMark::Pending
        };
        if run.finished() && !run.receipted {
            if let Err(e) = write_receipt(config_dir, run, now_ms) {
                run.steps[index].mark = before;
                return Err(e);
            }
            run.receipted = true;
        }
        Ok(view_of(run))
    })
}

/// Ask Nyx Agent to help: the fix's words in the card's own chat, with the
/// card's report. Nothing runs until the person sends it.
pub fn ask(config_dir: &Path) -> Result<pulse::Seed, String> {
    let (card_id, text) = with_run(|slot| {
        let run = slot.as_ref().ok_or_else(|| CLOSED.to_string())?;
        let text = if run.summary.is_empty() {
            run.steps
                .iter()
                .enumerate()
                .map(|(i, s)| format!("{}. {}", i + 1, s.plain))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            run.summary.clone()
        };
        Ok((run.card_id.clone(), text))
    })?;
    let card = pulse::find(config_dir, &card_id)?;
    Ok(pulse::Seed {
        conversation_id: crate::history::live_pulse_chat(
            config_dir,
            &pulse::card_chat_id(&card.id),
        ),
        text,
        carry: card_context(&card),
    })
}

/// Close the dialog. A receipt the card already got stays.
pub fn close() -> Result<(), String> {
    with_run(|slot| {
        *slot = None;
        Ok(())
    })
}

fn write_receipt(config_dir: &Path, run: &LiveRun, now_ms: u64) -> Result<(), String> {
    let mut result: Vec<String> = run.steps.iter().map(|s| format!("✓ {}", s.plain)).collect();
    result.push(finished_line(&run.label));
    let receipt = CardReceipt {
        at_ms: now_ms,
        what: run.label.clone(),
        result,
    };
    let id = run.card_id.clone();
    pulse::edit_cards(config_dir, &mut |cards| {
        let Some(stored) = cards.iter_mut().find(|c| c.id == id) else {
            return 0;
        };
        add_receipt(stored, receipt.clone());
        1
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::card_report::{CardReport, OfferKind};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let d = std::env::temp_dir().join(format!("grokhub-pulse-live-{label}-{nanos}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("mkdir");
        d
    }

    fn live_card(d: &Path) -> String {
        let mut card = nyx_core::suggestion_card(
            "pulse:live",
            "GPU ran hot",
            "The fans can run full speed for a bit.",
            1,
        );
        card.id = "live-1".into();
        card.pulse.report = Some(CardReport {
            found: "GPU hit 87°C in the last session".into(),
            summary: "The fans can run full speed for a bit.".into(),
            offers: vec![FixOffer {
                label: "Run the fans at full speed".into(),
                prompt: "Save each fan, set full speed, then check.".into(),
                kind: OfferKind::Live,
                fix_type: None,
                steps: vec![
                    "Save each fan's setting.".into(),
                    "Set every fan to full speed.".into(),
                    "Check the fans read full speed.".into(),
                ],
            }],
            ..Default::default()
        });
        pulse::edit_cards(d, &mut |cards| {
            cards.clear();
            cards.push(card.clone());
            1
        })
        .expect("store");
        card.id
    }

    fn receipts(d: &Path, id: &str) -> Vec<CardReceipt> {
        let card = pulse::find(d, id).expect("card");
        card.pulse.report.expect("report").receipts
    }

    #[test]
    fn rows_stay_unticked_until_the_person_ticks_them_and_finished_needs_every_row() {
        let d = dir("tick");
        let id = live_card(&d);
        let view = open(&d, &id, 0, 1_000).expect("open");
        assert_eq!(view.phase, "ready");
        assert_eq!(view.result, None);
        assert_eq!(view.steps.len(), 3);
        assert!(view.steps.iter().all(|s| s.mark == StepMark::Pending));

        // One tick marks one row, nothing else, and leaves no receipt.
        let view = tick(&d, 0, true, 1_001).expect("tick 0");
        let marks: Vec<StepMark> = view.steps.iter().map(|s| s.mark).collect();
        assert_eq!(
            marks,
            [StepMark::Done, StepMark::Pending, StepMark::Pending]
        );
        assert_eq!(view.phase, "ready");
        assert_eq!(view.result, None);
        assert!(receipts(&d, &id).is_empty());

        tick(&d, 1, true, 1_002).expect("tick 1");
        let view = tick(&d, 2, true, 1_003).expect("tick 2");
        assert_eq!(view.phase, "done");
        assert_eq!(
            view.result.as_deref(),
            Some("Finished \"Run the fans at full speed\": you did every step and ticked it off.")
        );
        let got = receipts(&d, &id);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].what, "Run the fans at full speed");
        assert_eq!(got[0].at_ms, 1_003);
        assert_eq!(
            got[0].result,
            vec![
                "✓ Save each fan's setting.".to_string(),
                "✓ Set every fan to full speed.".to_string(),
                "✓ Check the fans read full speed.".to_string(),
                "Finished \"Run the fans at full speed\": you did every step and ticked it off."
                    .to_string(),
            ]
        );

        // Unticking a row takes Finished away; ticking it again adds no
        // second receipt.
        let view = tick(&d, 1, false, 1_004).expect("untick");
        assert_eq!(view.phase, "ready");
        assert_eq!(view.result, None);
        assert_eq!(tick(&d, 1, true, 1_005).expect("retick").phase, "done");
        assert_eq!(receipts(&d, &id).len(), 1);

        assert_eq!(
            tick(&d, 9, true, 1_006).expect_err("no row 9"),
            "That step is gone from the checklist. Open the fix again from the card."
        );
        close().expect("close");
        assert_eq!(tick(&d, 0, true, 1_007).expect_err("closed"), CLOSED);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn ask_hands_the_fix_to_the_cards_chat_and_chat_offers_still_refuse_live() {
        let d = dir("ask");
        let id = live_card(&d);
        open(&d, &id, 0, 2_000).expect("open");
        let seed = ask(&d).expect("ask");
        assert_eq!(seed.conversation_id, pulse::card_chat_id(&id));
        assert_eq!(seed.text, "Save each fan, set full speed, then check.");
        assert!(seed.carry.is_some(), "the card's report rides along");
        // Asking runs nothing and ticks nothing.
        let view = current().expect("current").expect("open");
        assert!(view.steps.iter().all(|s| s.mark == StepMark::Pending));
        assert!(receipts(&d, &id).is_empty());
        close().expect("close");
        assert_eq!(ask(&d).expect_err("closed"), CLOSED);

        let mut card = nyx_core::suggestion_card("pulse:chat", "t", "b", 1);
        card.id = "chat-1".into();
        card.pulse.report = Some(CardReport {
            found: "Ask me".into(),
            offers: vec![FixOffer {
                label: "Find out why".into(),
                prompt: "Why did this happen?".into(),
                kind: OfferKind::Chat,
                fix_type: None,
                steps: vec![],
            }],
            ..Default::default()
        });
        pulse::edit_cards(&d, &mut |cards| {
            cards.clear();
            cards.push(card.clone());
            1
        })
        .expect("store");
        let err = open(&d, "chat-1", 0, 2_010).expect_err("chat");
        assert!(err.contains("chat"), "{err}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
