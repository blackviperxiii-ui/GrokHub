//! Shared defect ledger: normalize tool failures into signatures and track
//! them across retries and model escalation.
//!
//! Used by coding verification (`edit_verify`) and workflow gate retries so
//! the model sees a fixed-versus-still-failing delta instead of raw output,
//! and a repeated signature with no diff change ends the loop early.

use std::collections::BTreeSet;

/// Cap on signatures kept open on one ledger.
pub const SIG_CAP: usize = 16;
/// Cap on one signature's display text.
pub const SIG_MAX: usize = 120;
/// Cap on the browser-run artifacts kept with the open defects.
pub const ARTIFACT_CAP: usize = 8;
/// Cap on the one-line resume / checkpoint summary.
pub const SUMMARY_MAX: usize = 160;

/// One open defect identity and how often it has been seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefectEntry {
    pub sig: String,
    pub times: u32,
    /// Diff generation when this signature was last observed.
    pub last_diff: u64,
}

/// Per-run ledger of open defects. Survives attempt resets on escalation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DefectLedger {
    entries: Vec<DefectEntry>,
    prev_sigs: Vec<String>,
    /// Screenshots, traces and videos the last failed run left on disk.
    artifacts: Vec<String>,
    /// Number of unique lower-priority defects dropped when output exceeded [`SIG_CAP`].
    omitted: usize,
}

/// Result of one observation: what cleared, what remains, and whether a
/// same-signature stall (unchanged diff) was detected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefectDelta {
    pub fixed: Vec<String>,
    pub remaining: Vec<(String, u32)>,
    /// True when at least one remaining signature was seen again with the
    /// same `diff_gen` (no intervening code change).
    pub same_unchanged: bool,
    /// Number of unique lower-priority defects omitted past [`SIG_CAP`].
    pub omitted: usize,
}

impl DefectLedger {
    /// Open defect entries, highest severity first when capped, otherwise oldest first.
    pub fn entries(&self) -> &[DefectEntry] {
        &self.entries
    }

    /// Number of additional unique defects omitted past [`SIG_CAP`].
    pub fn omitted(&self) -> usize {
        self.omitted
    }

    /// Clears every open defect (a passing check).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.prev_sigs.clear();
        self.artifacts.clear();
        self.omitted = 0;
    }

    /// Paths of the files the last failed browser run left, as it printed them.
    pub fn artifacts(&self) -> &[String] {
        &self.artifacts
    }

    /// True when the ledger holds no open defects.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Records a failure `output` against `diff_gen` (edit generation or a
    /// reason fingerprint). Returns the fixed/remaining delta.
    pub fn observe(&mut self, output: &str, diff_gen: u64) -> DefectDelta {
        let (new_sigs, omitted) = extract_signatures_counted(output);
        // Each browser run replaces the files of the one before it.
        self.artifacts = extract_artifacts(output);
        self.omitted = omitted;
        let new_set: BTreeSet<&str> = new_sigs.iter().map(String::as_str).collect();
        let prev_set: BTreeSet<&str> = self.prev_sigs.iter().map(String::as_str).collect();

        let fixed: Vec<String> = self
            .prev_sigs
            .iter()
            .filter(|s| !new_set.contains(s.as_str()))
            .cloned()
            .collect();

        let mut same_unchanged = false;
        let mut next_entries: Vec<DefectEntry> = Vec::new();
        for sig in &new_sigs {
            if let Some(prev) = self.entries.iter().find(|e| e.sig == *sig) {
                let times = prev.times.saturating_add(1);
                if prev.last_diff == diff_gen {
                    same_unchanged = true;
                }
                next_entries.push(DefectEntry {
                    sig: sig.clone(),
                    times,
                    last_diff: diff_gen,
                });
            } else {
                next_entries.push(DefectEntry {
                    sig: sig.clone(),
                    times: 1,
                    last_diff: diff_gen,
                });
            }
        }
        // Preserve order of kept signatures; drop cleared entries.
        self.entries = next_entries;
        if self.entries.len() > SIG_CAP {
            self.omitted = self.omitted.saturating_add(self.entries.len() - SIG_CAP);
            self.entries.truncate(SIG_CAP);
        }
        let remaining: Vec<(String, u32)> = self
            .entries
            .iter()
            .map(|e| (e.sig.clone(), e.times))
            .collect();
        // Keep prev as the set we just observed (for the next fixed delta).
        let _ = prev_set;
        self.prev_sigs = new_sigs;
        DefectDelta {
            fixed,
            remaining,
            same_unchanged,
            omitted: self.omitted,
        }
    }

    /// One-line summary for a resume block or checkpoint (`Defects: …`).
    pub fn summary_line(&self) -> String {
        if self.entries.is_empty() {
            return String::new();
        }
        let body = self
            .entries
            .iter()
            .map(|e| {
                if e.times <= 1 {
                    e.sig.clone()
                } else {
                    format!("{} ({}x)", e.sig, e.times)
                }
            })
            .collect::<Vec<_>>()
            .join("; ");
        if self.omitted > 0 {
            let suffix = format!("; +{} more", self.omitted);
            let budget = SUMMARY_MAX.saturating_sub(suffix.len());
            let head = clip(&format!("Defects: {body}"), budget);
            format!("{head}{suffix}")
        } else {
            clip(&format!("Defects: {body}"), SUMMARY_MAX)
        }
    }
}

