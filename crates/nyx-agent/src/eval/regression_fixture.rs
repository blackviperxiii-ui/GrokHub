//! Turn a failed real run into a permanent offline regression case.
//!
//! Spans (already redacted at write) plus a named miss become a JSON fixture
//! under `tests/fixtures/regressions/`. The offline runner re-plays the
//! detector on those spans with no network and no model. A scrub check
//! refuses key-shaped text, email, or a real home-folder path before write.

use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::harness::{
    action_loop, append_span, claimed_click_no_change, done_without_criteria, fixture_action_loop,
    read_spans, redact_args, unsupported_assurance, Finding, Span, ACTION_LOOP,
    CLAIMED_CLICK_NO_CHANGE, DONE_WITHOUT_CRITERIA, UNSUPPORTED_ASSURANCE,
};
use nyx_core::outcome::{self, OutcomeResult, REASON_FINDING};
use nyx_core::redact::{holds_secret, redact_for_share};

/// Relative path under the `nyx-agent` crate for committed cases.
pub const REGRESSIONS_DIR: &str = "tests/fixtures/regressions";

/// Built-in recorded stall used by the capture CLI and AC-1 tests.
pub const FIXTURE_ACTION_LOOP: &str = "action_loop";

/// The miss must still fire (permanent detector / failure regression).
pub const EXPECT_PRESENT: &str = "present";
/// The miss must be gone (case fails until the product fix lands).
pub const EXPECT_ABSENT: &str = "absent";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegressionCase {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<CaseSource>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ask: String,
    pub spans: Vec<CaseSpan>,
    pub miss: CaseMiss,
    /// [`EXPECT_PRESENT`] or [`EXPECT_ABSENT`].
    pub expect: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseSource {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub step: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outcome_reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseSpan {
    pub tool: String,
    pub args_redacted: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub claim: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub decision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_changed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseMiss {
    /// Always `"finding"` for detector misses in this first cut.
    pub kind: String,
    pub detector: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseResult {
    pub id: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegressionReport {
    pub passed: usize,
    pub total: usize,
    pub cases: Vec<CaseResult>,
}

/// Absolute path of the committed regressions folder.
pub fn regressions_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(REGRESSIONS_DIR)
}

/// Refuse text that still looks like a key, email, or real home path.
pub fn scrub_check(text: &str) -> Result<(), String> {
    if holds_secret(text) {
        return Err("scrub refused: key-shaped or credential text".into());
    }
    if email_re().is_match(text) {
        return Err("scrub refused: email address".into());
    }
    for caps in home_re().captures_iter(text) {
        let name = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        if !name.eq_ignore_ascii_case("user") {
            return Err(format!("scrub refused: absolute home path for `{name}`"));
        }
    }
    Ok(())
}

/// Scrub every string field on a case; refuse the whole case on a hit.
pub fn scrub_case(case: &mut RegressionCase) -> Result<(), String> {
    case.ask = redact_for_share(&case.ask);
    scrub_check(&case.ask)?;
    scrub_check(&case.id)?;
    scrub_check(&case.expect)?;
    scrub_check(&case.miss.kind)?;
    scrub_check(&case.miss.detector)?;
    if let Some(src) = &mut case.source {
        src.session_id = redact_for_share(&src.session_id);
        src.step = redact_for_share(&src.step);
        scrub_check(&src.session_id)?;
        scrub_check(&src.step)?;
        for reason in &mut src.outcome_reasons {
            *reason = redact_for_share(reason);
            scrub_check(reason)?;
        }
    }
    for span in &mut case.spans {
        span.tool = redact_for_share(&span.tool);
        span.args_redacted = redact_args(&redact_for_share(&span.args_redacted));
        span.result = redact_for_share(&span.result);
        span.claim = redact_for_share(&span.claim);
        span.decision = redact_for_share(&span.decision);
        scrub_check(&span.tool)?;
        scrub_check(&span.args_redacted)?;
        scrub_check(&span.result)?;
        scrub_check(&span.claim)?;
        scrub_check(&span.decision)?;
    }
    Ok(())
}

/// Build a case from session spans and a detector miss.
pub fn case_from_spans(
    session_id: &str,
    spans: &[Span],
    step: Option<&str>,
    detector: &str,
    expect: &str,
    ask: &str,
    outcome_reasons: &[String],
) -> Result<RegressionCase, String> {
    if spans.is_empty() {
        return Err("no spans to capture".into());
    }
    let detector = detector.trim();
    if detector.is_empty() {
        return Err("miss detector is required".into());
    }
    if !known_detector(detector) {
        return Err(format!("unknown detector `{detector}`"));
    }
    let expect = normalize_expect(expect)?;
    let sliced = slice_spans(spans, step)?;
    let step_ref = step
        .map(str::to_string)
        .unwrap_or_else(|| sliced.last().map(|s| s.span_ref()).unwrap_or_default());
    let ask = if ask.trim().is_empty() {
        first_ask(sliced)
    } else {
        ask.trim().to_string()
    };
    let id = case_id(detector, sliced);
    let mut case = RegressionCase {
        id,
        source: Some(CaseSource {
            session_id: session_id.into(),
            step: step_ref,
            outcome_reasons: outcome_reasons.to_vec(),
        }),
        ask,
        spans: sliced.iter().map(CaseSpan::from).collect(),
        miss: CaseMiss {
            kind: "finding".into(),
            detector: detector.into(),
        },
        expect: expect.into(),
    };
    scrub_case(&mut case)?;
    Ok(case)
}

/// Capture from a live config dir's `spans/<session>.jsonl`.
pub fn capture_from_session(
    config_dir: &Path,
    session_id: &str,
    step: Option<&str>,
    miss: Option<&str>,
    expect: &str,
    ask: &str,
) -> Result<RegressionCase, String> {
    let spans = read_spans(config_dir, session_id)?;
    if spans.is_empty() {
        return Err(format!("no spans for session `{session_id}`"));
    }
    let (detector, reasons) = resolve_miss(config_dir, session_id, &spans, miss)?;
    case_from_spans(session_id, &spans, step, &detector, expect, ask, &reasons)
}

/// Capture from a built-in stall fixture (no config dir needed).
pub fn capture_from_builtin(name: &str, expect: &str, ask: &str) -> Result<RegressionCase, String> {
    let (session_id, spans, detector) = match name {
        FIXTURE_ACTION_LOOP => ("fx", fixture_action_loop(), ACTION_LOOP),
        other => return Err(format!("unknown builtin fixture `{other}`")),
    };
    let reasons = vec![format!("{REASON_FINDING}{detector}")];
    case_from_spans(session_id, &spans, None, detector, expect, ask, &reasons)
}

/// Write the case as pretty JSON. Creates `out_dir` when missing.
pub fn write_case(out_dir: &Path, case: &RegressionCase) -> Result<PathBuf, String> {
    let mut clean = case.clone();
    scrub_case(&mut clean)?;
    fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let path = out_dir.join(format!("{}.json", safe_slug(&clean.id)));
    let body = serde_json::to_string_pretty(&clean).map_err(|e| e.to_string())?;
    // Refuse again on the exact bytes about to land on disk.
    scrub_check(&body)?;
    fs::write(&path, format!("{body}\n")).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Load every `*.json` under `dir` (sorted by name).
pub fn load_cases(dir: &Path) -> Result<Vec<RegressionCase>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    paths.sort();
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        scrub_check(&text)?;
        let case: RegressionCase =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        out.push(case);
    }
    Ok(out)
}

/// Run one case offline: materialize spans and ask the named detector.
pub fn run_regression_case(case: &RegressionCase) -> CaseResult {
    let spans = materialize_spans(case);
    let findings = run_detector(&case.miss.detector, &spans);
    let present = findings.iter().any(|f| f.detector == case.miss.detector);
    let passed = match case.expect.as_str() {
        EXPECT_PRESENT => present,
        EXPECT_ABSENT => !present,
        other => {
            return CaseResult {
                id: case.id.clone(),
                passed: false,
                detail: format!("unknown expect `{other}`"),
            };
        }
    };
    let detail = if present {
        format!(
            "miss `{}` present ({} finding{})",
            case.miss.detector,
            findings.len(),
            if findings.len() == 1 { "" } else { "s" }
        )
    } else {
        format!("miss `{}` absent", case.miss.detector)
    };
    CaseResult {
        id: case.id.clone(),
        passed,
        detail,
    }
}

/// Load and run every committed regression case.
pub fn run_regression_fixtures() -> Result<RegressionReport, String> {
    run_regression_dir(&regressions_dir())
}

/// Load and run every case under `dir`.
pub fn run_regression_dir(dir: &Path) -> Result<RegressionReport, String> {
    let cases = load_cases(dir)?;
    let mut results = Vec::with_capacity(cases.len());
    for case in &cases {
        results.push(run_regression_case(case));
    }
    let passed = results.iter().filter(|r| r.passed).count();
    Ok(RegressionReport {
        passed,
        total: results.len(),
        cases: results,
    })
}

/// Seed a temp config dir with the action_loop fixture spans (session `fx`).
pub fn seed_action_loop_session(config_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(config_dir.join("spans")).map_err(|e| e.to_string())?;
    for span in fixture_action_loop() {
        append_span(config_dir, &span)?;
    }
    Ok(())
}

fn materialize_spans(case: &RegressionCase) -> Vec<Span> {
    let session = case
        .source
        .as_ref()
        .map(|s| s.session_id.as_str())
        .unwrap_or("fx");
    case.spans
        .iter()
        .enumerate()
        .map(|(i, cs)| {
            let mut span = Span::deny(session, &cs.tool, &cs.args_redacted, &cs.result, "soft");
            span.ts_ms = (i as u64) + 1;
            span.decision = if cs.decision.is_empty() {
                "allow".into()
            } else {
                cs.decision.clone()
            };
            span.result = cs.result.clone();
            span.claim = cs.claim.clone();
            span.args_redacted = cs.args_redacted.clone();
            span.ui_changed = cs.ui_changed;
            span.chat_id = session.into();
            span.turn = 1;
            span.path = "A".into();
            span
        })
        .collect()
}

fn run_detector(detector: &str, spans: &[Span]) -> Vec<Finding> {
    match detector {
        "action_loop" => action_loop(spans),
        "claimed_click_no_change" => claimed_click_no_change(spans),
        "done_without_criteria" => done_without_criteria(spans),
        "unsupported_assurance" => unsupported_assurance(spans),
        _ => Vec::new(),
    }
}

fn known_detector(name: &str) -> bool {
    matches!(
        name,
        "action_loop"
            | "claimed_click_no_change"
            | "done_without_criteria"
            | "unsupported_assurance"
    )
}

fn normalize_expect(expect: &str) -> Result<&'static str, String> {
    match expect.trim() {
        "" | EXPECT_PRESENT => Ok(EXPECT_PRESENT),
        EXPECT_ABSENT => Ok(EXPECT_ABSENT),
        other => Err(format!(
            "expect must be `{EXPECT_PRESENT}` or `{EXPECT_ABSENT}`, got `{other}`"
        )),
    }
}

fn resolve_miss(
    config_dir: &Path,
    session_id: &str,
    spans: &[Span],
    miss: Option<&str>,
) -> Result<(String, Vec<String>), String> {
    if let Some(name) = miss.map(str::trim).filter(|s| !s.is_empty()) {
        let name = name.strip_prefix(REASON_FINDING).unwrap_or(name);
        if !known_detector(name) {
            return Err(format!("unknown detector `{name}`"));
        }
        return Ok((name.into(), vec![format!("{REASON_FINDING}{name}")]));
    }
    let outcomes = outcome::read_outcomes(config_dir);
    if let Some(hit) = outcomes.iter().rev().find(|o| {
        o.result == OutcomeResult::Failure
            && o.span_ids.iter().any(|id| id.starts_with(session_id))
            && o.reasons.iter().any(|r| r.starts_with(REASON_FINDING))
    }) {
        let detector = hit
            .reasons
            .iter()
            .find_map(|r| r.strip_prefix(REASON_FINDING))
            .unwrap_or("")
            .to_string();
        if known_detector(&detector) {
            return Ok((detector, hit.reasons.clone()));
        }
    }
    // Fall back: first detector that fires on the recorded spans.
    for name in [
        ACTION_LOOP,
        CLAIMED_CLICK_NO_CHANGE,
        DONE_WITHOUT_CRITERIA,
        UNSUPPORTED_ASSURANCE,
    ] {
        if !run_detector(name, spans).is_empty() {
            return Ok((name.into(), vec![format!("{REASON_FINDING}{name}")]));
        }
    }
    Err("no miss given and no detector finding on the session spans".into())
}

fn slice_spans<'a>(spans: &'a [Span], step: Option<&str>) -> Result<&'a [Span], String> {
    let Some(step) = step.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(spans);
    };
    if let Ok(n) = step.parse::<usize>() {
        if n == 0 || n > spans.len() {
            return Err(format!(
                "step index {n} is out of range 1..={}",
                spans.len()
            ));
        }
        return Ok(&spans[..n]);
    }
    let at = spans
        .iter()
        .position(|s| s.span_ref() == step)
        .ok_or_else(|| format!("step `{step}` not found in session spans"))?;
    Ok(&spans[..=at])
}

