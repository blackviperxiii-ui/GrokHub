//! An independent judge for runs that write no code and drive no desktop.
//!
//! A careful or critical Brief's done list is graded at the end of the run by
//! a fresh-context call routed as [`crate::route::CLASS_JUDGE`]. The call sees
//! only the criteria, the final reply and what the run's tool calls did, never
//! the history or the producer's reasoning. A work order's judge checks are
//! graded after its helper ends ([`grade_order`]), seeing only the order and
//! the artifact. Unmet criteria go back to the run by name; after
//! [`DEFAULT_ROUNDS`] grading rounds (or `max_rounds` in `{config}/judge.toml`)
//! the reply ends with the criteria still unmet. A judge that cannot run never
//! holds the turn.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::brain::{Brief, Care};
use crate::client::{
    ClientError, ContentPart, InputItem, ModelClient, ResponsesRequest, TextFormat,
};
use crate::post_check::Ran;
use crate::skills::clip_chars;
use crate::work_order::{Check, WorkOrder};
use crate::{CancelToken, Usage};

/// Routed like the other low-effort background judges.
pub const JUDGE_CLASS: &str = crate::route::CLASS_JUDGE;

/// Grading rounds before the run ends with the criteria still unmet.
pub const DEFAULT_ROUNDS: u32 = 3;
/// The most rounds `judge.toml` may ask for.
pub const MAX_ROUNDS: u32 = 20;
/// `{config}/judge.toml`: `max_rounds` sets the grading rounds.
pub const JUDGE_CONFIG: &str = "judge.toml";

const REPLY_CLIP: usize = 6000;
const ARTIFACT_CLIP: usize = 12_000;
const REASON_CLIP: usize = 200;
const CRITERIA_CAP: usize = 20;

pub(crate) const JUDGE_SYSTEM: &str = "\
You grade a finished answer against numbered criteria. You see only the criteria, \
what the run's tool calls did and the final reply; you did not write it. \
Pass a criterion only when the final reply plainly meets it and nothing in the \
tool calls contradicts it. A claim the tool calls do not back is not met. \
Reply with JSON only: {\"criteria\":[{\"id\":1,\"pass\":true,\"reason\":\"one line\"}]}, \
one entry for every criterion id.";

const ORDER_JUDGE_SYSTEM: &str = "\
You check a helper's finished work against its work order. You see only the order, \
numbered criteria from it and the artifact: the helper's report and the files it may \
change. You did not write it. Pass a criterion only when the artifact plainly meets it. \
A claim in the report that the files do not back is not met. \
Reply with JSON only: {\"criteria\":[{\"id\":1,\"pass\":true,\"reason\":\"one line\"}]}, \
one entry for every criterion id.";

/// The judge's reply schema: one verdict per criterion id.
pub(crate) const JUDGE_FORMAT: TextFormat = TextFormat {
    name: "judge_report",
    schema: r#"{"type":"object","properties":{"criteria":{"type":"array","items":{"type":"object","properties":{"id":{"type":"integer"},"pass":{"type":"boolean"},"reason":{"type":"string"}},"required":["id","pass","reason"],"additionalProperties":false}}},"required":["criteria"],"additionalProperties":false}"#,
};

/// A criterion the judge found unmet, with its one-line reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unmet {
    pub criterion: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Satisfied,
    Unmet(Vec<Unmet>),
    /// The judge could not run or its reply did not parse; the turn ends.
    Failed(String),
    Cancelled,
}

pub struct JudgeIn<'a> {
    pub criteria: &'a [String],
    pub model: &'a str,
    pub client: &'a dyn ModelClient,
    pub cancel: &'a CancelToken,
    pub conversation_id: &'a str,
    pub last_assistant: &'a str,
    pub ran: &'a [Ran],
    pub written: &'a [String],
    pub usage: &'a mut Usage,
    /// A used skill's `## Verification` text, when a careful/critical run loaded one.
    pub how_to_check: Option<&'a str>,
}

/// What a run is graded against: a careful or critical Brief's done list.
pub fn criteria(brief: Option<&Brief>) -> Vec<String> {
    let mut out: Vec<String> = brief
        .filter(|brief| brief.care >= Care::Careful)
        .map(|brief| brief.done.clone())
        .unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    out.retain(|c| !c.trim().is_empty() && seen.insert(c.trim().to_string()));
    out.truncate(CRITERIA_CAP);
    out
}

