//! App self-heal pipeline and local error reports (Order 0.098).
//!
//! Every surfaced error gets a category and fingerprint, optional bounded
//! heal attempts, and a redacted local report. Nothing here sends data
//! off-device. Reports never hold chat, prompts, or file contents.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::diagnostics::redact_for_diagnostics;
use crate::pulse_writer;

/// Cap on stored reports (oldest dropped after this).
pub const REPORT_CAP: usize = 200;
/// Hard cap on heal tries per ingest (never loops).
pub const MAX_HEAL_TRIES: u32 = 3;
/// Backoff between tries, milliseconds. Index = attempt number.
pub const HEAL_BACKOFF_MS: [u64; 3] = [0, 250, 1_000];
/// Store file under the config dir.
pub const STORE_FILE: &str = "error-reports.json";

/// Reports the app's own tests once left in real stores: fingerprint,
/// category, message and stack, as stored.
const TEST_FIXTURES: [(&str, ErrorCategory, &str, &str); 2] = [
    (
        "eacbaae75651e99c",
        ErrorCategory::Ui,
        "boom at [path] [redacted] [email]",
        "stack [path]",
    ),
    (
        "ed204666e9291338",
        ErrorCategory::Tauri,
        "command failed",
        "at src/lib.rs",
    ),
];

/// Where the error came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCategory {
    Panic,
    Tauri,
    Ui,
    LocalModel,
    Download,
    Mcp,
    Routing,
    Tool,
    Settings,
    Other,
}

impl ErrorCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Panic => "panic",
            Self::Tauri => "tauri",
            Self::Ui => "ui",
            Self::LocalModel => "localModel",
            Self::Download => "download",
            Self::Mcp => "mcp",
            Self::Routing => "routing",
            Self::Tool => "tool",
            Self::Settings => "settings",
            Self::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Panic => "Panic",
            Self::Tauri => "App command",
            Self::Ui => "Interface",
            Self::LocalModel => "Local model",
            Self::Download => "Download",
            Self::Mcp => "Connector",
            Self::Routing => "Routing",
            Self::Tool => "Tool",
            Self::Settings => "Settings",
            Self::Other => "Other",
        }
    }
}

/// How a heal finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HealOutcome {
    Healed,
    PartiallyHealed,
    NeedsDev,
}

impl HealOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Healed => "healed",
            Self::PartiallyHealed => "partiallyHealed",
            Self::NeedsDev => "needsDev",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Healed => "Healed",
            Self::PartiallyHealed => "Partially healed",
            Self::NeedsDev => "Needs a dev",
        }
    }
}

/// One bounded heal step that may run for a category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HealAction {
    RestartLocalModel,
    UnloadLocalModel,
    ResumeDownload,
    MarkUrlDead,
    ReconnectMcp,
    DisableMcp,
    FallBackModel,
    ReloadUiPane,
    ResetCorruptSettings,
}

impl HealAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::RestartLocalModel => "Restart local model",
            Self::UnloadLocalModel => "Unload local model",
            Self::ResumeDownload => "Resume download",
            Self::MarkUrlDead => "Mark download URL dead",
            Self::ReconnectMcp => "Reconnect connector",
            Self::DisableMcp => "Disable connector",
            Self::FallBackModel => "Fall back to next model",
            Self::ReloadUiPane => "Reload UI pane",
            Self::ResetCorruptSettings => "Reset corrupt settings from backup",
        }
    }
}

/// One heal try recorded on a report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealAttempt {
    pub at_ms: u64,
    pub action: String,
    pub outcome: HealOutcome,
    pub detail: String,
}

/// Structured local error report. All string fields are redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorReport {
    pub id: String,
    pub fingerprint: String,
    pub category: ErrorCategory,
    pub message: String,
    pub stack: String,
    pub occurred_at_ms: u64,
    pub app_version: String,
    pub commit: String,
    pub os: String,
    pub arch: String,
    pub hardware: String,
    pub heal_attempts: Vec<HealAttempt>,
    pub outcome: HealOutcome,
    /// How many times this fingerprint was seen (grouped).
    pub count: u32,
}

