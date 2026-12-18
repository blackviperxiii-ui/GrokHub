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
}

impl DefectLedger {
    /// Open defect entries, oldest first.
    pub fn entries(&self) -> &[DefectEntry] {
        &self.entries
    }

    /// Clears every open defect (a passing check).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.prev_sigs.clear();
    }

    /// True when the ledger holds no open defects.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Records a failure `output` against `diff_gen` (edit generation or a
    /// reason fingerprint). Returns the fixed/remaining delta.
    pub fn observe(&mut self, output: &str, diff_gen: u64) -> DefectDelta {
        let new_sigs = extract_signatures(output);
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
        // Preserve order of first appearance; drop cleared entries.
        self.entries = next_entries;
        if self.entries.len() > SIG_CAP {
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
        clip(&format!("Defects: {body}"), SUMMARY_MAX)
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
        parts.push(format!("Still failing: {rem}."));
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

/// Normalize a failure blob into stable defect signatures.
///
/// Supports cargo test names, rustc/clippy `error[…]` + `file:line`, vitest
/// FAIL lines, eslint rule@file:line, and a judge `REJECT:` reason. Falls back
/// to a clipped first meaningful line so identical blobs still match.
pub fn extract_signatures(output: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen = BTreeSet::new();

    push_cargo_tests(output, &mut out, &mut seen);
    push_rustc_clippy(output, &mut out, &mut seen);
    push_vitest(output, &mut out, &mut seen);
    push_eslint(output, &mut out, &mut seen);
    push_judge(output, &mut out, &mut seen);

    if out.is_empty() {
        if let Some(line) = first_meaningful_line(output) {
            let sig = clip(&format!("fail:{line}"), SIG_MAX);
            push_unique(sig, &mut out, &mut seen);
        }
    }
    if out.len() > SIG_CAP {
        out.truncate(SIG_CAP);
    }
    out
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
        let is_error = t.starts_with("error[") || t.starts_with("error:") || t.starts_with("error ");
        if !is_error {
            i += 1;
            continue;
        }
        let window: String = lines
            .get(i..i.saturating_add(8).min(lines.len()))
            .into_iter()
            .flatten()
            .map(|l| l.trim())
            .collect::<Vec<_>>()
            .join("\n");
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

fn push_vitest(output: &str, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    for line in output.lines() {
        let t = line.trim();
        // FAIL  src/app.test.ts > does the thing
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
            let short = short.rsplit('/').next().unwrap_or(short.as_str()).to_string();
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
        assert_eq!(d1.remaining, vec![("test:edit_verify::bar_breaks".into(), 1)]);
        assert!(d1.fixed.is_empty());

        let d2 = ledger.observe(CARGO_FAIL, 1);
        assert!(d2.same_unchanged);
        assert_eq!(d2.remaining, vec![("test:edit_verify::bar_breaks".into(), 2)]);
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
        assert_eq!(d2.remaining, vec![("test:edit_verify::bar_breaks".into(), 2)]);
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
}
