//! VerifyGate (Spike-3b): at episode end a checker in a fresh context gets
//! the goal, the requirement lines, the episode's evidence list, and the
//! final observation (window list, screenshot hash, or a file check). It
//! never sees the worker's reasoning, its transcript, or the episode view.
//! It answers per-requirement `{"requirements":[...]}` with evidence ids, or
//! the old `{"verdict":"ok"}` / `VERIFY_OK` shape. Code checks that every
//! "met" cites eligible evidence from this episode. Citation problems are
//! sent back at most twice, then rejected with the problem named. The call
//! goes through the router as `background:judge` at a constant low effort.

use sha2::{Digest, Sha256};

use crate::client::{ClientError, ContentPart, InputItem, ModelClient, TextFormat};
use crate::harness::Span;
use crate::route::{
    call_model, CallTokens, ModelCall, BACKGROUND_EFFORT, CLASS_EPISODE, CLASS_JUDGE,
};
use crate::tools::ToolOutput;
use crate::CancelToken;

/// The checker's only instructions.
pub static JUDGE_SYSTEM: std::sync::LazyLock<&'static str> = std::sync::LazyLock::new(|| {
    nyx_core::brand::filled("You are {product}'s VerifyGate. You did not do this task and you do not see how it was done. \
You get the goal, the requirement lines, the episode evidence list, and the final state of the desktop. \
Reply with JSON only: {\"requirements\":[{\"id\":\"r1\",\"status\":\"met\",\"evidence\":[\"e1\"]}],\"reason\":\"\"} \
with one entry per requirement id. status is met, unmet, or unknown. A met requirement cites at least one evidence id from the list. \
The old {\"verdict\":\"ok\",\"reason\":\"\"} or {\"verdict\":\"reject\",\"reason\":\"one short reason\"} is still read.")
});

/// The checker's reply schema, sent when a Grok model answers. The old
/// verdict object is still parsed when a model returns it.
pub const VERIFY_FORMAT: TextFormat = TextFormat {
    name: "verify_gate_verdict",
    schema: r#"{"type":"object","properties":{"requirements":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"status":{"type":"string","enum":["met","unmet","unknown"]},"evidence":{"type":"array","items":{"type":"string"}}},"required":["id","status","evidence"],"additionalProperties":false}},"reason":{"type":"string"}},"required":["requirements","reason"],"additionalProperties":false}"#,
};

/// The checker's last try, after two calls that could not run, goes up the
/// route ladder: it routes as the worker's class (`episode:step`, at the
/// worker's effort) instead of `background:judge`, which never climbs. The
/// router still picks its model and effort. Its input is still only the goal,
/// the requirements, the evidence list, and the observation.
pub const ESCALATED_CLASS: &str = CLASS_EPISODE;
/// The reject reason when the checker still could not run after that.
pub const CHECKER_UNAVAILABLE: &str = "checker unavailable";
/// Citation problems re-ask the checker this many times, then reject.
pub const CITATION_REASKS: u32 = 2;

/// How much of an observation's text the checker gets.
pub const OBSERVATION_CAP: usize = 4_000;
/// How much of a step result an evidence summary keeps.
const EVIDENCE_SUMMARY_CAP: usize = 160;

/// What the desktop looks like after a step: the observation tool's text
/// (window list or geometry), a hash of its screenshot, and an optional
/// file check. The image itself stays with the worker.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Observation {
    pub text: String,
    pub image: Option<String>,
    /// sha256 of the screenshot (or of the text when there is none), hex.
    pub hash: String,
    pub file_check: Option<String>,
}

impl Observation {
    pub fn from_output(out: &ToolOutput) -> Self {
        let mut h = Sha256::new();
        h.update(
            out.image_data_url
                .as_deref()
                .unwrap_or(&out.text)
                .as_bytes(),
        );
        let hash = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        Self {
            text: out.text.clone(),
            image: out.image_data_url.clone(),
            hash,
            file_check: None,
        }
    }

    /// The text form the worker and the checker read.
    pub fn line(&self) -> String {
        let text: String = self.text.chars().take(OBSERVATION_CAP).collect();
        let mut out = format!("{text}\nscreenshot sha256: {}", self.hash);
        if let Some(check) = &self.file_check {
            out.push_str(&format!("\nfile check: {check}"));
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Reject(String),
}

/// One allowed tool step the checker may cite. Ids are `e1..eN`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceItem {
    pub id: String,
    pub step: u32,
    pub tool: String,
    pub summary: String,
    pub hash: String,
    pub ui_changed: Option<bool>,
    /// Episode this step belongs to.
    pub episode: String,
    /// Successful, settled step. Failed or denied steps stay listed so a
    /// citation of them can be named, and they are not eligible.
    pub eligible: bool,
}

/// One requirement line the checker grades.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    pub id: String,
    pub text: String,
}