/// Facts supplied at ingest. Never includes chat, prompts, or file bodies.
#[derive(Debug, Clone)]
pub struct IngestInput {
    pub category: ErrorCategory,
    pub message: String,
    pub stack: String,
    pub occurred_at_ms: u64,
    pub app_version: String,
    pub commit: String,
    pub os: String,
    pub arch: String,
    pub hardware: String,
    /// User home for path redaction (`None` still redacts tokens/emails).
    pub home: Option<String>,
}

/// Side effects a playbook may request. Implementations must not weaken
/// safety guards, change settings except corrupt-file reset, or send data
/// off-device.
pub trait HealExecutor {
    fn run(&mut self, action: HealAction) -> Result<(), String>;
}

/// Playbook steps for a category, in order. Empty means needs a dev.
pub fn playbook(category: ErrorCategory) -> &'static [HealAction] {
    match category {
        ErrorCategory::LocalModel => &[
            HealAction::RestartLocalModel,
            HealAction::UnloadLocalModel,
            HealAction::FallBackModel,
        ],
        ErrorCategory::Download => &[HealAction::ResumeDownload, HealAction::MarkUrlDead],
        ErrorCategory::Mcp => &[HealAction::ReconnectMcp, HealAction::DisableMcp],
        ErrorCategory::Routing => &[HealAction::FallBackModel],
        ErrorCategory::Ui => &[HealAction::ReloadUiPane],
        ErrorCategory::Settings => &[HealAction::ResetCorruptSettings],
        ErrorCategory::Panic
        | ErrorCategory::Tauri
        | ErrorCategory::Tool
        | ErrorCategory::Other => &[],
    }
}

/// Redact for an error report: secrets, PII, home paths, then strip leftover
/// absolute path and username-shaped segments. Never intended for chat text.
pub fn redact_for_error_report(input: &str, home: Option<&str>) -> String {
    let mut s = redact_for_diagnostics(input, home);
    s = redact_absolute_paths(&s);
    s = redact_usernames(&s, home);
    s
}

/// Normalize then fingerprint: category + normalized message.
pub fn fingerprint(category: ErrorCategory, message: &str, home: Option<&str>) -> String {
    let norm = normalize_for_fingerprint(message, home);
    let mut h = Sha256::new();
    h.update(category.as_str().as_bytes());
    h.update(b"\0");
    h.update(norm.as_bytes());
    let dig = h.finalize();
    // Short stable id for grouping in the UI.
    hex::encode(&dig[..8])
}

fn normalize_for_fingerprint(message: &str, home: Option<&str>) -> String {
    let mut s = redact_for_error_report(message, home);
    // Collapse runs of digits so "timeout after 12ms" matches "timeout after 99ms".
    let mut out = String::with_capacity(s.len());
    let mut in_digits = false;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            if !in_digits {
                out.push('#');
                in_digits = true;
            }
        } else {
            in_digits = false;
            out.push(ch.to_ascii_lowercase());
        }
    }
    s = out;
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Run the category playbook with bounded retries and backoff metadata.
/// The executor is called at most `MAX_HEAL_TRIES` times; never loops.
pub fn run_playbook(
    category: ErrorCategory,
    executor: &mut dyn HealExecutor,
    now_ms: u64,
    home: Option<&str>,
) -> (Vec<HealAttempt>, HealOutcome) {
    let steps = playbook(category);
    if steps.is_empty() {
        return (
            vec![HealAttempt {
                at_ms: now_ms,
                action: "none".into(),
                outcome: HealOutcome::NeedsDev,
                detail: "No automatic heal for this category.".into(),
            }],
            HealOutcome::NeedsDev,
        );
    }

    let mut attempts = Vec::new();
    let mut healed_any = false;
    let mut failed_any = false;

    for (try_n, action) in steps
        .iter()
        .copied()
        .take(MAX_HEAL_TRIES as usize)
        .enumerate()
    {
        let backoff = HEAL_BACKOFF_MS
            .get(try_n)
            .copied()
            .unwrap_or(*HEAL_BACKOFF_MS.last().unwrap_or(&0));
        let at = now_ms.saturating_add(backoff);
        match executor.run(action) {
            Ok(()) => {
                healed_any = true;
                attempts.push(HealAttempt {
                    at_ms: at,
                    action: action.label().into(),
                    outcome: HealOutcome::Healed,
                    detail: redact_for_error_report("ok", home),
                });
                // First success stops the playbook (bounded, not looping).
                break;
            }
            Err(err) => {
                failed_any = true;
                attempts.push(HealAttempt {
                    at_ms: at,
                    action: action.label().into(),
                    outcome: HealOutcome::NeedsDev,
                    detail: redact_for_error_report(&err, home),
                });
            }
        }
    }

    let outcome = if healed_any && !failed_any {
        HealOutcome::Healed
    } else if healed_any {
        HealOutcome::PartiallyHealed
    } else {
        HealOutcome::NeedsDev
    };
    (attempts, outcome)
}