/// Formats a cabin / model note from a delta (no raw tool dump).
pub fn delta_note(delta: &DefectDelta) -> String {
    let mut parts = Vec::new();
    if !delta.fixed.is_empty() {
        parts.push(format!("Fixed: {}.", delta.fixed.join(", ")));
    }
    if !delta.remaining.is_empty() {
        let rem = delta
            .remaining
            .iter()
            .map(|(sig, n)| format!("{sig} ({})", ordinal(*n)))
            .collect::<Vec<_>>()
            .join("; ");
        if delta.omitted > 0 {
            parts.push(format!("Still failing: {rem}; +{} more.", delta.omitted));
        } else {
            parts.push(format!("Still failing: {rem}."));
        }
    } else {
        parts.push("Still failing: (unparsed failure).".into());
    }
    if delta.same_unchanged {
        parts.push("Same defect with no code change — stop retrying this approach.".into());
    }
    parts.join(" ")
}

fn ordinal(n: u32) -> String {
    let n = n.max(1);
    let suffix = match n % 100 {
        11..=13 => "th",
        _ => match n % 10 {
            1 => "st",
            2 => "nd",
            3 => "rd",
            _ => "th",
        },
    };
    format!("{n}{suffix} time")
}

/// Severity rank for capping overflow defects (lower = higher severity):
/// 0: compile/build/type errors (`rustc:`, `rustc@`, `tsc:`, Go compile errors)
/// 1: failing tests and e2e specs (`test:`, `e2e:`, `pytest:`, `jest:`, `vitest:`, `go:`)
/// 2: lints, review rejections, and fallback lines (`clippy:`, `eslint:`, `judge:`, `fail:`)
fn signature_severity(sig: &str) -> u8 {
    if sig.starts_with("rustc:")
        || sig.starts_with("rustc@")
        || sig.starts_with("tsc:")
        || (sig.starts_with("go:") && sig[3..].contains(": "))
    {
        0
    } else if sig.starts_with("test:")
        || sig.starts_with("e2e:")
        || sig.starts_with("pytest:")
        || sig.starts_with("jest:")
        || sig.starts_with("vitest:")
        || sig.starts_with("go:")
    {
        1
    } else {
        2
    }
}

/// Normalize a failure blob into stable defect signatures.
///
/// Supports cargo test names, rustc/clippy `error[…]` + `file:line`, vitest
/// FAIL lines, `tsc` errors, Playwright failures, eslint rule@file:line, and a judge `REJECT:` reason. Falls back
/// to a clipped first meaningful line so identical blobs still match.
/// When more than [`SIG_CAP`] unique defects are present, keeps the highest-severity ones first.
pub fn extract_signatures(output: &str) -> Vec<String> {
    extract_signatures_counted(output).0
}

fn extract_signatures_counted(output: &str) -> (Vec<String>, usize) {
    let mut out: Vec<String> = Vec::new();
    let mut seen = BTreeSet::new();

    let cleaned = strip_ansi(output);
    let output = cleaned.as_str();
    let jest = is_jest_output(output);

    push_cargo_tests(output, &mut out, &mut seen);
    push_rustc_clippy(output, &mut out, &mut seen);
    push_tsc(output, &mut out, &mut seen);
    push_playwright(output, &mut out, &mut seen);
    push_pytest(output, &mut out, &mut seen);
    if jest {
        push_jest(output, &mut out, &mut seen);
    }
    push_go(output, &mut out, &mut seen);
    if !jest {
        push_vitest(output, &mut out, &mut seen);
    }
    push_eslint(output, &mut out, &mut seen);
    push_judge(output, &mut out, &mut seen);

    if out.is_empty() {
        if let Some(line) = first_meaningful_line(output) {
            let sig = clip(&format!("fail:{line}"), SIG_MAX);
            push_unique(sig, &mut out, &mut seen);
        }
    }
    if out.len() > SIG_CAP {
        let omitted = out.len() - SIG_CAP;
        let mut ranked: Vec<(u8, usize, String)> = out
            .into_iter()
            .enumerate()
            .map(|(idx, sig)| (signature_severity(&sig), idx, sig))
            .collect();
        ranked.sort_by_key(|(sev, idx, _)| (*sev, *idx));
        let kept = ranked
            .into_iter()
            .take(SIG_CAP)
            .map(|(_, _, sig)| sig)
            .collect();
        (kept, omitted)
    } else {
        (out, 0)
    }
}

