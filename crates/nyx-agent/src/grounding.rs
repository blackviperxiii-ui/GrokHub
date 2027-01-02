//! Read ledger and post-turn file/line citation verification for grounded answers.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

/// Nudge appended to failed `read_file`/`grep`/`list_dir` tool outputs so weak
/// models search for real paths instead of guessing.
pub const FAILED_READ_NUDGE: &str =
    "\nThat path failed to read. Use list_dir, glob, or grep to find the real path rather than guessing.";

/// Whether a failed `name` call in `session` gets [`FAILED_READ_NUDGE`]. A
/// project chat gets it only when the path itself is wrong: missing, or a
/// file where a folder belongs and the reverse.
pub(crate) fn wants_path_hint(
    session: &str,
    workspace: &Path,
    name: &str,
    arguments: &str,
) -> bool {
    if !crate::code_guard::is_project_chat(session) {
        return true;
    }
    let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let field = if name == "read_file" {
        "target_file"
    } else {
        "path"
    };
    let raw = args.get(field).and_then(Value::as_str).unwrap_or("").trim();
    if raw.is_empty() {
        return false;
    }
    let Ok(path) = crate::tools::reach(workspace, raw) else {
        return false;
    };
    match fs::metadata(path) {
        Ok(meta) => match name {
            "read_file" => meta.is_dir(),
            "list_dir" => !meta.is_dir(),
            _ => false,
        },
        Err(err) => matches!(
            err.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ),
    }
}

/// Tools whose successful outputs establish grounded read evidence for files/dirs.
pub fn is_read_lookup_tool(name: &str) -> bool {
    matches!(name, "read_file" | "grep" | "list_dir")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedRead {
    pub path: String,
    pub error: String,
}

/// Ledger of files/directories read, written, touched, vs failed during a single agent run.
#[derive(Debug, Clone, Default)]
pub struct ReadLedger {
    pub successful_reads: BTreeSet<String>,
    pub failed_reads: Vec<FailedRead>,
    pub grep_hits: BTreeSet<String>,
    /// Directories and repo roots touched or created during this run.
    pub touched_roots: BTreeSet<PathBuf>,
    /// Files created/written/edited during this run (kept apart from `successful_reads`
    /// so `has_any_read()` still reflects read lookups only).
    pub written_paths: BTreeSet<PathBuf>,
    /// Canonical/normalized paths of files read via `read_file` or hit via `grep`.
    pub successful_abs: BTreeSet<PathBuf>,
}

fn canonical_or_norm(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let s = normalize_slashed(&path.to_string_lossy());
    if s.is_empty() {
        path.to_path_buf()
    } else {
        PathBuf::from(s)
    }
}

fn repo_root_for(dir: &Path) -> Option<PathBuf> {
    let mut cur = dir;
    for _ in 0..6 {
        if cur.join(".git").exists()
            || cur.join("Cargo.toml").is_file()
            || cur.join("package.json").is_file()
            || cur.join("pyproject.toml").is_file()
        {
            return Some(canonical_or_norm(cur));
        }
        cur = cur.parent()?;
    }
    None
}

fn resolve_against(raw: &str, workspace: &Path) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
        nyx_core::user_home().map_or_else(|| PathBuf::from(trimmed), |h| h.join(rest))
    } else if trimmed == "~" {
        nyx_core::user_home().unwrap_or_else(|| PathBuf::from(trimmed))
    } else {
        let p = Path::new(trimmed);
        if p.is_absolute() || is_windows_drive_path(trimmed) {
            p.to_path_buf()
        } else if !workspace.as_os_str().is_empty() {
            workspace.join(p)
        } else {
            p.to_path_buf()
        }
    };
    Some(expanded)
}

fn is_windows_drive_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

impl ReadLedger {
    /// Record a directory (or parent of a file) and its detected repo root.
    pub fn note_root(&mut self, dir: &Path) {
        if dir.as_os_str().is_empty() {
            return;
        }
        let target = if dir.is_dir() {
            dir
        } else if dir.is_file() {
            match dir.parent().filter(|p| !p.as_os_str().is_empty()) {
                Some(parent) => parent,
                None => return,
            }
        } else {
            return;
        };
        let canon = canonical_or_norm(target);
        if let Some(root) = repo_root_for(&canon) {
            self.touched_roots.insert(root);
        }
        self.touched_roots.insert(canon);
        self.touched_roots.insert(target.to_path_buf());
    }

    /// Record a file created, written, or edited during this run.
    pub fn note_write(&mut self, raw_path: &str, workspace: &Path) {
        let Some(resolved) = resolve_against(raw_path, workspace) else {
            return;
        };
        let canon = canonical_or_norm(&resolved);
        self.written_paths.insert(canon.clone());
        self.written_paths.insert(resolved.clone());
        if let Some(parent) = resolved.parent().filter(|p| !p.as_os_str().is_empty()) {
            self.note_root(parent);
        }
        if let Some(parent) = canon.parent().filter(|p| !p.as_os_str().is_empty()) {
            self.note_root(parent);
        }
    }