/// Ingest one error: redact, fingerprint, heal, upsert into the store.
pub fn ingest(
    input: IngestInput,
    store: &mut ReportStore,
    executor: &mut dyn HealExecutor,
) -> ErrorReport {
    let home = input.home.as_deref();
    let message = redact_for_error_report(&input.message, home);
    let stack = redact_for_error_report(&input.stack, home);
    let fp = fingerprint(input.category, &message, home);
    let (heal_attempts, outcome) =
        run_playbook(input.category, executor, input.occurred_at_ms, home);

    if let Some(existing) = store.by_fingerprint_mut(&fp) {
        existing.count = existing.count.saturating_add(1);
        existing.occurred_at_ms = input.occurred_at_ms;
        existing.message = message;
        existing.stack = stack;
        existing.heal_attempts = heal_attempts;
        existing.outcome = outcome;
        existing.app_version = input.app_version;
        existing.commit = input.commit;
        existing.os = input.os;
        existing.arch = input.arch;
        existing.hardware = redact_for_error_report(&input.hardware, home);
        return existing.clone();
    }

    let report = ErrorReport {
        id: new_id(input.occurred_at_ms),
        fingerprint: fp,
        category: input.category,
        message,
        stack,
        occurred_at_ms: input.occurred_at_ms,
        app_version: input.app_version,
        commit: input.commit,
        os: input.os,
        arch: input.arch,
        hardware: redact_for_error_report(&input.hardware, home),
        heal_attempts,
        outcome,
        count: 1,
    };
    store.push(report.clone());
    report
}

fn new_id(at_ms: u64) -> String {
    let mut buf = [0u8; 4];
    let _ = getrandom::fill(&mut buf);
    format!("er-{at_ms}-{}", hex::encode(buf))
}

/// In-memory + on-disk report store under `{config}/error-reports.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportStore {
    pub reports: Vec<ErrorReport>,
}

impl ReportStore {
    pub fn path(config_dir: &Path) -> PathBuf {
        config_dir.join(STORE_FILE)
    }