fn push_unique(sig: String, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    if sig.is_empty() || !seen.insert(sig.clone()) {
        return;
    }
    out.push(sig);
}

fn clip(s: &str, max: usize) -> String {
    let t = s.trim();
    if t.len() <= max {
        return t.to_string();
    }
    let mut end = max;
    while !t.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &t[..end.saturating_sub(1).max(1).min(end)])
}

fn first_meaningful_line(output: &str) -> Option<String> {
    output.lines().map(str::trim).find_map(|line| {
        if line.is_empty() {
            return None;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("running ")
            || lower.starts_with("compiling ")
            || lower.starts_with("finished ")
            || lower.starts_with("warning:")
            || lower.starts_with("info ")
            || lower == "failures:"
            || lower.starts_with("test result:")
            || lower.starts_with("---")
            || lower.starts_with("===")
        {
            return None;
        }
        Some(clip(line, SIG_MAX.saturating_sub(5)))
    })
}

fn push_cargo_tests(output: &str, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    for line in output.lines() {
        let t = line.trim();
        // ---- path::test_name stdout ----
        if let Some(rest) = t.strip_prefix("---- ") {
            if let Some(name) = rest.strip_suffix(" stdout ----") {
                let name = name.trim();
                if !name.is_empty() {
                    push_unique(clip(&format!("test:{name}"), SIG_MAX), out, seen);
                }
            }
            continue;
        }
        // test path::name ... FAILED  (not "test result: FAILED. …")
        if let Some(rest) = t.strip_prefix("test ") {
            if rest.starts_with("result:") {
                continue;
            }
            if let Some(name) = rest.split_whitespace().next() {
                if rest.contains("FAILED") && (name.contains("::") || rest.contains("...")) {
                    push_unique(clip(&format!("test:{name}"), SIG_MAX), out, seen);
                }
            }
        }
    }
}

fn push_rustc_clippy(output: &str, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    let lines: Vec<&str> = output.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        let is_header =
            |s: &str| s.starts_with("error[") || s.starts_with("error:") || s.starts_with("error ");
        if !is_header(t) {
            i += 1;
            continue;
        }
        let mut block = vec![t];
        for next in lines
            .get(i + 1..i.saturating_add(8).min(lines.len()))
            .into_iter()
            .flatten()
        {
            let trimmed = next.trim();
            if is_header(trimmed) {
                break;
            }
            block.push(trimmed);
        }
        let window = block.join("\n");
        let code = rustc_error_code(&window);
        let loc = window.lines().find_map(rustc_location);
        if let Some(code) = code {
            let sig = match &loc {
                Some((file, line)) => format!("{code}@{file}:{line}"),
                None => code,
            };
            push_unique(clip(&sig, SIG_MAX), out, seen);
        } else if let Some((file, line)) = loc {
            push_unique(clip(&format!("rustc@{file}:{line}"), SIG_MAX), out, seen);
        }
        i += 1;
    }
}

fn rustc_error_code(block: &str) -> Option<String> {
    // error[E0308]: …
    for line in block.lines() {
        if let Some(rest) = line.strip_prefix("error[") {
            let code = rest.split(']').next()?.trim();
            if !code.is_empty() {
                return Some(format!("rustc:{code}"));
            }
        }
    }
    // clippy::lint_name appears in the help / deny note under the error.
    if let Some(start) = block.find("clippy::") {
        let id = block[start..]
            .split(|c: char| c.is_whitespace() || c == ',' || c == ')' || c == ']')
            .next()
            .unwrap_or("clippy");
        if id.starts_with("clippy::") {
            return Some(format!("clippy:{id}"));
        }
    }
    None
}

fn rustc_location(line: &str) -> Option<(String, String)> {
    // --> src/lib.rs:12:5
    let rest = line.strip_prefix("-->")?.trim();
    let mut parts = rest.split(':');
    let file = parts.next()?.trim();
    let line_no = parts.next()?.trim();
    if file.is_empty() || line_no.is_empty() {
        return None;
    }
    if !line_no.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let file = file.replace('\\', "/");
    let short = file.rsplit('/').next().unwrap_or(file.as_str());
    Some((short.to_string(), line_no.to_string()))
}

/// `src/a.ts(3,5): error TS2322: …`, or the `--pretty` form
/// `src/a.ts:3:5 - error TS2322: …`.
fn push_tsc(output: &str, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    for line in output.lines() {
        let Some((at, rest)) = line.trim().split_once("error TS") else {
            continue;
        };
        let code: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if code.is_empty() {
            continue;
        }
        let at = at.trim_end_matches([' ', '-', ':']);
        let place = match at.strip_suffix(')').and_then(|a| a.rsplit_once('(')) {
            Some((file, pos)) => pos.split(',').next().map(|line_no| (file, line_no)),
            None => at
                .rsplit_once(':')
                .and_then(|(file_line, _)| file_line.rsplit_once(':')),
        };
        let sig = match place {
            Some((file, line_no)) => {
                let file = file.rsplit(['/', '\\']).next().unwrap_or(file);
                format!("tsc:TS{code}@{file}:{line_no}")
            }
            None => format!("tsc:TS{code}"),
        };
        push_unique(clip(&sig, SIG_MAX), out, seen);
    }
}