/// Whether a run is the judge's: it wrote no code and touched no desktop
/// (code runs have lint and tests, desktop episodes their VerifyGate).
pub fn applies(ran: &[Ran], written: &[String]) -> bool {
    !written
        .iter()
        .any(|path| crate::edit_verify::is_code_path(path))
        && !ran.iter().any(|r| crate::gate::is_desktop(&r.name))
}

/// One grading round. The call's usage is added to the run's.
pub fn grade(inp: &mut JudgeIn<'_>) -> Verdict {
    let req = judge_request(
        inp.model,
        inp.conversation_id,
        inp.criteria,
        inp.last_assistant,
        inp.ran,
        inp.written,
        inp.how_to_check,
    );
    ask(inp.client, &req, inp.cancel, inp.criteria, inp.usage)
}

/// Grades a finished work order's `artifact` (its helper's report and the
/// files it may change) against the order's judge checks, in a call that
/// sees the order and the artifact and nothing of the helper's run.
pub fn grade_order(
    client: &dyn ModelClient,
    cancel: &CancelToken,
    model: &str,
    conversation_id: &str,
    order: &WorkOrder,
    artifact: &str,
    usage: &mut Usage,
) -> Verdict {
    let criteria = order_criteria(order);
    let req = order_request(model, conversation_id, order, &criteria, artifact);
    ask(client, &req, cancel, &criteria, usage)
}

fn ask(
    client: &dyn ModelClient,
    req: &ResponsesRequest,
    cancel: &CancelToken,
    criteria: &[String],
    usage: &mut Usage,
) -> Verdict {
    if cancel.is_cancelled() {
        return Verdict::Cancelled;
    }
    let turn =
        match crate::route::live::stream_routed(client, req, cancel, &mut |_| {}, JUDGE_CLASS) {
            Ok(turn) => turn,
            Err(ClientError::Cancelled) => return Verdict::Cancelled,
            Err(err) => return Verdict::Failed(format!("the call failed: {err}")),
        };
    usage.add(&turn.usage);
    match parse_verdict(&turn.text, criteria) {
        Some(unmet) if unmet.is_empty() => Verdict::Satisfied,
        Some(unmet) => Verdict::Unmet(unmet),
        None => Verdict::Failed("its reply did not parse".into()),
    }
}

/// The judge's own call: fakes and offline benches answer it apart from the producer's script.
pub(crate) fn is_judge_request(req: &ResponsesRequest) -> bool {
    req.text_format.as_ref().map(|f| f.name) == Some(JUDGE_FORMAT.name)
}

/// A judge reply that passes every criterion `req` numbers.
pub(crate) fn passing_verdict(req: &ResponsesRequest) -> String {
    let asked = req
        .input
        .iter()
        .map(crate::compact::message_text)
        .map(|text| {
            text.lines()
                .skip_while(|l| *l != "Criteria:")
                .skip(1)
                .take_while(|l| {
                    l.split_once(". ")
                        .is_some_and(|(n, _)| n.parse::<u32>().is_ok())
                })
                .count()
        })
        .sum::<usize>();
    let criteria: Vec<serde_json::Value> = (1..=asked)
        .map(|id| serde_json::json!({"id": id, "pass": true, "reason": "met"}))
        .collect();
    serde_json::json!({ "criteria": criteria }).to_string()
}

pub fn judge_request(
    model: &str,
    conversation_id: &str,
    criteria: &[String],
    last_assistant: &str,
    ran: &[Ran],
    written: &[String],
    how_to_check: Option<&str>,
) -> ResponsesRequest {
    let mut lines = vec!["Criteria:".to_string()];
    lines.extend(numbered(criteria));
    lines.extend(crate::close_check::work_lines(ran, written));
    if let Some(how) = how_to_check.map(str::trim).filter(|text| !text.is_empty()) {
        lines.push("How to check:".into());
        lines.push(how.to_string());
    }
    lines.push("Final reply:".into());
    lines.push(clip_chars(
        crate::close_check::cleaned(last_assistant).trim(),
        REPLY_CLIP,
    ));
    request(model, conversation_id, JUDGE_SYSTEM, lines.join("\n"))
}

/// The order judge's whole request: the rendered order, its judge asks as
/// numbered criteria, then the artifact.
pub fn order_request(
    model: &str,
    conversation_id: &str,
    order: &WorkOrder,
    criteria: &[String],
    artifact: &str,
) -> ResponsesRequest {
    let mut lines = vec![order.render(), String::new(), "Criteria:".to_string()];
    lines.extend(numbered(criteria));
    lines.push("Artifact:".into());
    lines.push(clip_chars(artifact.trim(), ARTIFACT_CLIP));
    request(model, conversation_id, ORDER_JUDGE_SYSTEM, lines.join("\n"))
}