    pub fn load(config_dir: &Path) -> Self {
        let path = Self::path(config_dir);
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        let path = Self::path(config_dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let body = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        pulse_writer::write_atomic(&path, &body)
    }

    pub fn push(&mut self, report: ErrorReport) {
        self.reports.push(report);
        while self.reports.len() > REPORT_CAP {
            self.reports.remove(0);
        }
    }

    /// Drops the reports in [`TEST_FIXTURES`]; true when there were any. Every
    /// field has to match, because a real error can say "command failed" too.
    pub fn drop_test_fixtures(&mut self) -> bool {
        let before = self.reports.len();
        self.reports.retain(|r| {
            !TEST_FIXTURES.contains(&(&r.fingerprint, r.category, &r.message, &r.stack))
        });
        self.reports.len() != before
    }

    pub fn by_fingerprint_mut(&mut self, fp: &str) -> Option<&mut ErrorReport> {
        self.reports.iter_mut().rev().find(|r| r.fingerprint == fp)
    }

    pub fn get(&self, id: &str) -> Option<&ErrorReport> {
        self.reports.iter().find(|r| r.id == id)
    }

    /// Newest first.
    pub fn list(&self) -> Vec<&ErrorReport> {
        let mut rows: Vec<&ErrorReport> = self.reports.iter().collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.occurred_at_ms));
        rows
    }

    /// Group by fingerprint, newest occurrence first.
    pub fn grouped(&self) -> Vec<&ErrorReport> {
        let mut best: BTreeMap<&str, &ErrorReport> = BTreeMap::new();
        for r in &self.reports {
            match best.get(r.fingerprint.as_str()) {
                Some(prev) if prev.occurred_at_ms >= r.occurred_at_ms => {}
                _ => {
                    best.insert(r.fingerprint.as_str(), r);
                }
            }
        }
        let mut rows: Vec<&ErrorReport> = best.into_values().collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.occurred_at_ms));
        rows
    }

    pub fn export_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|e| e.to_string())
    }

    pub fn export_markdown(&self) -> String {
        let mut out = String::from("# Error reports\n\n");
        out.push_str(
            "Local only. No chat, prompts, or file contents. Paths, usernames, tokens and emails are redacted.\n\n",
        );
        for r in self.list() {
            out.push_str(&report_markdown(r));
            out.push('\n');
        }
        out
    }

    /// Write JSON + Markdown into a zip at `path` for handoff.
    pub fn write_export_zip(&self, path: &Path) -> Result<(), String> {
        let json = self.export_json()?;
        let markdown = self.export_markdown();
        let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("error-reports.json", opts)
            .map_err(|e| e.to_string())?;
        use std::io::Write;
        zip.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
        zip.start_file("error-reports.md", opts)
            .map_err(|e| e.to_string())?;
        zip.write_all(markdown.as_bytes())
            .map_err(|e| e.to_string())?;
        zip.finish().map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// One report as Markdown for handoff.
pub fn report_markdown(r: &ErrorReport) -> String {
    let mut out = format!("## {} · {}\n\n", r.category.label(), r.fingerprint);
    out.push_str(&format!("- **When (ms):** {}\n", r.occurred_at_ms));
    out.push_str(&format!("- **Count:** {}\n", r.count));
    out.push_str(&format!("- **App:** {} ({})\n", r.app_version, r.commit));
    out.push_str(&format!(
        "- **OS:** {} / {} · {}\n",
        r.os, r.arch, r.hardware
    ));
    out.push_str(&format!("- **Outcome:** {}\n", r.outcome.label()));
    out.push_str(&format!("- **Error:** {}\n", r.message));
    if !r.stack.is_empty() {
        out.push_str("\n```\n");
        out.push_str(&r.stack);
        out.push_str("\n```\n");
    }
    if !r.heal_attempts.is_empty() {
        out.push_str("\n### Heal attempts\n\n");
        for a in &r.heal_attempts {
            out.push_str(&format!(
                "- {} · {} — {}\n",
                a.action,
                a.outcome.label(),
                a.detail
            ));
        }
    }
    out.push('\n');
    out
}

fn redact_absolute_paths(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // Unix absolute: /something/...
        if chars[i] == '/'
            && i + 1 < chars.len()
            && chars[i + 1].is_ascii_alphanumeric()
            && !looks_like_url_path(&chars, i)
        {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || "/._-".contains(chars[i]))
            {
                i += 1;
            }
            let span: String = chars[start..i].iter().collect();
            if span.matches('/').count() >= 2
                || span.starts_with("/home/")
                || span.starts_with("/Users/")
            {
                out.push_str("[path]");
                continue;
            }
            out.push_str(&span);
            continue;
        }
        // Windows: C:\Users\...
        if i + 2 < chars.len()
            && chars[i].is_ascii_alphabetic()
            && chars[i + 1] == ':'
            && (chars[i + 2] == '\\' || chars[i + 2] == '/')
        {
            i += 3;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || "\\/._- ".contains(chars[i]))
            {
                i += 1;
            }
            out.push_str("[path]");
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn looks_like_url_path(chars: &[char], slash_at: usize) -> bool {
    // Skip // after http:
    slash_at > 0 && chars[slash_at.saturating_sub(1)] == ':'
}

fn redact_usernames(input: &str, home: Option<&str>) -> String {
    let Some(home) = home.map(str::trim).filter(|h| !h.is_empty()) else {
        return input.to_string();
    };
    let Some(user) = Path::new(home)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| s.len() >= 2)
    else {
        return input.to_string();
    };
    // Replace whole-word username leftovers.
    let mut out = String::new();
    let mut rest = input;
    while let Some(at) = rest.find(user) {
        let before_ok = at == 0 || !rest.as_bytes()[at - 1].is_ascii_alphanumeric();
        let after = at + user.len();
        let after_ok = after >= rest.len() || !rest.as_bytes()[after].is_ascii_alphanumeric();
        out.push_str(&rest[..at]);
        if before_ok && after_ok {
            out.push_str("user");
        } else {
            out.push_str(user);
        }
        rest = &rest[after..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeHeal {
        fails: Vec<HealAction>,
        ran: Vec<HealAction>,
    }

    impl HealExecutor for FakeHeal {
        fn run(&mut self, action: HealAction) -> Result<(), String> {
            self.ran.push(action);
            if self.fails.contains(&action) {
                Err(format!(
                    "failed {} for /home/alice/secret sk-abcdefghijklmnopqrstuv",
                    action.label()
                ))
            } else {
                Ok(())
            }
        }
    }

    fn sample_input(category: ErrorCategory, message: &str) -> IngestInput {
        IngestInput {
            category,
            message: message.into(),
            stack: "at /home/alice/app/src/main.rs:10\nemail alice@example.com".into(),
            occurred_at_ms: 1_700_000_000_000,
            app_version: "3.8.0-beta.1".into(),
            commit: "abc1234".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            hardware: "8 cores".into(),
            home: Some("/home/alice".into()),
        }
    }

    #[test]
    fn fingerprint_groups_same_shape_errors() {
        let a = fingerprint(
            ErrorCategory::Ui,
            "pane crash after 12ms at /home/alice/ui",
            Some("/home/alice"),
        );
        let b = fingerprint(
            ErrorCategory::Ui,
            "pane crash after 99ms at /home/alice/ui",
            Some("/home/alice"),
        );
        assert_eq!(a, b);
        let c = fingerprint(
            ErrorCategory::LocalModel,
            "pane crash after 12ms at /home/alice/ui",
            Some("/home/alice"),
        );
        assert_ne!(a, c);
    }

    #[test]
    fn redaction_strips_paths_tokens_emails_and_usernames() {
        let raw = concat!(
            "Token sk-abcdefghijklmnopqrstuv ",
            "mail alice@example.com ",
            "path /home/alice/Documents/secret.txt ",
            "win C:\\Users\\alice\\AppData\\key.json ",
            "user alice failed"
        );
        let out = redact_for_error_report(raw, Some("/home/alice"));
        assert!(!out.contains("alice@example.com"), "{out}");
        assert!(!out.contains("sk-abcdefghijklmnopqrstuv"), "{out}");
        assert!(!out.contains("/home/alice"), "{out}");
        assert!(!out.contains("C:\\Users\\alice"), "{out}");
        assert!(!out.contains("alice"), "{out}");
    }

    #[test]
    fn report_has_no_chat_prompt_or_file_contents_fields() {
        let json = serde_json::to_value(ErrorReport {
            id: "er-1".into(),
            fingerprint: "deadbeef".into(),
            category: ErrorCategory::Other,
            message: "boom".into(),
            stack: "".into(),
            occurred_at_ms: 1,
            app_version: "1".into(),
            commit: "c".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            hardware: "n/a".into(),
            heal_attempts: vec![],
            outcome: HealOutcome::NeedsDev,
            count: 1,
        })
        .unwrap();
        let obj = json.as_object().unwrap();
        for banned in [
            "chat",
            "prompt",
            "prompts",
            "fileContents",
            "file_contents",
            "turns",
            "messages",
            "includeChat",
        ] {
            assert!(!obj.contains_key(banned), "unexpected field {banned}");
        }
    }

    #[test]
    fn local_model_playbook_heals_on_first_success() {
        let mut fake = FakeHeal {
            fails: vec![],
            ran: vec![],
        };
        let (attempts, outcome) = run_playbook(
            ErrorCategory::LocalModel,
            &mut fake,
            100,
            Some("/home/alice"),
        );
        assert_eq!(outcome, HealOutcome::Healed);
        assert_eq!(fake.ran, vec![HealAction::RestartLocalModel]);
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].outcome, HealOutcome::Healed);
    }

    #[test]
    fn playbook_stops_after_max_tries_and_never_loops() {
        let mut fake = FakeHeal {
            fails: playbook(ErrorCategory::LocalModel).to_vec(),
            ran: vec![],
        };
        let (attempts, outcome) = run_playbook(
            ErrorCategory::LocalModel,
            &mut fake,
            100,
            Some("/home/alice"),
        );
        assert_eq!(outcome, HealOutcome::NeedsDev);
        assert!(fake.ran.len() <= MAX_HEAL_TRIES as usize);
        assert!(attempts.len() <= MAX_HEAL_TRIES as usize);
        for a in &attempts {
            assert!(
                !a.detail.contains("alice") && !a.detail.contains("sk-abcdefghijklmnopqrstuv"),
                "{}",
                a.detail
            );
        }
    }

    #[test]
    fn settings_heal_only_resets_corrupt_file() {
        assert_eq!(
            playbook(ErrorCategory::Settings),
            &[HealAction::ResetCorruptSettings]
        );
    }

    /// No heal action is allowed to change approvals, permission rules, or
    /// safety guards. The settings playbook may only reset a corrupt file.
    #[test]
    fn no_heal_action_targets_approvals_permissions_or_guards() {
        let all = [
            HealAction::RestartLocalModel,
            HealAction::UnloadLocalModel,
            HealAction::ResumeDownload,
            HealAction::MarkUrlDead,
            HealAction::ReconnectMcp,
            HealAction::DisableMcp,
            HealAction::FallBackModel,
            HealAction::ReloadUiPane,
            HealAction::ResetCorruptSettings,
        ];
        for action in all {
            let label = action.label().to_ascii_lowercase();
            assert!(
                !label.contains("approval")
                    && !label.contains("permission")
                    && !label.contains("guard")
                    && !label.contains("always"),
                "heal must not target safety settings: {label}"
            );
        }
        for category in [
            ErrorCategory::Panic,
            ErrorCategory::Tauri,
            ErrorCategory::Ui,
            ErrorCategory::LocalModel,
            ErrorCategory::Download,
            ErrorCategory::Mcp,
            ErrorCategory::Routing,
            ErrorCategory::Tool,
            ErrorCategory::Settings,
            ErrorCategory::Other,
        ] {
            for action in playbook(category) {
                if category == ErrorCategory::Settings {
                    assert_eq!(*action, HealAction::ResetCorruptSettings);
                } else {
                    assert_ne!(*action, HealAction::ResetCorruptSettings);
                }
            }
        }
    }

    #[test]
    fn panic_category_needs_dev_with_no_side_effects() {
        let mut fake = FakeHeal {
            fails: vec![],
            ran: vec![],
        };
        let (_a, outcome) = run_playbook(ErrorCategory::Panic, &mut fake, 1, None);
        assert_eq!(outcome, HealOutcome::NeedsDev);
        assert!(fake.ran.is_empty());
    }

    #[test]
    fn ingest_groups_repeats_and_persists_redacted() {
        let dir = tempfile_dir();
        let mut store = ReportStore::default();
        let mut fake = FakeHeal {
            fails: vec![],
            ran: vec![],
        };
        let first = ingest(
            sample_input(ErrorCategory::Ui, "pane died"),
            &mut store,
            &mut fake,
        );
        let second = ingest(
            sample_input(ErrorCategory::Ui, "pane died"),
            &mut store,
            &mut fake,
        );
        assert_eq!(first.fingerprint, second.fingerprint);
        assert_eq!(second.count, 2);
        assert_eq!(store.reports.len(), 1);
        assert!(!second.stack.contains("alice"));
        assert!(!second.stack.contains("alice@example.com"));
        store.save(&dir).unwrap();
        let loaded = ReportStore::load(&dir);
        assert_eq!(loaded.reports.len(), 1);
        assert_eq!(loaded.reports[0].count, 2);
        let md = loaded.export_markdown();
        assert!(md.contains("No chat"));
        assert!(!md.contains("alice@example.com"));
    }

    #[test]
    fn backoff_table_matches_try_index() {
        assert_eq!(HEAL_BACKOFF_MS.len(), MAX_HEAL_TRIES as usize);
        assert_eq!(HEAL_BACKOFF_MS[0], 0);
        assert!(HEAL_BACKOFF_MS[1] > 0);
        assert!(HEAL_BACKOFF_MS[2] > HEAL_BACKOFF_MS[1]);
    }

    fn tempfile_dir() -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!("gh-self-heal-{}", crate::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