    /// Scan a shell tool call's arguments for `working_directory`, `cd`, `mkdir`,
    /// `git init`, `git clone`, and mentioned absolute paths, recording existing roots.
    pub fn note_shell_command(&mut self, arguments: &str, workspace: &Path) {
        let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
        if let Some(wd) = args
            .get("working_directory")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(resolved) = resolve_against(wd, workspace) {
                self.note_root(&resolved);
            }
        }
        let Some(cmd) = args.get("command").and_then(Value::as_str) else {
            return;
        };
        self.note_mentioned_paths(cmd);
        let tokens = split_shell_tokens(cmd);
        let mut i = 0;
        while i < tokens.len() {
            let low = tokens[i].to_ascii_lowercase();
            let candidate = match low.as_str() {
                "cd" | "pushd" | "set-location" => tokens.get(i + 1).map(String::as_str),
                "mkdir" | "md" => {
                    let mut j = i + 1;
                    while j < tokens.len() && tokens[j].starts_with('-') {
                        j += 1;
                    }
                    tokens.get(j).map(String::as_str)
                }
                "git" => match tokens.get(i + 1).map(|s| s.to_ascii_lowercase()).as_deref() {
                    Some("init") => {
                        let mut j = i + 2;
                        while j < tokens.len() && tokens[j].starts_with('-') {
                            j += 1;
                        }
                        tokens.get(j).map(String::as_str)
                    }
                    Some("clone") => {
                        // Last non-flag argument after `git clone <url> [<dir>]`.
                        let mut args_after = Vec::new();
                        let mut j = i + 2;
                        while j < tokens.len() && !is_shell_sep(&tokens[j]) {
                            if !tokens[j].starts_with('-') {
                                args_after.push(tokens[j].as_str());
                            }
                            j += 1;
                        }
                        if args_after.len() >= 2 {
                            args_after.last().copied()
                        } else {
                            None
                        }
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some(raw) = candidate {
                if !is_shell_sep(raw) {
                    if let Some(resolved) = resolve_against(raw, workspace) {
                        self.note_root(&resolved);
                    }
                }
            }
            i += 1;
        }
    }

    /// Record any existing directories (or parents of existing files) mentioned by
    /// absolute path in `text`.
    pub fn note_mentioned_paths(&mut self, text: &str) {
        for root in extract_mentioned_roots(text) {
            self.note_root(&root);
        }
    }

    /// Record a `read_file`, `grep`, `list_dir`, or `glob` call outcome.
    pub fn note_tool_result(
        &mut self,
        tool: &str,
        arguments: &str,
        workspace: &Path,
        failed: bool,
        output_text: &str,
    ) {
        let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
        if tool == "glob" {
            if !failed {
                let raw = args
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if let Some(resolved) = resolve_against(raw, workspace) {
                    self.note_root(&resolved);
                } else {
                    self.note_root(workspace);
                }
            }
            return;
        }
        if !is_read_lookup_tool(tool) {
            return;
        }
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
        let resolved_base = resolve_against(raw_path, workspace);
        if let Some(ref resolved) = resolved_base {
            self.note_root(resolved);
        } else {
            self.note_root(workspace);
        }
        if !norm.is_empty() && tool == "read_file" {
            self.successful_reads.insert(norm.clone());
            if let Some(ref resolved) = resolved_base {
                self.successful_abs.insert(canonical_or_norm(resolved));
                self.successful_abs.insert(resolved.clone());
            }
        } else if matches!(tool, "grep" | "list_dir") {
            let dir = if norm.is_empty() {
                ".".to_string()
            } else {
                norm
            };
            self.grep_hits.insert(format!("dir:{dir}"));
        }
        if tool == "grep" {
            let search_root = resolved_base
                .as_deref()
                .filter(|p| p.is_dir())
                .unwrap_or(workspace);
            for line in output_text.lines() {
                if let Some((file_part, _)) = line.split_once(':') {
                    let trimmed = file_part.trim();
                    let fnorm = normalize_rel_path(trimmed, workspace);
                    if !fnorm.is_empty() && !fnorm.contains(' ') {
                        self.grep_hits.insert(fnorm);
                    }
                    if !trimmed.is_empty() && !trimmed.contains(' ') {
                        if let Some(abs) = resolve_against(trimmed, search_root) {
                            let canon = canonical_or_norm(&abs);
                            if canon.is_file() {
                                self.successful_abs.insert(canon.clone());
                                self.successful_abs.insert(abs);
                                self.note_root(&canon);
                            }
                        }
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

    fn covers_resolved(&self, rel_path: &str, candidate: &Path) -> bool {
        if self.covers(rel_path) {
            return true;
        }
        let canon = canonical_or_norm(candidate);
        if self.written_paths.contains(candidate)
            || self.written_paths.contains(&canon)
            || self.successful_abs.contains(candidate)
            || self.successful_abs.contains(&canon)
        {
            return true;
        }
        for root in &self.touched_roots {
            if let Ok(stripped) = canon.strip_prefix(root) {
                let s = normalize_slashed(&stripped.to_string_lossy());
                if !s.is_empty() && self.covers(&s) {
                    return true;
                }
            }
        }
        false
    }
}

fn is_shell_sep(tok: &str) -> bool {
    matches!(tok, "&&" | "||" | ";" | "|")
}

fn split_shell_tokens(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => {
                quote = None;
            }
            Some(_) => {
                cur.push(c);
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
            }
            None if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None if c == ';' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                out.push(";".to_string());
            }
            None if c == '&' || c == '|' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                if chars.peek() == Some(&c) {
                    chars.next();
                    out.push(format!("{c}{c}"));
                } else {
                    out.push(c.to_string());
                }
            }
            None => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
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

fn abs_path_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?x)
            (?P<win>[A-Za-z]:[\\/][^\s`"'<>|*?]+)
            |
            (?:^|[\s`"'(\[])(?P<unix>/[^\s`"'<>|*?\)\]]+)
            "#,
        )
        .expect("valid absolute path regex")
    })
}

/// Extract existing directories (or parents of existing files) referenced by
/// absolute Unix or Windows paths in `text`.
pub fn extract_mentioned_roots(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for caps in abs_path_regex().captures_iter(text) {
        let Some(raw_m) = caps.name("win").or_else(|| caps.name("unix")) else {
            continue;
        };
        let raw = raw_m
            .as_str()
            .trim_end_matches(['.', ',', ';', ':', ')', ']', '}', '`', '"', '\'']);
        if raw.is_empty() || raw == "/" || raw.starts_with("//") {
            continue;
        }
        // Ignore `:line` suffix on Unix/Windows absolute paths (e.g. `/tmp/a/b.rs:12`).
        let cleaned = strip_line_suffix(raw);
        let p = Path::new(cleaned);
        let dir = if p.is_dir() {
            Some(p.to_path_buf())
        } else if p.is_file() {
            p.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(Path::to_path_buf)
        } else {
            None
        };
        let Some(dir) = dir else {
            continue;
        };
        let canon = canonical_or_norm(&dir);
        if let Some(root) = repo_root_for(&canon) {
            if seen.insert(root.clone()) {
                out.push(root);
            }
        }
        if seen.insert(canon.clone()) {
            out.push(canon);
        }
    }
    out
}

fn strip_line_suffix(raw: &str) -> &str {
    // Strip a trailing `:123` (or `:123:45`) only when it is not the Windows drive colon.
    let mut s = raw;
    for _ in 0..2 {
        let Some((head, tail)) = s.rsplit_once(':') else {
            break;
        };
        if head.len() <= 1 {
            break;
        }
        if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
            s = head;
        } else {
            break;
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
        // Ignore the tail of a Windows absolute path (e.g. `C:\path\to\SPEC.md`).
        let pb = prefix.as_bytes();
        if pb.len() >= 2
            && pb[pb.len() - 1] == b':'
            && pb[pb.len() - 2].is_ascii_alphabetic()
            && m.as_str().starts_with(['\\', '/'])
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

/// Verify cited repo paths and `path:line` refs against `workspace`, every
/// root touched in `ledger`, and any absolute paths mentioned in `text`.
pub fn verify_citations(
    text: &str,
    workspace: &Path,
    ledger: Option<&ReadLedger>,
) -> CitationReport {
    let refs = extract_citations(text);
    let mut report = CitationReport::default();
    let enforce_ledger = ledger.is_some_and(|l| l.any_failed() || l.has_any_read());

    let mut roots: Vec<PathBuf> = Vec::new();
    let mut seen_roots = BTreeSet::new();
    let mut push_root = |r: PathBuf| {
        if r.as_os_str().is_empty() {
            return;
        }
        if seen_roots.insert(r.clone()) {
            roots.push(r);
        }
    };
    if !workspace.as_os_str().is_empty() {
        push_root(workspace.to_path_buf());
        push_root(canonical_or_norm(workspace));
    }
    if let Some(l) = ledger {
        for r in &l.touched_roots {
            push_root(r.clone());
        }
    }
    for r in extract_mentioned_roots(text) {
        push_root(r);
    }

    for (label, rel_path, line) in refs {
        report.cited.push(label.clone());
        let mut found: Option<(PathBuf, String)> = None;
        for root in &roots {
            let candidate = root.join(&rel_path);
            if let Ok(content) = fs::read_to_string(&candidate) {
                found = Some((candidate, content));
                break;
            }
        }
        let Some((candidate, content)) = found else {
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
                if !l.covers_resolved(&rel_path, &candidate) && line.is_some() {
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
    let hash = nyx_core::model_download::sha256_hex(conversation_id.as_bytes());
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
    let reply_sha = nyx_core::model_download::sha256_hex(reply_text.trim().as_bytes());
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
    let reply_sha = nyx_core::model_download::sha256_hex(reply_text.trim().as_bytes());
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
        let real = ws.join("crates/nyx-agent/src/run.rs");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, "// line 1\n// line 2\n").unwrap();

        let answer = "Checked `crates/nyx-agent/src/run.rs:1` and `src/commands.rs:42`.";
        let report = verify_citations(answer, &ws, None);
        assert_eq!(report.unverified, vec!["src/commands.rs:42".to_string()]);

        // Line past EOF (line 99 in 2-line file) is flagged.
        let past_eof = "See `crates/nyx-agent/src/run.rs:99`.";
        let eof_report = verify_citations(past_eof, &ws, None);
        assert_eq!(
            eof_report.unverified,
            vec!["crates/nyx-agent/src/run.rs:99".to_string()]
        );

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn failed_read_zero_success_triggers_heavy_replacement() {
        let ws = scratch("zero-reads");
        let mut ledger = ReadLedger::default();
        ledger.note_tool_result(
            "read_file",
            r#"{"target_file":"crates/nyx-desktop/src/main.rs"}"#,
            &ws,
            true,
            "read crates/nyx-desktop/src/main.rs: No such file or directory (os error 2)",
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

    #[test]
    fn file_created_in_non_attached_touched_dir_is_grounded_and_missing_file_still_flagged() {
        let attached = scratch("multi-attached");
        let external = scratch("multi-external");
        let spec_path = external.join("SPEC.md");
        fs::write(&spec_path, "# Spec\n\nDetails here.\n").unwrap();

        let mut ledger = ReadLedger::default();
        // Record a write in the non-attached working directory.
        ledger.note_write(&spec_path.to_string_lossy(), &attached);
        // Simulate another read succeeding in the attached workspace so ledger enforcement is active.
        fs::write(attached.join("README.md"), "# Home\n").unwrap();
        ledger.note_tool_result(
            "read_file",
            r#"{"target_file":"README.md"}"#,
            &attached,
            false,
            "# Home\n",
        );

        let reply = "Created `SPEC.md` and `SPEC.md:1`, did not create `GHOST.md`.";
        let report = verify_citations(reply, &attached, Some(&ledger));
        assert_eq!(
            report.unverified,
            vec!["GHOST.md".to_string()],
            "SPEC.md in touched external dir must verify; GHOST.md must still be flagged"
        );
        assert!(report.unread.is_empty(), "{:?}", report.unread);

        let _ = fs::remove_dir_all(&attached);
        let _ = fs::remove_dir_all(&external);
    }

    #[test]
    fn shell_command_and_mentioned_abs_path_add_candidate_roots() {
        let attached = scratch("shell-attached");
        let external = scratch("shell-external");
        fs::write(external.join("SPEC.md"), "# Spec\n").unwrap();

        // Via shell working_directory / cd.
        let mut ledger = ReadLedger::default();
        ledger.note_shell_command(
            &serde_json::json!({
                "command": "ls",
                "working_directory": external.to_string_lossy()
            })
            .to_string(),
            &attached,
        );
        let report = verify_citations("Updated `SPEC.md`.", &attached, Some(&ledger));
        assert!(report.unverified.is_empty(), "{:?}", report.unverified);

        // Via absolute path mentioned in the same turn reply (no ledger root needed).
        let reply_with_abs = format!(
            "Created `{}` — see `SPEC.md` (and ignore `MISSING.md`).",
            external.join("SPEC.md").display()
        );
        let abs_report = verify_citations(&reply_with_abs, &attached, None);
        assert_eq!(abs_report.unverified, vec!["MISSING.md".to_string()]);

        // Windows-style absolute path tail is not misparsed as a relative citation.
        let win_reply = r"Created `C:\Users\user\Desktop\my-app\SPEC.md`.";
        let win_cites = extract_citations(win_reply);
        assert!(
            win_cites.is_empty(),
            "Windows absolute path tail should not be extracted as relative citation: {win_cites:?}"
        );

        let _ = fs::remove_dir_all(&attached);
        let _ = fs::remove_dir_all(&external);
    }
}

#[cfg(test)]
#[path = "grounding_hint_tests.rs"]
mod hint_tests;