/// One requirement row from a structured checker reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequirementVerdict {
    pub id: String,
    pub status: String,
    pub evidence: Vec<String>,
}

/// A structured checker reply after JSON parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredReply {
    pub requirements: Vec<RequirementVerdict>,
    pub reason: String,
}

/// How a checker reply was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckerRead {
    /// Old `{"verdict":...}` or `VERIFY_OK` / `REJECT:` text.
    Fallback(Verdict),
    /// Per-requirement rows. Citation checks still run.
    Structured(StructuredReply),
}

pub fn parse_verdict(text: &str) -> Verdict {
    if let Some(verdict) = parse_json_verdict(text) {
        return verdict;
    }
    if nyx_core::verify::has_verify_ok(text) {
        return Verdict::Ok;
    }
    let t = text.trim();
    let reason = t.strip_prefix("REJECT:").unwrap_or(t).trim();
    let reason: String = reason.chars().take(200).collect();
    Verdict::Reject(if reason.is_empty() {
        "the checker gave no reason".into()
    } else {
        reason
    })
}

/// The JSON reply, also when wrapped in a fence or prose. `None` when there is
/// no object with a known verdict, so the text reader takes over.
fn parse_json_verdict(text: &str) -> Option<Verdict> {
    let value = json_object(text)?;
    let verdict = value.get("verdict")?.as_str()?.trim().to_ascii_lowercase();
    let reason: String = value
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .chars()
        .take(200)
        .collect();
    match verdict.as_str() {
        "ok" => Some(Verdict::Ok),
        "reject" => Some(Verdict::Reject(if reason.is_empty() {
            "the checker gave no reason".into()
        } else {
            reason
        })),
        _ => None,
    }
}

fn json_object(text: &str) -> Option<serde_json::Value> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    serde_json::from_str(text.get(start..=end)?).ok()
}

/// Split the goal into requirement lines. A single-line goal is one
/// requirement. Bullet or numbered lines become one requirement each.
pub fn requirements(goal: &str) -> Vec<Requirement> {
    let mut lines: Vec<String> = goal
        .lines()
        .map(requirement_line)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() < 2 {
        let text = goal.trim();
        lines = vec![if text.is_empty() {
            "the goal".into()
        } else {
            text.to_string()
        }];
    }
    lines
        .into_iter()
        .enumerate()
        .map(|(i, text)| Requirement {
            id: format!("r{}", i + 1),
            text,
        })
        .collect()
}

fn requirement_line(line: &str) -> String {
    let t = line.trim();
    let t = t
        .strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .unwrap_or(t);
    let numbered = t.split_once(". ").and_then(|(n, rest)| {
        if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
            Some(rest)
        } else {
            None
        }
    });
    numbered.unwrap_or(t).trim().to_string()
}

/// Episode tool steps as evidence. Successful allowed steps are eligible.
/// Failed or denied steps stay in the list so a citation of them is named.
pub fn evidence_from_trail(trail: &[Span], episode: &str) -> Vec<EvidenceItem> {
    let mut out = Vec::new();
    for span in trail {
        if span.episode != episode {
            continue;
        }
        let Some(step) = step_number(&span.claim) else {
            continue;
        };
        if span.tool == crate::harness::VERIFY_TOOL
            || span.tool == crate::harness::RECOVERY_TOOL
            || span.tool == super::EPISODE_TOOL
        {
            continue;
        }
        let failed = span.decision != "allow" || span.result.starts_with("failed");
        let summary: String = span
            .result
            .replace('\n', " ")
            .chars()
            .take(EVIDENCE_SUMMARY_CAP)
            .collect();
        let mut hasher = Sha256::new();
        hasher.update(summary.as_bytes());
        let hash = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let n = out.len() + 1;
        out.push(EvidenceItem {
            id: format!("e{n}"),
            step,
            tool: span.tool.clone(),
            summary,
            hash,
            ui_changed: span.ui_changed,
            episode: span.episode.clone(),
            eligible: !failed,
        });
    }
    out
}

fn step_number(claim: &str) -> Option<u32> {
    claim.strip_prefix("episode step ")?.parse().ok()
}