/// `1) [chromium] › tests/home.spec.ts:3:1 › opens the page ─────`
fn push_playwright(output: &str, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    for line in output.lines() {
        let t = line.trim().trim_end_matches('─').trim_end();
        let Some((number, rest)) = t.split_once(") ") else {
            continue;
        };
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let mut parts = rest.split(" › ").filter(|p| !p.starts_with('['));
        let Some(file) = parts.next().and_then(|at| at.split(':').next()) else {
            continue;
        };
        let title = parts.collect::<Vec<_>>().join(" › ");
        if title.is_empty() || !(file.contains(".spec.") || file.contains(".test.")) {
            continue;
        }
        let file = file.replace('\\', "/");
        push_unique(clip(&format!("e2e:{file} › {title}"), SIG_MAX), out, seen);
    }
}

/// Files a Playwright or Cypress run says it saved: screenshots, videos,
/// traces and Playwright's error context.
pub fn extract_artifacts(output: &str) -> Vec<String> {
    const FOLDERS: [&str; 3] = ["test-results/", "cypress/screenshots/", "cypress/videos/"];
    const ENDINGS: [&str; 6] = [".png", ".jpg", ".webm", ".mp4", ".zip", ".md"];
    let mut found: Vec<String> = Vec::new();
    for line in strip_ansi(output).lines() {
        let line = line.replace('\\', "/");
        let Some(folder) = FOLDERS.iter().filter_map(|f| line.find(f)).min() else {
            continue;
        };
        let start = line[..folder]
            .rfind(char::is_whitespace)
            .map_or(0, |space| space + 1);
        // The name may hold spaces, so it ends at its extension.
        let Some(end) = ENDINGS
            .iter()
            .filter_map(|e| line[folder..].find(e).map(|at| folder + at + e.len()))
            .min()
        else {
            continue;
        };
        let path = line[start..end].to_string();
        if !found.contains(&path) {
            found.push(path);
            if found.len() == ARTIFACT_CAP {
                break;
            }
        }
    }
    found
}

fn push_vitest(output: &str, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    for line in output.lines() {
        let t = line.trim();
        // FAIL  src/app.test.ts > does the thing
        if go_package_failure(t).is_some() {
            continue;
        }
        if let Some(rest) = t.strip_prefix("FAIL ") {
            let rest = rest.trim();
            if !rest.is_empty() {
                push_unique(clip(&format!("vitest:{rest}"), SIG_MAX), out, seen);
            }
            continue;
        }
        // × does the thing  /  x does the thing (vitest / jest)
        if let Some(rest) = t.strip_prefix('×').or_else(|| t.strip_prefix("x ")) {
            let name = rest.trim();
            if !name.is_empty() && name.len() < 80 {
                push_unique(clip(&format!("vitest:{name}"), SIG_MAX), out, seen);
            }
        }
    }
}

fn strip_ansi(output: &str) -> String {
    if !output.contains('\u{1b}') {
        return output.to_string();
    }
    let mut out = String::with_capacity(output.len());
    let mut chars = output.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Splits a pytest node id from its message, keeping separators inside
/// parametrized test names.
fn pytest_node(rest: &str) -> &str {
    let mut depth = 0usize;
    for (i, c) in rest.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && rest[i..].starts_with(" - ") {
            return rest[..i].trim();
        }
    }
    rest.trim()
}

fn push_pytest(output: &str, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    let mut found = false;
    for line in output.lines() {
        let t = line.trim();
        let summary = t
            .strip_prefix("FAILED ")
            .or_else(|| t.strip_prefix("ERROR "));
        if let Some(rest) = summary {
            let node = pytest_node(rest);
            if node.contains(".py") && (node.contains("::") || node.ends_with(".py")) {
                let node = node.replace('\\', "/");
                push_unique(clip(&format!("pytest:{node}"), SIG_MAX), out, seen);
                found = true;
            }
            continue;
        }
        // Verbose output: tests/test_a.py::test_one FAILED [ 50%]
        if let Some((node, status)) = t.split_once(" FAILED")
            && node.contains(".py::")
            && (status.trim().is_empty() || status.trim().starts_with('['))
        {
            let node = node.trim().replace('\\', "/");
            push_unique(clip(&format!("pytest:{node}"), SIG_MAX), out, seen);
            found = true;
        }
    }
    if found {
        return;
    }
    // Without a short summary, use the headings in pytest's failure sections.
    let mut in_failures = false;
    for line in output.lines() {
        let t = line.trim();
        if t.starts_with('=') && t.ends_with('=') {
            let title = t.trim_matches('=').trim();
            in_failures = matches!(title, "FAILURES" | "ERRORS");
            continue;
        }
        if in_failures && t.starts_with("___") && t.ends_with("___") {
            let name = t.trim_matches('_').trim();
            if !name.is_empty() {
                push_unique(clip(&format!("pytest:{name}"), SIG_MAX), out, seen);
            }
        }
    }
}

