//! Read ledger and post-turn file/line citation verification for grounded answers.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

/// Nudge appended to failed `read_file`/`grep`/`list_dir` tool outputs so weak
/// models search for real paths instead of guessing.
pub const FAILED_READ_NUDGE: &str =
    "\nThat path failed to read. Use list_dir, glob, or grep to find the real path rather than guessing.";

/// Tools whose successful outputs establish grounded read evidence for files/dirs.
pub fn is_read_lookup_tool(name: &str) -> bool {
    matches!(name, "read_file" | "grep" | "list_dir")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedRead {
    pub path: String,
    pub error: String,
}

/// Ledger of files/directories read vs failed during a single agent run.
#[derive(Debug, Clone, Default)]
pub struct ReadLedger {
    pub successful_reads: BTreeSet<String>,
    pub failed_reads: Vec<FailedRead>,
    pub grep_hits: BTreeSet<String>,
}

impl ReadLedger {
    /// Record a `read_file`, `grep`, or `list_dir` call outcome.
    pub fn note_tool_result(
        &mut self,
        tool: &str,
        arguments: &str,
        workspace: &Path,
        failed: bool,
        output_text: &str,
    ) {
        if !is_read_lookup_tool(tool) {
            return;
        }
        let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
        let raw_path = match tool {
            "read_file" => args.get("target_file").and_then(Value::as_str),
            "grep" | "list_dir" => args.get("path").and_then(Value::as_str),
            _ => None,
        }
        .unwrap_or("")
        .trim();
        let norm = normalize_rel_path(raw_path, workspace);
        if failed {
            self.failed_reads.push(FailedRead {
                path: if norm.is_empty() {
                    raw_path.to_string()
                } else {
                    norm
                },
                error: output_text.lines().next().unwrap_or("").to_string(),
            });
            return;
        }
        if !norm.is_empty() && tool == "read_file" {
            self.successful_reads.insert(norm.clone());
        } else if matches!(tool, "grep" | "list_dir") {
            let dir = if norm.is_empty() {
                ".".to_string()
            } else {
                norm
            };
            self.grep_hits.insert(format!("dir:{dir}"));
        }
        if tool == "grep" {
            for line in output_text.lines() {
                if let Some((file_part, _)) = line.split_once(':') {
                    let fnorm = normalize_rel_path(file_part.trim(), workspace);
                    if !fnorm.is_empty() && !fnorm.contains(' ') {
                        self.grep_hits.insert(fnorm);
                    }
                }
            }
        }
    }

    pub fn any_failed(&self) -> bool {
        !self.failed_reads.is_empty()
    }

    pub fn has_any_read(&self) -> bool {
        !self.successful_reads.is_empty() || !self.grep_hits.is_empty()
    }

    fn covers(&self, rel_path: &str) -> bool {
        self.successful_reads.contains(rel_path) || self.grep_hits.contains(rel_path)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CitationReport {
    /// All normalized `path` or `path:line` citations extracted from the reply.
    pub cited: Vec<String>,
    /// Subset of `cited` that could not be verified against repo/line bounds/ledger.
    pub unverified: Vec<String>,
    /// Subset of `unverified` naming a file that exists, at a line it has,
    /// that this run never read.
    pub unread: Vec<String>,
}

fn path_ref_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?x)
            ([A-Za-z0-9_.\-/\\]+?\.(?:rs|ts|tsx|js|jsx|mjs|cjs|py|toml|json|md|css|html|yaml|yml|sh))
            (?::(\d+))?
            "#,
        )
        .expect("valid path citation regex")
    })
}

fn normalize_slashed(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    s.trim_end_matches('/').to_string()
}

fn normalize_rel_path(raw: &str, workspace: &Path) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let ws_slashed = normalize_slashed(&workspace.to_string_lossy());
    let mut s = normalize_slashed(trimmed);
    if !ws_slashed.is_empty() {
        if let Some(rest) = s.strip_prefix(&format!("{ws_slashed}/")) {
            s = rest.to_string();
        }
    }
    s
}