fn first_ask(spans: &[Span]) -> String {
    spans
        .iter()
        .find(|s| s.decision == "say" && !s.claim.trim().is_empty())
        .map(|s| s.claim.clone())
        .or_else(|| {
            spans
                .iter()
                .find(|s| !s.claim.trim().is_empty() && s.claim != "denied")
                .map(|s| s.claim.clone())
        })
        .unwrap_or_default()
}

fn case_id(detector: &str, spans: &[Span]) -> String {
    let tool = spans
        .iter()
        .rev()
        .find(|s| s.decision == "allow")
        .map(|s| s.tool.as_str())
        .unwrap_or("step");
    format!("reg-{}-{}", safe_slug(detector), safe_slug(tool))
}

fn safe_slug(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if matches!(c, '-' | '_') {
            out.push(c);
        } else {
            out.push('-');
        }
    }
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    out.trim_matches('-').to_string()
}

fn email_re() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)[a-z0-9._%+\-]+@[a-z0-9.\-]+\.[a-z]{2,}").expect("email regex")
    })
}

fn home_re() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[^A-Za-z0-9_])(?:/home|/Users|[A-Za-z]:\\Users)[/\\]+([A-Za-z_][A-Za-z0-9_-]*)")
            .expect("home path regex")
    })
}

impl From<&Span> for CaseSpan {
    fn from(span: &Span) -> Self {
        Self {
            tool: span.tool.clone(),
            args_redacted: span.args_redacted.clone(),
            result: span.result.clone(),
            claim: span.claim.clone(),
            decision: span.decision.clone(),
            ui_changed: span.ui_changed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::fixture_action_loop;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("regfix-{tag}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn case_from_action_loop_fixture_names_miss() {
        let spans = fixture_action_loop();
        let case = case_from_spans(
            "fx",
            &spans,
            None,
            ACTION_LOOP,
            EXPECT_PRESENT,
            "",
            &[format!("{REASON_FINDING}{ACTION_LOOP}")],
        )
        .expect("case");
        assert_eq!(case.miss.detector, ACTION_LOOP);
        assert_eq!(case.expect, EXPECT_PRESENT);
        assert!(case.spans.len() >= 4, "loop fixture spans");
        assert!(!case.spans.iter().any(|s| holds_secret(&s.args_redacted)));
        let result = run_regression_case(&case);
        assert!(result.passed, "{}", result.detail);
    }

    #[test]
    fn action_loop_case_fails_until_spans_are_fixed() {
        let spans = fixture_action_loop();
        let mut case = case_from_spans(
            "fx",
            &spans,
            None,
            ACTION_LOOP,
            EXPECT_ABSENT,
            "click Save until it sticks",
            &[format!("{REASON_FINDING}{ACTION_LOOP}")],
        )
        .expect("case");
        let before = run_regression_case(&case);
        assert!(
            !before.passed,
            "today's code still has the miss: {}",
            before.detail
        );

        // "After the fix": drop the repeated clicks so the loop no longer fires.
        case.spans.truncate(2);
        let after = run_regression_case(&case);
        assert!(after.passed, "fixed spans clear the miss: {}", after.detail);
    }

    #[test]
    fn scrub_rejects_key_shaped() {
        let err = scrub_check("token sk-abcdefghijklmnopqrstuv for api").unwrap_err();
        assert!(err.contains("key-shaped"), "{err}");
    }

    #[test]
    fn scrub_rejects_email() {
        let err = scrub_check(concat!("mail user", "@", "gmail.com please")).unwrap_err();
        assert!(err.contains("email"), "{err}");
    }

    #[test]
    fn scrub_rejects_home_path_and_allows_user() {
        let err = scrub_check("/home/alice/project/file.txt").unwrap_err();
        assert!(err.contains("home path"), "{err}");
        let win = scrub_check(r"C:\Users\alice\Documents\a.txt").unwrap_err();
        assert!(win.contains("home path"), "{win}");
        scrub_check("/home/user/project/file.txt").expect("generic home ok");
    }

    #[test]
    fn written_case_roundtrips_offline() {
        let dir = temp_dir("roundtrip");
        let case =
            capture_from_builtin(FIXTURE_ACTION_LOOP, EXPECT_PRESENT, "").expect("builtin capture");
        let path = write_case(&dir, &case).expect("write");
        assert!(path.exists());
        let loaded = load_cases(&dir).expect("load");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, case.id);
        let result = run_regression_case(&loaded[0]);
        assert!(result.passed, "{}", result.detail);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn capture_from_seeded_session_matches_builtin() {
        let dir = temp_dir("session");
        seed_action_loop_session(&dir).expect("seed");
        let case = capture_from_session(&dir, "fx", None, Some(ACTION_LOOP), EXPECT_PRESENT, "")
            .expect("capture");
        assert_eq!(case.miss.detector, ACTION_LOOP);
        assert!(run_regression_case(&case).passed);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_all_regressions_dir_passes_offline() {
        let report = run_regression_fixtures().expect("run committed");
        assert!(
            report.total >= 1,
            "expected at least one committed regression fixture"
        );
        for case in &report.cases {
            assert!(case.passed, "{}: {}", case.id, case.detail);
        }
    }

    #[test]
    fn write_refuses_dirty_ask() {
        let dir = temp_dir("dirty");
        let mut case =
            capture_from_builtin(FIXTURE_ACTION_LOOP, EXPECT_PRESENT, "").expect("builtin");
        case.ask = concat!("ping user", "@", "gmail.com").into();
        let err = write_case(&dir, &case).unwrap_err();
        assert!(err.contains("email"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