fn is_jest_output(output: &str) -> bool {
    output
        .lines()
        .map(str::trim)
        .any(|t| t.starts_with("● ") || t.starts_with("Test Suites:") || t.starts_with("✕ "))
}

fn jest_file(t: &str) -> Option<&str> {
    let rest = t.strip_prefix("FAIL ")?.trim();
    let file = match rest.rsplit_once(" (") {
        Some((file, duration)) if duration.ends_with(')') => file.trim(),
        _ => rest,
    };
    (!file.is_empty()).then_some(file)
}

fn push_jest(output: &str, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    let mut file: Option<String> = None;
    let mut suites: Vec<(String, bool)> = Vec::new();
    let mut details: Vec<String> = Vec::new();
    let mut verbose: Vec<String> = Vec::new();

    for line in output.lines() {
        let t = line.trim();
        if let Some(name) = jest_file(t) {
            file = Some(name.replace('\\', "/"));
            suites.push((name.replace('\\', "/"), false));
            continue;
        }
        if t.starts_with("PASS ") {
            file = None;
            continue;
        }
        let qualify = |name: &str| match &file {
            Some(f) => format!("jest:{f} > {name}"),
            None => format!("jest:{name}"),
        };
        if let Some(name) = t.strip_prefix("● ") {
            let name = name.trim();
            if name.is_empty() || name == "Console" {
                continue;
            }
            details.push(qualify(name));
            if let Some((_, has_detail)) = suites.last_mut() {
                *has_detail = true;
            }
        } else if let Some(name) = t.strip_prefix("✕ ") {
            let name = name.trim();
            let name = match name.rsplit_once(" (") {
                Some((before, duration))
                    if duration.ends_with("ms)") || duration.ends_with("s)") =>
                {
                    before.trim()
                }
                _ => name,
            };
            if !name.is_empty() {
                verbose.push(qualify(name));
            }
        }
    }

    for detail in &details {
        push_unique(clip(detail, SIG_MAX), out, seen);
    }
    for (suite, has_detail) in &suites {
        if !has_detail {
            let prefix = format!("jest:{suite} > ");
            let matching: Vec<&String> =
                verbose.iter().filter(|v| v.starts_with(&prefix)).collect();
            if matching.is_empty() {
                push_unique(clip(&format!("jest:{suite}"), SIG_MAX), out, seen);
            } else {
                for v in matching {
                    push_unique(clip(v, SIG_MAX), out, seen);
                }
            }
        }
    }
    if suites.is_empty() && details.is_empty() {
        for v in &verbose {
            push_unique(clip(v, SIG_MAX), out, seen);
        }
    }
}

/// Go prints package failures as `FAIL\tpackage\t0.01s` or
/// `FAIL\tpackage [build failed]`.
fn go_package_failure(t: &str) -> Option<&str> {
    let rest = t.strip_prefix("FAIL")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim();
    let (package, status) = rest.split_once(char::is_whitespace)?;
    let status = status.trim();
    let duration = status
        .strip_suffix('s')
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit() || c == '.'));
    (duration
        || matches!(
            status,
            "[build failed]" | "[setup failed]" | "[no tests to run]" | "(cached)"
        ))
    .then_some(package)
}

fn push_go(output: &str, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    let mut pending_tests = false;
    let mut in_build = false;
    let mut build_errors = false;
    for line in output.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("--- FAIL: ") {
            let name = rest.split_whitespace().next().unwrap_or("");
            if !name.is_empty() {
                push_unique(clip(&format!("go:{name}"), SIG_MAX), out, seen);
                pending_tests = true;
            }
            in_build = false;
            continue;
        }
        if let Some(package) = go_package_failure(t) {
            if !pending_tests && !build_errors {
                push_unique(clip(&format!("go:{package}"), SIG_MAX), out, seen);
            }
            pending_tests = false;
            in_build = false;
            continue;
        }
        if t.starts_with("# ") {
            in_build = true;
            continue;
        }
        if in_build {
            // ./main.go:8:2: undefined: missing
            if let Some(pos) = t.find(".go:") {
                let after = &t[pos + 4..];
                let mut parts = after.splitn(3, ':');
                let line_no = parts.next().unwrap_or("");
                if !line_no.is_empty() && line_no.chars().all(|c| c.is_ascii_digit()) {
                    let file = &t[..pos + 3];
                    let short = file.rsplit(['/', '\\']).next().unwrap_or(file);
                    let message = t[pos + 4..]
                        .split_once(':')
                        .map(|(_, rest)| rest.trim())
                        .unwrap_or("");
                    let message = match message.split_once(':') {
                        Some((column, rest))
                            if !column.is_empty() && column.chars().all(|c| c.is_ascii_digit()) =>
                        {
                            rest.trim()
                        }
                        _ => message,
                    };
                    push_unique(
                        clip(&format!("go:{short}:{line_no}: {message}"), SIG_MAX),
                        out,
                        seen,
                    );
                    build_errors = true;
                }
            }
            continue;
        }
        if t.starts_with("panic: ") {
            push_unique(clip(&format!("go:{t}"), SIG_MAX), out, seen);
        }
    }
}