/// Extract repo file paths and `path:line` citations from `text`.
pub fn extract_citations(text: &str) -> Vec<(String, String, Option<usize>)> {
    let re = path_ref_regex();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for m in re.find_iter(text) {
        let start = m.start();
        let prefix = &text[..start];
        // Ignore URLs (http://foo.com/bar.rs or foo.com/bar) and email-like strings.
        if prefix.ends_with("://")
            || prefix
                .rsplit([' ', '\n', '\r', '\t', '(', '['])
                .next()
                .is_some_and(|tok| tok.contains("://"))
        {
            continue;
        }
        let Some(caps) = re.captures(m.as_str()) else {
            continue;
        };
        let Some(path_m) = caps.get(1) else {
            continue;
        };
        let path_str = normalize_slashed(path_m.as_str());
        if path_str.is_empty() || path_str.starts_with('/') || path_str.contains("..") {
            continue;
        }
        let line = caps.get(2).and_then(|lm| lm.as_str().parse::<usize>().ok());
        let label = match line {
            Some(l) => format!("{path_str}:{l}"),
            None => path_str.clone(),
        };
        if seen.insert(label.clone()) {
            out.push((label, path_str, line));
        }
    }
    out
}

/// Verify cited repo paths and `path:line` refs against `workspace` and optional `ReadLedger`.
pub fn verify_citations(
    text: &str,
    workspace: &Path,
    ledger: Option<&ReadLedger>,
) -> CitationReport {
    let refs = extract_citations(text);
    let mut report = CitationReport::default();
    let enforce_ledger = ledger.is_some_and(|l| l.any_failed() || l.has_any_read());

    for (label, rel_path, line) in refs {
        report.cited.push(label.clone());
        let candidate = workspace.join(&rel_path);
        let Ok(content) = fs::read_to_string(&candidate) else {
            report.unverified.push(label);
            continue;
        };
        if let Some(line_no) = line {
            let total_lines = content.lines().count();
            if line_no == 0 || line_no > total_lines {
                report.unverified.push(label);
                continue;
            }
        }
        if enforce_ledger {
            if let Some(l) = ledger {
                if !l.covers(&rel_path) {
                    report.unread.push(label.clone());
                    report.unverified.push(label);
                }
            }
        }
    }
    report
}

/// AC-6: Stop on ungrounded heavy-skill output if more than half of cited paths fail
/// AC-5, or if the run had a failed read and zero successful reads.
pub fn should_replace_heavy_reply(report: &CitationReport, ledger: &ReadLedger) -> bool {
    if ledger.any_failed() && !ledger.has_any_read() {
        return true;
    }
    if !report.cited.is_empty() && report.unverified.len() * 2 > report.cited.len() {
        return true;
    }
    false
}

/// Short failure replacement shown instead of an ungrounded heavy-skill report.
/// Files missing on disk (or cited past their end) and files this run never
/// read are named apart, so a real file isn't reported as missing.
pub fn ungrounded_failure_message(report: &CitationReport, ledger: &ReadLedger) -> String {
    let mut missing: Vec<String> = report
        .unverified
        .iter()
        .filter(|label| !report.unread.contains(label))
        .cloned()
        .collect();
    if report.unverified.is_empty() {
        for f in &ledger.failed_reads {
            if !missing.contains(&f.path) {
                missing.push(f.path.clone());
            }
        }
    }
    let mut groups = Vec::new();
    if !missing.is_empty() || report.unread.is_empty() {
        groups.push(cited_group(
            &missing,
            "file doesn't exist",
            "files don't exist",
        ));
    }
    if !report.unread.is_empty() {
        groups.push(cited_group(
            &report.unread,
            "file wasn't read in this run",
            "files weren't read in this run",
        ));
    }
    format!("Couldn't ground this walkthrough: {}", groups.join("\n"))
}