fn numbered(criteria: &[String]) -> impl Iterator<Item = String> + '_ {
    criteria
        .iter()
        .enumerate()
        .map(|(at, c)| format!("{}. {}", at + 1, crate::close_check::one_line(c)))
}

fn request(model: &str, conversation_id: &str, system: &str, user: String) -> ResponsesRequest {
    ResponsesRequest {
        text_format: Some(JUDGE_FORMAT),
        model: model.to_string(),
        effort: Some("low".into()),
        input: vec![
            InputItem::Message {
                role: "system".into(),
                content: vec![ContentPart::InputText(system.into())],
            },
            InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText(user)],
            },
        ],
        conversation_id: conversation_id.to_string(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: Some(Duration::from_secs(30)),
    }
}

/// The unmet criteria, by their own text, or `None` when the reply is not a
/// verdict on every criterion.
pub fn parse_verdict(text: &str, criteria: &[String]) -> Option<Vec<Unmet>> {
    let value = crate::close_check::json_object(text)?;
    let rows = value.get("criteria")?.as_array()?;
    let mut verdicts: Vec<Option<(bool, String)>> = vec![None; criteria.len()];
    for row in rows {
        let id = row.get("id").and_then(Value::as_u64)? as usize;
        let pass = row.get("pass").and_then(Value::as_bool)?;
        let reason = row
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let slot = verdicts.get_mut(id.checked_sub(1)?)?;
        *slot = Some((pass, clip_chars(reason, REASON_CLIP)));
    }
    let mut unmet = Vec::new();
    for (verdict, criterion) in verdicts.into_iter().zip(criteria) {
        match verdict? {
            (true, _) => {}
            (false, reason) => unmet.push(Unmet {
                criterion: criterion.clone(),
                reason,
            }),
        }
    }
    Some(unmet)
}

/// The note that sends the run back, naming each unmet criterion exactly.
pub fn send_back_note(unmet: &[Unmet]) -> String {
    let mut lines =
        vec!["An independent check of the done list found these not met yet:".to_string()];
    lines.extend(unmet.iter().map(row));
    lines.push(
        "Meet each one, looking things up again where you need to, then give the whole answer again."
            .into(),
    );
    lines.join("\n")
}

/// The first line of a reply that ran out of rounds with criteria unmet.
pub fn unmet_banner(unmet: &[Unmet], rounds: u32) -> String {
    let mut lines = vec![format!(
        "NOT MET after {rounds} independent checks of the done list:"
    )];
    lines.extend(unmet.iter().map(row));
    lines.join("\n")
}

fn row(unmet: &Unmet) -> String {
    if unmet.reason.is_empty() {
        format!("- {}", unmet.criterion)
    } else {
        format!("- {} ({})", unmet.criterion, unmet.reason)
    }
}

/// The grading rounds `{config}/judge.toml` sets, [`DEFAULT_ROUNDS`] without one.
pub fn max_rounds(config_dir: &Path) -> u32 {
    let Ok(text) = std::fs::read_to_string(config_dir.join(JUDGE_CONFIG)) else {
        return DEFAULT_ROUNDS;
    };
    let file = crate::config_file::parse(JUDGE_CONFIG, &text, &["max_rounds"]);
    let rounds = file.count("max_rounds", 1, DEFAULT_ROUNDS as usize);
    rounds.min(MAX_ROUNDS as usize) as u32
}

/// A work order's judge checks: the asks a reviewer grades.
pub fn order_criteria(order: &WorkOrder) -> Vec<String> {
    order
        .acceptance
        .iter()
        .filter_map(|check| match check {
            Check::Judge { ask, .. } => Some(ask.clone()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn judge_request_includes_how_to_check_when_a_skill_supplied_it() {
        let req = judge_request(
            "grok-4.3",
            "c1",
            &["the toggle is on".into()],
            "Done.",
            &[],
            &[],
            Some("The Wi-Fi toggle is On."),
        );
        let body = match &req.input[1] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        };
        assert!(
            body.contains("How to check:\nThe Wi-Fi toggle is On."),
            "{body}"
        );
        let bare = judge_request(
            "grok-4.3",
            "c1",
            &["the toggle is on".into()],
            "Done.",
            &[],
            &[],
            None,
        );
        let bare_body = match &bare.input[1] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        };
        assert!(!bare_body.contains("How to check"), "{bare_body}");
    }
}