/// Read a checker reply. A structured `requirements` object is used when it
/// parses. Anything else falls back to the old verdict reader.
pub fn read_checker(text: &str) -> CheckerRead {
    if let Some(reply) = parse_structured(text) {
        return CheckerRead::Structured(reply);
    }
    CheckerRead::Fallback(parse_verdict(text))
}

fn parse_structured(text: &str) -> Option<StructuredReply> {
    let value = json_object(text)?;
    let rows = value.get("requirements")?.as_array()?;
    let mut requirements = Vec::new();
    for row in rows {
        let id = row.get("id")?.as_str()?.trim().to_string();
        let status = row.get("status")?.as_str()?.trim().to_ascii_lowercase();
        if id.is_empty() || !matches!(status.as_str(), "met" | "unmet" | "unknown") {
            return None;
        }
        let evidence = match row.get("evidence") {
            Some(serde_json::Value::Array(items)) => items
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect(),
            Some(_) => return None,
            None => Vec::new(),
        };
        requirements.push(RequirementVerdict {
            id,
            status,
            evidence,
        });
    }
    let reason: String = value
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .chars()
        .take(200)
        .collect();
    Some(StructuredReply {
        requirements,
        reason,
    })
}

/// Every requirement is present. Every "met" cites at least one evidence id
/// that exists, comes from this episode, and belongs to a successful settled
/// step. Relevance stays the checker's call.
pub fn validate_citations(
    reply: &StructuredReply,
    requirements: &[Requirement],
    evidence: &[EvidenceItem],
    episode: &str,
) -> Result<(), Vec<String>> {
    let mut problems = Vec::new();
    for req in requirements {
        let Some(row) = reply.requirements.iter().find(|r| r.id == req.id) else {
            problems.push(format!("{} is missing", req.id));
            continue;
        };
        if row.status != "met" {
            continue;
        }
        if row.evidence.is_empty() {
            problems.push(format!("{} met with no citation", req.id));
            continue;
        }
        for id in &row.evidence {
            match evidence.iter().find(|e| e.id == *id) {
                None => problems.push(format!("{} cites unknown evidence {id}", req.id)),
                Some(item) if item.episode != episode => {
                    problems.push(format!("{} cites other-episode evidence {id}", req.id))
                }
                Some(item) if !item.eligible => {
                    problems.push(format!("{} cites failed-step evidence {id}", req.id))
                }
                Some(_) => {}
            }
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// Overall verdict from a structured reply whose citations already passed.
pub fn structured_verdict(reply: &StructuredReply, requirements: &[Requirement]) -> Verdict {
    let mut unmet = Vec::new();
    for req in requirements {
        match reply.requirements.iter().find(|r| r.id == req.id) {
            Some(row) if row.status == "met" => {}
            Some(row) => unmet.push(format!("{} {}", req.id, row.status)),
            None => unmet.push(format!("{} missing", req.id)),
        }
    }
    if unmet.is_empty() {
        Verdict::Ok
    } else if reply.reason.is_empty() {
        Verdict::Reject(unmet.join("; "))
    } else {
        Verdict::Reject(reply.reason.clone())
    }
}

/// Short per-requirement line for the verify span.
pub fn requirement_line_result(reply: &StructuredReply) -> String {
    reply
        .requirements
        .iter()
        .map(|r| {
            if r.evidence.is_empty() {
                format!("{}:{}", r.id, r.status)
            } else {
                format!("{}:{}:{}", r.id, r.status, r.evidence.join(","))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn citation_reject(problems: &[String]) -> Verdict {
    let named: String = problems.join("; ").chars().take(200).collect();
    Verdict::Reject(if named.is_empty() {
        "citation check failed".into()
    } else {
        named
    })
}

/// Append a used skill's `## Verification` text to the goal the checker sees.
/// Requirements stay parsed from the original goal.
pub fn goal_with_how_to_check(goal: &str, how: Option<&str>) -> String {
    match how.map(str::trim).filter(|text| !text.is_empty()) {
        Some(how) => format!("{goal}\n\nHow to check:\n{how}"),
        None => goal.to_string(),
    }
}

fn checker_user_text(
    goal: &str,
    obs: &Observation,
    requirements: &[Requirement],
    evidence: &[EvidenceItem],
    citation_note: Option<&str>,
) -> String {
    let mut out = format!("Goal:\n{goal}\n\nRequirements:\n");
    for req in requirements {
        out.push_str(&format!("{}: {}\n", req.id, req.text));
    }
    out.push_str("\nEvidence:\n");
    if evidence.is_empty() {
        out.push_str("(none)\n");
    } else {
        for item in evidence {
            let ui = match item.ui_changed {
                Some(true) => "true",
                Some(false) => "false",
                None => "unknown",
            };
            let flag = if item.eligible { "ok" } else { "failed" };
            out.push_str(&format!(
                "{} step={} tool={} {flag} ui_changed={ui} hash={} summary={:?}\n",
                item.id, item.step, item.tool, item.hash, item.summary
            ));
        }
    }
    out.push_str(&format!("\nFinal observation:\n{}", obs.line()));
    if let Some(note) = citation_note {
        out.push_str(&format!(
            "\n\nCitation problems:\n{note}\nReply again with valid citations."
        ));
    }
    out
}

/// The checker's call: its own system line, then the goal, requirements,
/// evidence, and the final observation. Nothing else goes in.
pub fn verify_call(model: &str, goal: &str, obs: &Observation, conversation_id: &str) -> ModelCall {
    verify_call_at(
        model,
        CLASS_JUDGE,
        Some(BACKGROUND_EFFORT),
        goal,
        obs,
        conversation_id,
    )
}

/// [`verify_call`] routed as `class` at `effort` (the last try uses
/// [`ESCALATED_CLASS`] and the worker's effort).
pub fn verify_call_at(
    model: &str,
    class: &str,
    effort: Option<&str>,
    goal: &str,
    obs: &Observation,
    conversation_id: &str,
) -> ModelCall {
    verify_call_with(
        model,
        class,
        effort,
        goal,
        obs,
        conversation_id,
        &requirements(goal),
        &[],
        None,
    )
}

/// Checker call that includes the requirement lines and the evidence list.
pub fn verify_call_with(
    model: &str,
    class: &str,
    effort: Option<&str>,
    goal: &str,
    obs: &Observation,
    conversation_id: &str,
    requirements: &[Requirement],
    evidence: &[EvidenceItem],
    citation_note: Option<&str>,
) -> ModelCall {
    let input = vec![
        InputItem::Message {
            role: "system".into(),
            content: vec![ContentPart::InputText((*JUDGE_SYSTEM).into())],
        },
        InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(checker_user_text(
                goal,
                obs,
                requirements,
                evidence,
                citation_note,
            ))],
        },
    ];
    ModelCall::xai(model, effort, class, conversation_id, input).with_text_format(VERIFY_FORMAT)
}

pub fn verify_gate(
    client: &dyn ModelClient,
    call: &ModelCall,
    cancel: &CancelToken,
) -> Result<(Verdict, CallTokens), ClientError> {
    let (text, tokens) = verify_text(client, call, cancel)?;
    Ok((parse_verdict(&text), tokens))
}

/// Raw checker text, so the kernel can run citation checks.
pub fn verify_text(
    client: &dyn ModelClient,
    call: &ModelCall,
    cancel: &CancelToken,
) -> Result<(String, CallTokens), ClientError> {
    let routed = call_model(client, call, cancel)?;
    Ok((routed.out.text, routed.tokens))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::Span;

    fn item(id: &str, episode: &str, eligible: bool) -> EvidenceItem {
        EvidenceItem {
            id: id.into(),
            step: 1,
            tool: "click".into(),
            summary: "click ok".into(),
            hash: "abc".into(),
            ui_changed: Some(true),
            episode: episode.into(),
            eligible,
        }
    }

    fn reqs() -> Vec<Requirement> {
        vec![Requirement {
            id: "r1".into(),
            text: "Turn on Wi-Fi".into(),
        }]
    }

    fn met(ids: &[&str]) -> StructuredReply {
        StructuredReply {
            requirements: vec![RequirementVerdict {
                id: "r1".into(),
                status: "met".into(),
                evidence: ids.iter().map(|s| (*s).to_string()).collect(),
            }],
            reason: String::new(),
        }
    }

    #[test]
    fn json_verdicts_parse_with_or_without_a_fence() {
        assert_eq!(
            parse_verdict(r#"{"verdict":"ok","reason":""}"#),
            Verdict::Ok
        );
        assert_eq!(
            parse_verdict(
                "```json\n{\"verdict\":\"reject\",\"reason\":\"the file is still there\"}\n```"
            ),
            Verdict::Reject("the file is still there".into())
        );
        assert_eq!(
            parse_verdict(r#"{"verdict":"reject","reason":"  "}"#),
            Verdict::Reject("the checker gave no reason".into())
        );
        // An unknown verdict falls through to the text reader, which rejects.
        assert!(matches!(
            parse_verdict(r#"{"verdict":"maybe"}"#),
            Verdict::Reject(_)
        ));
    }

    #[test]
    fn the_checker_call_asks_for_the_strict_verdict_schema() {
        let obs = Observation::from_output(&ToolOutput::ok("windows: Settings"));
        let call = verify_call("grok-4.3", "open settings", &obs, "ep");
        assert_eq!(call.text_format, Some(VERIFY_FORMAT));
        assert_eq!(call.request().text_format, Some(VERIFY_FORMAT));
    }

    #[test]
    fn verdicts_need_verify_ok_and_keep_the_reason() {
        assert_eq!(parse_verdict("VERIFY_OK"), Verdict::Ok);
        assert_eq!(
            parse_verdict("REJECT: the file is still there"),
            Verdict::Reject("the file is still there".into())
        );
        assert_eq!(
            parse_verdict("looks fine"),
            Verdict::Reject("looks fine".into())
        );
        assert_eq!(
            parse_verdict("  "),
            Verdict::Reject("the checker gave no reason".into())
        );
    }

    #[test]
    fn observation_hashes_the_screenshot_not_the_text() {
        let mut out = ToolOutput::ok("windows: Settings");
        let a = Observation::from_output(&out);
        assert_eq!(a.hash.len(), 64);
        out.image_data_url = Some("data:image/png;base64,AAAA".into());
        let b = Observation::from_output(&out);
        assert_ne!(a.hash, b.hash);
        assert!(
            b.line()
                .starts_with("windows: Settings\nscreenshot sha256: "),
            "{}",
            b.line()
        );
        assert!(
            !b.line().contains("base64"),
            "the checker never gets the image"
        );
    }

    #[test]
    fn citation_validation_table() {
        let here = "ep-here";
        let evidence = vec![
            item("e1", here, true),
            item("e2", here, false),
            item("e3", "ep-other", true),
        ];
        let req = reqs();
        assert_eq!(
            validate_citations(&met(&["e1"]), &req, &evidence, here),
            Ok(())
        );
        assert_eq!(
            validate_citations(&met(&[]), &req, &evidence, here),
            Err(vec!["r1 met with no citation".into()])
        );
        assert_eq!(
            validate_citations(&met(&["e9"]), &req, &evidence, here),
            Err(vec!["r1 cites unknown evidence e9".into()])
        );
        assert_eq!(
            validate_citations(&met(&["e2"]), &req, &evidence, here),
            Err(vec!["r1 cites failed-step evidence e2".into()])
        );
        assert_eq!(
            validate_citations(&met(&["e3"]), &req, &evidence, here),
            Err(vec!["r1 cites other-episode evidence e3".into()])
        );
        let missing = StructuredReply {
            requirements: vec![],
            reason: String::new(),
        };
        assert_eq!(
            validate_citations(&missing, &req, &evidence, here),
            Err(vec!["r1 is missing".into()])
        );
    }

    #[test]
    fn old_verdict_and_unparseable_structured_replies_fall_back() {
        assert_eq!(
            read_checker(r#"{"verdict":"ok","reason":""}"#),
            CheckerRead::Fallback(Verdict::Ok)
        );
        assert_eq!(
            read_checker("VERIFY_OK"),
            CheckerRead::Fallback(Verdict::Ok)
        );
        assert_eq!(
            read_checker(r#"{"requirements":"nope"}"#),
            CheckerRead::Fallback(Verdict::Reject(r#"{"requirements":"nope"}"#.into()))
        );
        match read_checker(
            r#"{"requirements":[{"id":"r1","status":"met","evidence":["e1"]}],"reason":""}"#,
        ) {
            CheckerRead::Structured(reply) => {
                assert_eq!(reply.requirements[0].evidence, vec!["e1".to_string()]);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn two_citation_rounds_then_reject_names_the_problem() {
        let replies = [
            r#"{"requirements":[{"id":"r1","status":"met","evidence":[]}],"reason":""}"#,
            r#"{"requirements":[{"id":"r1","status":"met","evidence":["e9"]}],"reason":""}"#,
            r#"{"requirements":[{"id":"r1","status":"met","evidence":[]}],"reason":""}"#,
        ];
        let evidence = vec![item("e1", "ep-here", true)];
        let req = reqs();
        let mut n = 0usize;
        let verdict = loop {
            match read_checker(replies[n]) {
                CheckerRead::Fallback(v) => break v,
                CheckerRead::Structured(reply) => {
                    match validate_citations(&reply, &req, &evidence, "ep-here") {
                        Ok(()) => break structured_verdict(&reply, &req),
                        Err(problems) => {
                            if n as u32 >= CITATION_REASKS {
                                break citation_reject(&problems);
                            }
                            n += 1;
                        }
                    }
                }
            }
        };
        assert_eq!(n as u32, CITATION_REASKS);
        assert_eq!(verdict, Verdict::Reject("r1 met with no citation".into()));
    }

    #[test]
    fn a_single_line_goal_is_one_requirement_and_bullets_split() {
        let one = requirements("Turn on Wi-Fi in Settings");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].id, "r1");
        assert_eq!(one[0].text, "Turn on Wi-Fi in Settings");
        let many = requirements("- Open Settings\n- Turn on Wi-Fi");
        assert_eq!(
            many.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
            vec!["Open Settings", "Turn on Wi-Fi"]
        );
    }

    #[test]
    fn evidence_lists_successful_and_failed_steps_from_this_episode() {
        let mut ok = Span::deny("chat", "click", "{}", "click ok", "soft");
        ok.decision = "allow".into();
        ok.claim = "episode step 1".into();
        ok.episode = "ep-here".into();
        ok.ui_changed = Some(true);
        let mut bad = Span::deny("chat", "click", "{}", "failed: gone", "soft");
        bad.decision = "allow".into();
        bad.claim = "episode step 2".into();
        bad.episode = "ep-here".into();
        let mut other = Span::deny("chat", "click", "{}", "click ok", "soft");
        other.decision = "allow".into();
        other.claim = "episode step 1".into();
        other.episode = "ep-other".into();
        let items = evidence_from_trail(&[ok, bad, other], "ep-here");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "e1");
        assert!(items[0].eligible);
        assert_eq!(items[1].id, "e2");
        assert!(!items[1].eligible);
        assert_eq!(items[0].hash.len(), 64);
    }

    #[test]
    fn the_checker_prompt_keeps_goal_and_final_observation_and_adds_evidence() {
        let obs = Observation::from_output(&ToolOutput::ok("windows: Settings"));
        let evidence = vec![item("e1", "ep", true)];
        let call = verify_call_with(
            "grok-4.3",
            CLASS_JUDGE,
            Some(BACKGROUND_EFFORT),
            "Turn on Wi-Fi in Settings",
            &obs,
            "ep",
            &requirements("Turn on Wi-Fi in Settings"),
            &evidence,
            None,
        );
        let body = match &call.request().input[1] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        };
        assert!(body.contains("Goal:\nTurn on Wi-Fi in Settings"), "{body}");
        assert!(
            body.contains("Final observation:\nwindows: Settings\nscreenshot sha256: "),
            "{body}"
        );
        assert!(body.contains("e1 step=1 tool=click"), "{body}");
        assert!(!body.contains("base64"), "{body}");
    }

    #[test]
    fn how_to_check_joins_the_goal_and_leaves_requirements_alone() {
        assert_eq!(
            goal_with_how_to_check("Turn on Wi-Fi", None),
            "Turn on Wi-Fi"
        );
        let goal = goal_with_how_to_check("Turn on Wi-Fi", Some("Confirm the toggle is on."));
        assert_eq!(
            goal,
            "Turn on Wi-Fi\n\nHow to check:\nConfirm the toggle is on."
        );
        let reqs = requirements("Turn on Wi-Fi");
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].id, "r1");
        assert_eq!(reqs[0].text, "Turn on Wi-Fi");
        let obs = Observation::from_output(&ToolOutput::ok("windows: Settings"));
        let call = verify_call_with(
            "grok-4.3",
            CLASS_JUDGE,
            Some(BACKGROUND_EFFORT),
            &goal,
            &obs,
            "ep",
            &requirements("Turn on Wi-Fi"),
            &[],
            None,
        );
        let body = match &call.request().input[1] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        };
        assert!(
            body.contains("Goal:\nTurn on Wi-Fi\n\nHow to check:\nConfirm the toggle is on."),
            "{body}"
        );
        assert!(body.contains("Requirements:\n"), "{body}");
        assert!(
            !body.contains("- r1: Confirm the toggle"),
            "requirements stay from the original goal: {body}"
        );
    }
}