fn cited_group(items: &[String], one: &str, many: &str) -> String {
    let n = items.len();
    let mut out = format!("{n} cited {}", if n == 1 { one } else { many });
    if !items.is_empty() {
        out.push(':');
        for item in items {
            out.push_str("\n- ");
            out.push_str(item);
        }
    }
    out
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct UnverifiedEntry {
    reply_sha: String,
    paths: Vec<String>,
}

fn unverified_store_path(config_dir: &Path, conversation_id: &str) -> std::path::PathBuf {
    let hash = grokhub_core::model_download::sha256_hex(conversation_id.as_bytes());
    config_dir
        .join("grounding")
        .join(format!("{}.json", &hash[..32]))
}

/// Persist unverified paths for a reply so reopened transcripts flag it too.
pub fn note_unverified(
    config_dir: &Path,
    conversation_id: &str,
    reply_text: &str,
    paths: &[String],
) {
    if conversation_id.trim().is_empty() || paths.is_empty() || reply_text.trim().is_empty() {
        return;
    }
    let path = unverified_store_path(config_dir, conversation_id);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let reply_sha = grokhub_core::model_download::sha256_hex(reply_text.trim().as_bytes());
    let mut entries: Vec<UnverifiedEntry> = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    entries.retain(|e| e.reply_sha != reply_sha);
    entries.push(UnverifiedEntry {
        reply_sha,
        paths: paths.to_vec(),
    });
    if entries.len() > 64 {
        let drop_n = entries.len() - 64;
        entries.drain(..drop_n);
    }
    if let Ok(json) = serde_json::to_string(&entries) {
        let _ = fs::write(&path, json);
    }
}

/// Look up persisted unverified citation paths for an assistant reply in a reopened chat.
pub fn unverified_for(config_dir: &Path, conversation_id: &str, reply_text: &str) -> Vec<String> {
    if conversation_id.trim().is_empty() || reply_text.trim().is_empty() {
        return Vec::new();
    }
    let path = unverified_store_path(config_dir, conversation_id);
    let entries: Vec<UnverifiedEntry> = fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let reply_sha = grokhub_core::model_download::sha256_hex(reply_text.trim().as_bytes());
    entries
        .into_iter()
        .find(|e| e.reply_sha == reply_sha)
        .map(|e| e.paths)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir()
            .join("grokhub-grounding-tests")
            .join(format!("{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create test dir");
        dir
    }

    #[test]
    fn verify_citations_flags_missing_files_and_past_eof_lines() {
        let ws = scratch("citations");
        let real = ws.join("crates/grokhub-agent/src/run.rs");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, "// line 1\n// line 2\n").unwrap();

        let answer = "Checked `crates/grokhub-agent/src/run.rs:1` and `src/commands.rs:42`.";
        let report = verify_citations(answer, &ws, None);
        assert_eq!(report.unverified, vec!["src/commands.rs:42".to_string()]);

        // Line past EOF (line 99 in 2-line file) is flagged.
        let past_eof = "See `crates/grokhub-agent/src/run.rs:99`.";
        let eof_report = verify_citations(past_eof, &ws, None);
        assert_eq!(
            eof_report.unverified,
            vec!["crates/grokhub-agent/src/run.rs:99".to_string()]
        );

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn failed_read_zero_success_triggers_heavy_replacement() {
        let ws = scratch("zero-reads");
        let mut ledger = ReadLedger::default();
        ledger.note_tool_result(
            "read_file",
            r#"{"target_file":"crates/grokhub-desktop/src/main.rs"}"#,
            &ws,
            true,
            "read crates/grokhub-desktop/src/main.rs: No such file or directory (os error 2)",
        );
        let report = verify_citations(
            "Found bug in `src/commands.rs:42` and `ui/editor.rs:88`.",
            &ws,
            Some(&ledger),
        );
        assert!(should_replace_heavy_reply(&report, &ledger));
        let msg = ungrounded_failure_message(&report, &ledger);
        assert!(msg.starts_with("Couldn't ground this walkthrough:"));
        assert!(msg.contains("src/commands.rs:42"));
        assert!(msg.contains("ui/editor.rs:88"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn ungrounded_message_tells_missing_files_from_files_not_read_this_run() {
        let ws = scratch("missing-vs-unread");
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        fs::write(ws.join("src/b.rs"), "pub fn b() {}\npub fn b2() {}\n").unwrap();
        let mut ledger = ReadLedger::default();
        ledger.note_tool_result(
            "read_file",
            r#"{"target_file":"src/a.rs"}"#,
            &ws,
            false,
            "pub fn a() {}",
        );
        ledger.note_tool_result("list_dir", r#"{"path":"src"}"#, &ws, false, "a.rs\nb.rs");

        let report = verify_citations(
            "Findings:\n- src/a.rs:1 fine\n- src/b.rs:2 unused fn\n- src/gone.rs:4 dead code",
            &ws,
            Some(&ledger),
        );
        assert_eq!(
            report.unverified,
            vec!["src/b.rs:2".to_string(), "src/gone.rs:4".to_string()]
        );
        assert!(should_replace_heavy_reply(&report, &ledger));
        assert_eq!(
            ungrounded_failure_message(&report, &ledger),
            "Couldn't ground this walkthrough: 1 cited file doesn't exist:\n- src/gone.rs:4\n\
             1 cited file wasn't read in this run:\n- src/b.rs:2"
        );

        let unread = verify_citations("See src/b.rs:1 and src/b.rs:2.", &ws, Some(&ledger));
        assert!(should_replace_heavy_reply(&unread, &ledger));
        assert_eq!(
            ungrounded_failure_message(&unread, &ledger),
            "Couldn't ground this walkthrough: 2 cited files weren't read in this run:\n\
             - src/b.rs:1\n- src/b.rs:2"
        );
        let _ = fs::remove_dir_all(&ws);
    }
}