fn push_eslint(output: &str, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    let lines: Vec<&str> = output.lines().collect();
    let mut current_file: Option<String> = None;
    for line in lines {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        // Absolute or relative path line with no leading digits.
        if !t.chars().next().is_some_and(|c| c.is_ascii_digit())
            && (t.ends_with(".ts")
                || t.ends_with(".tsx")
                || t.ends_with(".js")
                || t.ends_with(".jsx")
                || t.ends_with(".mjs")
                || t.ends_with(".cjs"))
            && !t.contains(' ')
        {
            let short = t.replace('\\', "/");
            let short = short
                .rsplit('/')
                .next()
                .unwrap_or(short.as_str())
                .to_string();
            current_file = Some(short);
            continue;
        }
        //  12:5  error  message  rule-name
        let mut parts = t.split_whitespace();
        let loc = parts.next().unwrap_or("");
        if !loc.contains(':') || !loc.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            continue;
        }
        let severity = parts.next().unwrap_or("");
        if severity != "error" && severity != "Error" {
            continue;
        }
        let rule = parts.last().unwrap_or("");
        if rule.is_empty() || rule.contains(' ') {
            continue;
        }
        let line_no = loc.split(':').next().unwrap_or("");
        let file = current_file.as_deref().unwrap_or("file");
        push_unique(
            clip(&format!("eslint:{rule}@{file}:{line_no}"), SIG_MAX),
            out,
            seen,
        );
    }
}

fn push_judge(output: &str, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    for line in output.lines() {
        let t = line.trim();
        let reason = t
            .strip_prefix("REJECT:")
            .or_else(|| t.strip_prefix("Reject:"))
            .or_else(|| t.strip_prefix("reject:"))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(reason) = reason {
            push_unique(clip(&format!("judge:{reason}"), SIG_MAX), out, seen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARGO_FAIL: &str = r#"
running 2 tests
test edit_verify::foo_works ... ok
test edit_verify::bar_breaks ... FAILED

failures:

---- edit_verify::bar_breaks stdout ----
thread 'edit_verify::bar_breaks' panicked at src/edit_verify.rs:10:5:
assertion failed

test result: FAILED. 1 passed; 1 failed
"#;

    const CLIPPY_FAIL: &str = r#"
error: this function has too many arguments
  --> crates/alpha/src/lib.rs:12:1
   |
12 | pub fn f(a: i32, b: i32, c: i32, d: i32, e: i32, f: i32, g: i32) {}
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#too_many_arguments
   = note: `#[deny(clippy::too_many_arguments)]` on by default

error: aborting due to 1 previous error
"#;

    const RUSTC_FAIL: &str = r#"
error[E0308]: mismatched types
 --> src/main.rs:4:5
  |
4 |     1
  |     ^ expected `()`, found integer
"#;

    const VITEST_FAIL: &str = r#"
 FAIL  src/app.test.ts > greets the user
AssertionError: expected 'hi' to be 'hello'
"#;

    const ESLINT_FAIL: &str = r#"
/home/user/app/src/util.ts
  12:5  error  'unused' is assigned a value but never used  @typescript-eslint/no-unused-vars

✖ 1 problem (1 error, 0 warnings)
"#;

    #[test]
    fn tsc_and_playwright_failures_get_their_own_signatures() {
        assert_eq!(
            extract_signatures(
                "src/app.ts(3,5): error TS2322: Type 'string' is not assignable.\n\
                 C:\\my-app\\src\\b.ts:9:1 - error TS2304: Cannot find name 'x'.\n"
            ),
            vec!["tsc:TS2322@app.ts:3", "tsc:TS2304@b.ts:9"]
        );
        assert_eq!(
            extract_signatures(
                "  1) [chromium] › tests/home.spec.ts:3:1 › home › opens ─────────\n\n    Error: boom\n"
            ),
            vec!["e2e:tests/home.spec.ts › home › opens"]
        );
    }

    #[test]
    fn a_browser_failures_files_stay_in_the_ledger_until_it_passes() {
        let mut ledger = DefectLedger::default();
        ledger.observe(
            "  1) [chromium] › tests/home.spec.ts:3:1 › opens ───\n\
             \x20   attachment #1: screenshot (image/png) ───\n\
             \x20   test-results/home-opens-chromium/test-failed-1.png\n\
             \x20       npx playwright show-trace test-results/home-opens-chromium/trace.zip\n\
             \x20 -  /home/user/my-app/cypress/screenshots/home.cy.js/Home -- opens (failed).png     (1280x720)\n",
            1,
        );
        assert_eq!(
            ledger.artifacts(),
            [
                "test-results/home-opens-chromium/test-failed-1.png",
                "test-results/home-opens-chromium/trace.zip",
                "/home/user/my-app/cypress/screenshots/home.cy.js/Home -- opens (failed).png",
            ]
        );
        ledger.clear();
        assert!(ledger.artifacts().is_empty());
    }

    #[test]
    fn cargo_test_signatures_are_stable_and_differ_by_name() {
        let a = extract_signatures(CARGO_FAIL);
        let a2 = extract_signatures(CARGO_FAIL);
        assert_eq!(a, a2);
        assert_eq!(a, vec!["test:edit_verify::bar_breaks".to_string()]);

        let other = extract_signatures(
            "---- edit_verify::other stdout ----\npanic\ntest edit_verify::other ... FAILED\n",
        );
        assert_eq!(other, vec!["test:edit_verify::other".to_string()]);
        assert_ne!(a, other);
    }

    #[test]
    fn clippy_and_rustc_signatures_include_file_line() {
        let clippy = extract_signatures(CLIPPY_FAIL);
        assert_eq!(
            clippy,
            vec!["clippy:clippy::too_many_arguments@lib.rs:12".to_string()]
        );
        let rustc = extract_signatures(RUSTC_FAIL);
        assert_eq!(rustc, vec!["rustc:E0308@main.rs:4".to_string()]);
        assert_ne!(clippy, rustc);
    }

    #[test]
    fn vitest_and_eslint_signatures_differ() {
        let vitest = extract_signatures(VITEST_FAIL);
        assert_eq!(
            vitest,
            vec!["vitest:src/app.test.ts > greets the user".to_string()]
        );
        let eslint = extract_signatures(ESLINT_FAIL);
        assert_eq!(
            eslint,
            vec!["eslint:@typescript-eslint/no-unused-vars@util.ts:12".to_string()]
        );
        assert_ne!(vitest, eslint);
    }

    #[test]
    fn judge_reject_becomes_a_signature() {
        let sigs = extract_signatures("REJECT: goal criteria not met");
        assert_eq!(sigs, vec!["judge:goal criteria not met".to_string()]);
    }

    #[test]
    fn same_signature_unchanged_diff_flags_stall_on_second_observe() {
        let mut ledger = DefectLedger::default();
        let d1 = ledger.observe(CARGO_FAIL, 1);
        assert!(!d1.same_unchanged);
        assert_eq!(
            d1.remaining,
            vec![("test:edit_verify::bar_breaks".into(), 1)]
        );
        assert!(d1.fixed.is_empty());

        let d2 = ledger.observe(CARGO_FAIL, 1);
        assert!(d2.same_unchanged);
        assert_eq!(
            d2.remaining,
            vec![("test:edit_verify::bar_breaks".into(), 2)]
        );
    }

    #[test]
    fn partly_fixed_run_reports_only_the_delta() {
        let mut ledger = DefectLedger::default();
        let both = format!(
            "{CARGO_FAIL}\n---- edit_verify::other stdout ----\npanic\ntest edit_verify::other ... FAILED\n"
        );
        let d1 = ledger.observe(&both, 1);
        assert_eq!(d1.remaining.len(), 2);

        let d2 = ledger.observe(CARGO_FAIL, 2);
        assert_eq!(d2.fixed, vec!["test:edit_verify::other".to_string()]);
        assert_eq!(
            d2.remaining,
            vec![("test:edit_verify::bar_breaks".into(), 2)]
        );
        assert!(!d2.same_unchanged, "diff_gen moved");
        let note = delta_note(&d2);
        assert!(note.contains("Fixed: test:edit_verify::other"), "{note}");
        assert!(
            note.contains("Still failing: test:edit_verify::bar_breaks (2nd time)"),
            "{note}"
        );
        assert!(!note.contains("assertion failed"), "no raw dump: {note}");
    }

    #[test]
    fn ledger_survives_attempt_reset_history_stays() {
        let mut ledger = DefectLedger::default();
        let _ = ledger.observe(CARGO_FAIL, 1);
        // Escalation resets attempts only; caller must keep this ledger.
        let d2 = ledger.observe(CARGO_FAIL, 2);
        assert_eq!(d2.remaining[0].1, 2);
        assert!(!ledger.is_empty());
        assert!(ledger.summary_line().contains("edit_verify::bar_breaks"));
        assert!(ledger.summary_line().contains("2x"));
    }

    #[test]
    fn clear_on_pass_empties_the_ledger() {
        let mut ledger = DefectLedger::default();
        let _ = ledger.observe(CARGO_FAIL, 1);
        ledger.clear();
        assert!(ledger.is_empty());
        assert_eq!(ledger.summary_line(), "");
    }
    #[test]
    fn pytest_signatures_name_failed_tests_and_collection_errors() {
        let output = "\
tests/test_math.py::test_add FAILED [ 50%]
=========================== short test summary info ============================
FAILED tests/test_math.py::test_add - assert 3 == 4
FAILED tests/test_math.py::test_param[a - b] - AssertionError
ERROR tests/test_import.py - ImportError: missing
========================= 2 failed, 1 error in 0.12s ===========================
";
        assert_eq!(
            extract_signatures(output),
            vec![
                "pytest:tests/test_math.py::test_add",
                "pytest:tests/test_math.py::test_param[a - b]",
                "pytest:tests/test_import.py",
            ]
        );
        assert_eq!(
            extract_signatures(
                "===== FAILURES =====\n_____ test_divide _____\nE   ZeroDivisionError\n"
            ),
            vec!["pytest:test_divide"]
        );
    }

    #[test]
    fn jest_signatures_name_failed_tests_and_suites() {
        let output = "\
\u{1b}[31mFAIL\u{1b}[0m src/sum.test.js
  ● sum › adds numbers

    expect(received).toBe(expected)
  ● Console

FAIL src/broken.test.js (5.1 s)
  ● Test suite failed to run

FAIL src/other.test.js
Test Suites: 3 failed, 3 total
Tests:       1 failed, 1 total
";
        assert_eq!(
            extract_signatures(output),
            vec![
                "jest:src/sum.test.js > sum › adds numbers",
                "jest:src/broken.test.js > Test suite failed to run",
                "jest:src/other.test.js",
            ]
        );
    }

    #[test]
    fn go_signatures_name_failed_tests_packages_and_build_errors() {
        let output = "\
=== RUN   TestAdd
    math_test.go:10: got 3, want 4
--- FAIL: TestAdd (0.00s)
    --- FAIL: TestGroup/sub (0.00s)
FAIL
FAIL\texample.com/my-app\t0.002s
FAIL\texample.com/my-app/other\t[setup failed]
";
        assert_eq!(
            extract_signatures(output),
            vec![
                "go:TestAdd",
                "go:TestGroup/sub",
                "go:example.com/my-app/other",
            ]
        );
        assert_eq!(
            extract_signatures(
                "# example.com/my-app\n./main.go:8:2: undefined: missing\nFAIL\texample.com/my-app [build failed]\n"
            ),
            vec!["go:main.go:8: undefined: missing"]
        );
    }

    #[test]
    fn overflow_keeps_highest_severity_and_reports_more_count() {
        let mut blob = String::new();
        // 18 lower-severity clippy lints (exceeds SIG_CAP = 16).
        for i in 1..=18 {
            blob.push_str(&format!(
                "error: lint {i}\n  --> src/lint_{i}.rs:{i}:1\n  = help: for further information visit clippy::lint_{i}\n"
            ));
        }
        // 2 test failures (medium severity).
        blob.push_str("test suite::alpha ... FAILED\n");
        blob.push_str("test suite::beta ... FAILED\n");
        // 2 compile/type errors (highest severity) appearing AFTER all the lints.
        blob.push_str("error[E0308]: mismatched types\n  --> src/main.rs:42:5\n");
        blob.push_str(
            "src/app.ts(10,3): error TS2322: Type 'number' is not assignable to type 'string'.\n",
        );

        let mut ledger = DefectLedger::default();
        let delta = ledger.observe(&blob, 1);
        assert_eq!(delta.remaining.len(), SIG_CAP);
        // Total unique = 18 + 2 + 2 = 22 -> 6 omitted.
        assert_eq!(delta.omitted, 6);
        assert_eq!(ledger.omitted(), 6);
        // Compile/type errors must be kept at the very front despite appearing last.
        assert_eq!(delta.remaining[0].0, "rustc:E0308@main.rs:42");
        assert_eq!(delta.remaining[1].0, "tsc:TS2322@app.ts:10");
        assert!(
            delta
                .remaining
                .iter()
                .any(|(s, _)| s == "test:suite::alpha"),
            "{:?}",
            delta.remaining
        );
        assert!(
            delta.remaining.iter().any(|(s, _)| s == "test:suite::beta"),
            "{:?}",
            delta.remaining
        );

        let note = delta_note(&delta);
        assert!(
            note.contains("+6 more"),
            "delta_note missing +6 more: {note}"
        );
        let summary = ledger.summary_line();
        assert!(
            summary.contains("+6 more"),
            "summary_line missing +6 more: {summary}"
        );
        assert!(
            summary.contains("rustc:E0308@main.rs:42"),
            "summary_line should prioritize highest severity defect: {summary}"
        );

        ledger.clear();
        assert_eq!(ledger.omitted(), 0);
    }
}
