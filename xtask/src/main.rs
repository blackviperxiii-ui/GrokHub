//! Release-train helpers for GrokHub.
//!
//! Feature PRs add a fragment under `changelog.d/`. A promotion or hotfix
//! owns the version files via `cargo xtask bump <X.Y.Z>`. CI calls
//! `cargo xtask bump --check` so every copy of the version stays in lockstep.
//! `cargo xtask bump --dry-run <X.Y.Z>` plans the same edits and lists them
//! without touching disk.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

const USAGE: &str = "usage: cargo xtask bump --check | cargo xtask bump [--dry-run] <X.Y.Z>";

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let root = workspace_root();
    match args.as_slice() {
        [cmd, flag] if cmd == "bump" && flag == "--check" => {
            if let Err(e) = bump_check(&root) {
                eprintln!("xtask bump --check: {e}");
                process::exit(1);
            }
            println!("xtask bump --check: ok ({})", read_version(&root).unwrap());
        }
        [cmd, flag, ver] if cmd == "bump" && flag == "--dry-run" => {
            match plan_bump(&root, ver, &today_utc()) {
                Ok(plan) => {
                    println!("xtask bump --dry-run {ver}: no files written; would change:");
                    print!("{}", plan.summary());
                }
                Err(e) => {
                    eprintln!("xtask bump --dry-run {ver}: {e}");
                    process::exit(1);
                }
            }
        }
        [cmd, ver] if cmd == "bump" && !ver.starts_with('-') => {
            if let Err(e) = bump_apply(&root, ver) {
                eprintln!("xtask bump {ver}: {e}");
                process::exit(1);
            }
            println!("xtask bump: wrote {ver} and folded changelog.d into CHANGELOG.md");
        }
        _ => {
            eprintln!("{USAGE}");
            process::exit(2);
        }
    }
}

fn workspace_root() -> PathBuf {
    if let Ok(manifest) = env::var("CARGO_MANIFEST_DIR") {
        let xtask = PathBuf::from(manifest);
        if let Some(parent) = xtask.parent() {
            return parent.to_path_buf();
        }
    }
    env::current_dir().expect("cwd")
}

fn read_version(root: &Path) -> Result<String, String> {
    let raw = fs::read_to_string(root.join("VERSION")).map_err(|e| format!("VERSION: {e}"))?;
    let v = raw.trim().to_string();
    if v.is_empty() || !is_semver(&v) {
        return Err(format!("VERSION is not semver: {v:?}"));
    }
    Ok(v)
}

fn is_semver(v: &str) -> bool {
    let parts: Vec<_> = v.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

fn bump_check(root: &Path) -> Result<(), String> {
    let version = read_version(root)?;
    check_cargo_toml(root, &version)?;
    check_lines(root, "packaging/PKGBUILD", "pkgver=", version.as_str())?;
    check_lines(root, "packaging/aur/PKGBUILD", "pkgver=", version.as_str())?;
    check_lines(
        root,
        "packaging/aur/.SRCINFO",
        "pkgver = ",
        version.as_str(),
    )?;
    check_lines(
        root,
        "packaging/aur/.SRCINFO",
        "#tag=",
        &format!("v{version}"),
    )?;
    check_contains(root, SHELL_TOML, &shell_toml_line(&version))?;
    check_contains(root, SHELL_CONF, &shell_conf_line(&version))?;
    check_reference(root, &version)?;
    check_cargo_lock(root, &version)?;
    Ok(())
}

fn check_cargo_toml(root: &Path, version: &str) -> Result<(), String> {
    let text = fs::read_to_string(root.join("Cargo.toml")).map_err(|e| e.to_string())?;
    let needle = format!("version = \"{version}\"");
    // First version under [workspace.package] — require it appears before [workspace.dependencies]
    let pkg = text
        .split("[workspace.package]")
        .nth(1)
        .and_then(|s| s.split("[workspace.dependencies]").next())
        .ok_or_else(|| "Cargo.toml missing [workspace.package]".to_string())?;
    let mut versions = pkg
        .lines()
        .map(str::trim)
        .filter(|l| l.split('=').next().map(str::trim) == Some("version"));
    if versions.next() != Some(needle.as_str()) || versions.next().is_some() {
        return Err(format!(
            "Cargo.toml [workspace.package] version is not {version}"
        ));
    }
    Ok(())
}

/// Every `key` in `rel`, comment lines aside, is followed by exactly `want`
/// (up to the next space or quote), and there is at least one. `pkgver=3.6.01`
/// and a stale value beside a matching comment both fail.
fn check_lines(root: &Path, rel: &str, key: &str, want: &str) -> Result<(), String> {
    let text = read_rel(root, rel)?;
    let expected = format!("{key}{want}");
    let mut seen = false;
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        // `#tag=` sits inside a source URL; any other key starts its line.
        let at = if key.starts_with('#') {
            line.find(key)
        } else {
            line.starts_with(key).then_some(0)
        };
        let Some(at) = at else { continue };
        let value = line[at + key.len()..]
            .trim_matches(['"', '\''])
            .split(|c: char| c.is_whitespace() || c == '"' || c == '\'')
            .next()
            .unwrap_or("");
        if value != want {
            return Err(format!(
                "{rel}:{} has {:?}, not {expected:?}",
                n + 1,
                format!("{key}{value}")
            ));
        }
        seen = true;
    }
    if !seen {
        return Err(format!("{rel} missing {expected:?}"));
    }
    Ok(())
}

fn check_contains(root: &Path, rel: &str, needle: &str) -> Result<(), String> {
    let text = fs::read_to_string(root.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
    if !text.contains(needle) {
        return Err(format!("{rel} missing {needle:?}"));
    }
    Ok(())
}

fn check_reference(root: &Path, version: &str) -> Result<(), String> {
    let text = fs::read_to_string(root.join("docs/REFERENCE.md"))
        .map_err(|e| format!("REFERENCE.md: {e}"))?;
    check_reference_text(&text, version)
}

/// The headline and both Latest cells use `**vX.Y.Z**`.
fn check_reference_text(text: &str, version: &str) -> Result<(), String> {
    let bold = format!("**v{version}**");
    let bold_n = text.matches(&bold).count();
    if bold_n < 3 {
        return Err(format!(
            "docs/REFERENCE.md: expected >=3 {bold:?} (headline + Latest rows), found {bold_n}"
        ));
    }
    Ok(())
}

const LOCK_PACKAGES: [&str; 7] = [
    "nyx-agent",
    "nyx-code",
    "nyx-core",
    "nyx-desktop",
    "nyx-fps-probe",
    "nyx-hub",
    "nyx-proto",
];

/// The Tauri shell (`src-tauri/`) is its own Cargo workspace, so its lockfile
/// holds its own copies of the grokhub-* crates it builds on, plus the shell.
const SHELL_LOCK_PACKAGES: [&str; 8] = [
    "nyx-agent",
    "nyx-code",
    "nyx-core",
    "nyx-desktop",
    "nyx-fps-probe",
    "nyx-hub",
    "nyx-proto",
    "nyx-shell",
];

/// The shell's own version copies: its crate and the bundle version Tauri
/// stamps on the .deb, .AppImage, setup .exe and .dmg.
const SHELL_TOML: &str = "src-tauri/Cargo.toml";
const SHELL_CONF: &str = "src-tauri/tauri.conf.json";

fn shell_toml_line(version: &str) -> String {
    format!("[package]\nname = \"nyx-shell\"\nversion = \"{version}\"\n")
}

fn shell_conf_line(version: &str) -> String {
    format!("\"version\": \"{version}\",")
}

/// Every lockfile with grokhub-* entries, and the packages each must pin.
const LOCKS: [(&str, &[&str]); 2] = [
    ("Cargo.lock", &LOCK_PACKAGES),
    ("src-tauri/Cargo.lock", &SHELL_LOCK_PACKAGES),
];

fn check_cargo_lock(root: &Path, version: &str) -> Result<(), String> {
    for (rel, packages) in LOCKS {
        let text = read_rel(root, rel)?;
        for name in packages {
            let block = format!("name = \"{name}\"\nversion = \"{version}\"");
            if !text.contains(&block) {
                return Err(format!("{rel} package {name} is not version {version}"));
            }
        }
    }
    Ok(())
}

/// Every edit a bump would make, computed in memory before anything is written.
/// A failure while planning therefore never leaves a half-bumped tree.
#[derive(Debug, Default)]
struct BumpPlan {
    /// `(repo-relative path, full new contents)`.
    writes: Vec<(String, String)>,
    /// Repo-relative paths of consumed changelog fragments.
    removes: Vec<String>,
}

impl BumpPlan {
    fn summary(&self) -> String {
        let mut out = String::new();
        for (rel, _) in &self.writes {
            out.push_str(&format!("  write  {rel}\n"));
        }
        for rel in &self.removes {
            out.push_str(&format!("  remove {rel}\n"));
        }
        out
    }

    fn commit(&self, root: &Path) -> Result<(), String> {
        for (rel, body) in &self.writes {
            fs::write(root.join(rel), body).map_err(|e| format!("write {rel}: {e}"))?;
        }
        for rel in &self.removes {
            fs::remove_file(root.join(rel)).map_err(|e| format!("remove {rel}: {e}"))?;
        }
        Ok(())
    }
}

fn read_rel(root: &Path, rel: &str) -> Result<String, String> {
    fs::read_to_string(root.join(rel)).map_err(|e| format!("{rel}: {e}"))
}

fn plan_bump(root: &Path, new_version: &str, today: &str) -> Result<BumpPlan, String> {
    if !is_semver(new_version) {
        return Err(format!("not semver X.Y.Z: {new_version}"));
    }
    let old = read_version(root)?;
    if old == new_version {
        return Err(format!("already at {new_version}; nothing to bump"));
    }
    bump_check(root).map_err(|e| format!("refusing to bump while --check fails: {e}"))?;

    let mut plan = BumpPlan::default();
    plan.writes
        .push(("VERSION".into(), format!("{new_version}\n")));
    plan.writes.push((
        "Cargo.toml".into(),
        workspace_version_text(&read_rel(root, "Cargo.toml")?, &old, new_version)?,
    ));
    for (rel, from, to) in [
        (
            "packaging/PKGBUILD",
            format!("pkgver={old}"),
            format!("pkgver={new_version}"),
        ),
        (
            "packaging/aur/PKGBUILD",
            format!("pkgver={old}"),
            format!("pkgver={new_version}"),
        ),
        (
            SHELL_TOML,
            shell_toml_line(&old),
            shell_toml_line(new_version),
        ),
        (
            SHELL_CONF,
            shell_conf_line(&old),
            shell_conf_line(new_version),
        ),
    ] {
        let text = read_rel(root, rel)?;
        let updated = if rel.ends_with("PKGBUILD") {
            replace_line_exact(&text, &from, &to)
                .ok_or_else(|| format!("{rel} missing line {from:?}"))?
        } else {
            if !text.contains(&from) {
                return Err(format!("{rel} missing {from:?}"));
            }
            text.replacen(&from, &to, 1)
        };
        plan.writes.push((rel.into(), updated));
    }
    // AUR .SRCINFO tracks PKGBUILD: bump pkgver and the source tag together.
    // scripts/aur-srcinfo.py --check (ci-guards) catches non-version drift.
    {
        let rel = "packaging/aur/.SRCINFO";
        let text = read_rel(root, rel)?;
        let from_ver = format!("pkgver = {old}");
        let to_ver = format!("pkgver = {new_version}");
        let from_tag = format!("#tag=v{old}");
        let to_tag = format!("#tag=v{new_version}");
        if !text.contains(&from_ver) {
            return Err(format!("{rel} missing {from_ver:?}"));
        }
        if !text.contains(&from_tag) {
            return Err(format!("{rel} missing {from_tag:?}"));
        }
        let next = text
            .replacen(&from_ver, &to_ver, 1)
            .replacen(&from_tag, &to_tag, 1);
        plan.writes.push((rel.into(), next));
    }
    plan.writes.push((
        "docs/REFERENCE.md".into(),
        reference_text(&read_rel(root, "docs/REFERENCE.md")?, &old, new_version)?,
    ));
    for (rel, packages) in LOCKS {
        plan.writes.push((
            rel.into(),
            cargo_lock_text(&read_rel(root, rel)?, rel, packages, &old, new_version)?,
        ));
    }

    let names = sorted_fragment_names(root)?;
    let mut fragments = Vec::new();
    for name in &names {
        fragments.push(read_rel(root, &format!("changelog.d/{name}"))?);
    }
    plan.writes.push((
        "CHANGELOG.md".into(),
        changelog_text(
            &read_rel(root, "CHANGELOG.md")?,
            &fragments,
            new_version,
            today,
        )?,
    ));
    plan.removes = names
        .into_iter()
        .map(|n| format!("changelog.d/{n}"))
        .collect();
    Ok(plan)
}

fn bump_apply(root: &Path, new_version: &str) -> Result<(), String> {
    plan_bump(root, new_version, &today_utc())?.commit(root)?;
    bump_check(root)
}

fn workspace_version_text(text: &str, old: &str, new: &str) -> Result<String, String> {
    let (head, rest) = text
        .split_once("[workspace.package]")
        .ok_or_else(|| "Cargo.toml missing [workspace.package]".to_string())?;
    let (pkg, tail) = rest
        .split_once("[workspace.dependencies]")
        .ok_or_else(|| "Cargo.toml missing [workspace.dependencies]".to_string())?;
    let from = format!("version = \"{old}\"");
    let to = format!("version = \"{new}\"");
    if !pkg.contains(&from) {
        return Err("Cargo.toml [workspace.package] version mismatch".into());
    }
    let pkg = pkg.replacen(&from, &to, 1);
    Ok(format!(
        "{head}[workspace.package]{pkg}[workspace.dependencies]{tail}"
    ))
}

fn reference_text(text: &str, old: &str, new: &str) -> Result<String, String> {
    // Refuse a partial bump: every lockstep token must already be present.
    check_reference_text(text, old)?;
    let next = text.replace(&format!("**v{old}**"), &format!("**v{new}**"));
    check_reference_text(&next, new)?;
    Ok(next)
}

fn cargo_lock_text(
    text: &str,
    rel: &str,
    packages: &[&str],
    old: &str,
    new: &str,
) -> Result<String, String> {
    let mut next = text.to_string();
    for name in packages {
        let from = format!("name = \"{name}\"\nversion = \"{old}\"");
        let to = format!("name = \"{name}\"\nversion = \"{new}\"");
        if !next.contains(&from) {
            return Err(format!("{rel} missing {name} @ {old}"));
        }
        next = next.replacen(&from, &to, 1);
    }
    Ok(next)
}

/// Fold `## Unreleased` bullets plus fragment bullets into a new release section.
fn changelog_text(
    text: &str,
    fragments: &[String],
    new_version: &str,
    today: &str,
) -> Result<String, String> {
    let unreleased = extract_unreleased_body(text)?;
    let mut bullets = String::new();
    for line in unreleased.lines() {
        let t = line.trim_end();
        if t.is_empty() {
            continue;
        }
        bullets.push_str(t);
        bullets.push('\n');
    }
    for frag in fragments {
        for line in frag.lines() {
            let t = line.trim_end();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            let line = if t.starts_with('-') {
                t.to_string()
            } else {
                format!("- {t}")
            };
            bullets.push_str(&line);
            bullets.push('\n');
        }
    }
    if bullets.is_empty() {
        bullets.push_str("- (no changelog fragments)\n");
    }
    let section = format!(
        "## {new_version} — {today}\n\n{bullets}\n{}- Arch: the AUR recipe at `pkgver={new_version}`.\n",
        shell_artifacts(new_version)
    );
    let rest = strip_unreleased(text)?;
    Ok(format!("# Changelog\n\n## Unreleased\n\n{section}\n{rest}"))
}

/// The changelog line for the Tauri shell's bundles, named as release.yml
/// uploads them.
fn shell_artifacts(v: &str) -> String {
    format!(
        "- Shell (Tauri): `nyx-agent-v{v}-linux-amd64.deb`, `nyx-agent-v{v}-linux-amd64.AppImage`, `Nyx-Agent-Setup-{v}.exe` and `nyx-agent-v{v}-macos-arm64.dmg`.\n"
    )
}

fn sorted_fragment_names(root: &Path) -> Result<Vec<String>, String> {
    let dir = root.join("changelog.d");
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name == "README.md" || !name.ends_with(".md") {
            continue;
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

fn extract_unreleased_body(text: &str) -> Result<String, String> {
    let after = text
        .split_once("## Unreleased")
        .map(|(_, rest)| rest)
        .ok_or_else(|| "CHANGELOG.md missing ## Unreleased".to_string())?;
    let body = after
        .split("\n## ")
        .next()
        .ok_or_else(|| "CHANGELOG.md: empty after Unreleased".to_string())?;
    Ok(body.trim_start_matches('\n').to_string())
}

fn strip_unreleased(text: &str) -> Result<String, String> {
    let after = text
        .split_once("## Unreleased")
        .map(|(_, rest)| rest)
        .ok_or_else(|| "CHANGELOG.md missing ## Unreleased".to_string())?;
    let rest = after
        .find("\n## ")
        .map(|i| &after[i + 1..])
        .ok_or_else(|| "CHANGELOG.md: no version section after Unreleased".to_string())?;
    Ok(rest.to_string())
}

fn today_utc() -> String {
    // Prefer SOURCE_DATE_EPOCH / date CLI; fall back to a fixed placeholder the
    // release owner can edit. Avoids pulling chrono into xtask.
    if let Ok(epoch) = env::var("SOURCE_DATE_EPOCH")
        && let Ok(secs) = epoch.parse::<i64>()
        && let Some(ymd) = civil_date_from_unix(secs)
    {
        return ymd;
    }
    if let Ok(out) = process::Command::new("date")
        .args(["-u", "+%Y-%m-%d"])
        .output()
        && out.status.success()
    {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.len() == 10 {
            return s;
        }
    }
    "YYYY-MM-DD".into()
}

fn replace_line_exact(text: &str, from: &str, to: &str) -> Option<String> {
    let mut replaced = false;
    let mut out = String::with_capacity(text.len());
    for chunk in text.split_inclusive('\n') {
        let (line, ending) = if let Some(stripped) = chunk.strip_suffix("\r\n") {
            (stripped, "\r\n")
        } else if let Some(stripped) = chunk.strip_suffix('\n') {
            (stripped, "\n")
        } else {
            (chunk, "")
        };
        if !replaced && line == from {
            out.push_str(to);
            replaced = true;
        } else {
            out.push_str(line);
        }
        out.push_str(ending);
    }
    replaced.then_some(out)
}

fn civil_date_from_unix(secs: i64) -> Option<String> {
    // Days since Unix epoch → civil date (Howard Hinnant algorithm).
    let z = secs.div_euclid(86_400).checked_add(719_468)?;
    let era = z.div_euclid(146_097);
    let doe = z.checked_sub(era.checked_mul(146_097)?)? as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64).checked_add(era.checked_mul(400)?)?;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y.checked_add(1)? } else { y };
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn semver_accepts_plain_triples() {
        assert!(is_semver("3.0.2"));
        assert!(is_semver("2.11.0"));
        assert!(!is_semver("3.0.2-beta.1"));
        assert!(!is_semver("v3.0.2"));
        assert!(!is_semver(""));
    }

    #[test]
    fn civil_date_known_epoch() {
        // 2026-10-14 00:00:00 UTC
        assert_eq!(
            civil_date_from_unix(1_791_936_000).as_deref(),
            Some("2026-10-14")
        );
    }

    fn sample_reference(version: &str) -> String {
        format!(
            "**v{version}** — notes\n\
             | Linux | `nyx-agent-v*-linux-amd64.AppImage` | **v{version}** |\n\
             | Windows | `Nyx-Agent-Setup-*.exe` | **v{version}** |\n\
             nyx-agent --version # nyx-agent X.Y.Z\n"
        )
    }

    #[test]
    fn check_reference_requires_the_bold_count() {
        let ok = sample_reference("3.0.2");
        assert!(check_reference_text(&ok, "3.0.2").is_ok());

        // Only two **v…** cells — must fail (headline + Latest need three).
        let two_bold = ok.replacen("**v3.0.2**", "v3.0.2", 1);
        let err = check_reference_text(&two_bold, "3.0.2").unwrap_err();
        assert!(
            err.contains("expected >=3"),
            "expected bold-count error, got {err}"
        );

        let bumped = reference_text(&ok, "3.0.2", "3.1.0").expect("bump");
        assert_eq!(bumped, sample_reference("3.1.0"));
        assert!(reference_text(&two_bold, "3.0.2", "3.1.0").is_err());
    }

    // ---- temp-dir fixtures for bump_apply / dry-run ----

    const OLD: &str = "3.0.2";
    const NEW: &str = "3.1.0";
    const FILES: [&str; 11] = [
        "VERSION",
        "Cargo.toml",
        "Cargo.lock",
        "src-tauri/Cargo.lock",
        "src-tauri/Cargo.toml",
        "src-tauri/tauri.conf.json",
        "packaging/PKGBUILD",
        "packaging/aur/PKGBUILD",
        "packaging/aur/.SRCINFO",
        "docs/REFERENCE.md",
        "CHANGELOG.md",
    ];

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let dir = env::temp_dir().join(format!(
                "xtask-bump-{}-{}",
                process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = fs::remove_dir_all(&dir);
            let fx = Fixture(dir);
            fx.put("VERSION", &format!("{OLD}\n"));
            fx.put(
                "Cargo.toml",
                &format!(
                    "[workspace]\n[workspace.package]\nversion = \"{OLD}\"\nedition = \"2021\"\n[workspace.dependencies]\nserde = {{ version = \"{OLD}\" }}\n"
                ),
            );
            for (rel, packages) in LOCKS {
                let mut lock = String::new();
                for name in packages {
                    lock.push_str(&format!(
                        "[[package]]\nname = \"{name}\"\nversion = \"{OLD}\"\n\n"
                    ));
                }
                fx.put(rel, &lock);
            }
            fx.put("packaging/PKGBUILD", &format!("pkgver={OLD}\n"));
            fx.put("packaging/aur/PKGBUILD", &format!("pkgver={OLD}\n"));
            fx.put(
                "packaging/aur/.SRCINFO",
                &format!("pkgver = {OLD}\nsource = grokhub::git+#tag=v{OLD}\n"),
            );
            fx.put(
                SHELL_TOML,
                &format!("{}edition = \"2021\"\n", shell_toml_line(OLD)),
            );
            fx.put(
                SHELL_CONF,
                &format!(
                    "{{\n  \"productName\": \"GrokHub Shell\",\n  {}\n}}\n",
                    shell_conf_line(OLD)
                ),
            );
            fx.put("docs/REFERENCE.md", &sample_reference(OLD));
            fx.put(
                "CHANGELOG.md",
                "# Changelog\n\n## Unreleased\n\n- Carried bullet.\n\n## 3.0.2 — 2026-01-01\n\n- Old.\n",
            );
            fx.put("changelog.d/README.md", "# readme\n");
            fx.put("changelog.d/b-second.md", "# heading\n\nPlain line.\n");
            fx.put("changelog.d/a-first.md", "- First bullet.\n");
            fx
        }

        fn put(&self, rel: &str, body: &str) {
            let p = self.0.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }

        fn get(&self, rel: &str) -> String {
            fs::read_to_string(self.0.join(rel)).unwrap()
        }

        fn snapshot(&self) -> Vec<String> {
            FILES
                .iter()
                .chain(
                    [
                        "changelog.d/README.md",
                        "changelog.d/a-first.md",
                        "changelog.d/b-second.md",
                    ]
                    .iter(),
                )
                .map(|r| self.get(r))
                .collect()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fixture_starts_consistent() {
        let fx = Fixture::new();
        bump_check(&fx.0).unwrap();
    }

    /// Every nyx-* package in the real lockfiles is one the bump rewrites,
    /// so a new path dependency can't keep the old version and break --locked.
    #[test]
    fn lock_lists_cover_every_nyx_package_in_the_real_locks() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for (rel, packages) in LOCKS {
            let lock = fs::read_to_string(root.join(rel))
                .unwrap()
                .replace("\r\n", "\n");
            let mut found: Vec<&str> = lock
                .lines()
                .filter_map(|l| l.strip_prefix("name = \""))
                .filter_map(|l| l.strip_suffix('"'))
                .filter(|name| name.starts_with("nyx-"))
                .collect();
            found.sort_unstable();
            found.dedup();
            assert_eq!(found, packages.to_vec(), "{rel}");
        }
    }

    #[test]
    fn check_catches_a_stale_shell_lock() {
        let fx = Fixture::new();
        fx.put(
            "src-tauri/Cargo.lock",
            "[[package]]\nname = \"nyx-agent\"\nversion = \"3.0.1\"\n",
        );
        assert_eq!(
            bump_check(&fx.0).unwrap_err(),
            "src-tauri/Cargo.lock package nyx-agent is not version 3.0.2"
        );
    }

    #[test]
    fn check_catches_a_stale_shell_version() {
        let fx = Fixture::new();
        fx.put(
            "src-tauri/tauri.conf.json",
            "{\n  \"version\": \"0.1.0\",\n}\n",
        );
        assert_eq!(
            bump_check(&fx.0).unwrap_err(),
            "src-tauri/tauri.conf.json missing \"\\\"version\\\": \\\"3.0.2\\\",\""
        );
    }

    #[test]
    fn check_catches_a_pkgbuild_whose_pkgver_only_starts_with_version() {
        let fx = Fixture::new();
        fx.put("packaging/PKGBUILD", "pkgver=3.0.21\n");
        assert_eq!(
            bump_check(&fx.0).unwrap_err(),
            "packaging/PKGBUILD:1 has \"pkgver=3.0.21\", not \"pkgver=3.0.2\""
        );
    }

    #[test]
    fn check_catches_a_stale_pkgver_next_to_a_comment() {
        let fx = Fixture::new();
        fx.put("packaging/aur/PKGBUILD", "# pkgver=3.0.2\npkgver=3.0.1\n");
        assert_eq!(
            bump_check(&fx.0).unwrap_err(),
            "packaging/aur/PKGBUILD:2 has \"pkgver=3.0.1\", not \"pkgver=3.0.2\""
        );
        fx.put("packaging/aur/PKGBUILD", "# pkgver=3.0.2\n");
        assert_eq!(
            bump_check(&fx.0).unwrap_err(),
            "packaging/aur/PKGBUILD missing \"pkgver=3.0.2\""
        );
    }

    #[test]
    fn check_catches_a_srcinfo_pointing_at_another_tag() {
        let fx = Fixture::new();
        fx.put(
            "packaging/aur/.SRCINFO",
            "pkgver = 3.0.2\nsource = grokhub::git+#tag=v3.0.21\n",
        );
        assert_eq!(
            bump_check(&fx.0).unwrap_err(),
            "packaging/aur/.SRCINFO:2 has \"#tag=v3.0.21\", not \"#tag=v3.0.2\""
        );
        fx.put(
            "packaging/aur/.SRCINFO",
            "pkgver = 3.0.2\nsource = grokhub::git+#tag=v3.0.2\nsource = other::git+#tag=v2.9.0\n",
        );
        assert_eq!(
            bump_check(&fx.0).unwrap_err(),
            "packaging/aur/.SRCINFO:3 has \"#tag=v2.9.0\", not \"#tag=v3.0.2\""
        );
    }

    #[test]
    fn check_catches_a_workspace_version_hidden_behind_a_comment() {
        let fx = Fixture::new();
        fx.put(
            "Cargo.toml",
            "[workspace.package]\n# version = \"3.0.2\"\nversion = \"3.0.1\"\n[workspace.dependencies]\n",
        );
        assert_eq!(
            bump_check(&fx.0).unwrap_err(),
            "Cargo.toml [workspace.package] version is not 3.0.2"
        );
    }

    #[test]
    fn apply_updates_every_copy_and_folds_changelog() {
        let fx = Fixture::new();
        bump_apply(&fx.0, NEW).unwrap();
        bump_check(&fx.0).unwrap();
        assert_eq!(read_version(&fx.0).unwrap(), NEW);
        assert!(!fx.get("Cargo.lock").contains(OLD));
        assert_eq!(
            fx.get("src-tauri/Cargo.lock"),
            "[[package]]\nname = \"nyx-agent\"\nversion = \"3.1.0\"\n\n\
             [[package]]\nname = \"nyx-code\"\nversion = \"3.1.0\"\n\n\
             [[package]]\nname = \"nyx-core\"\nversion = \"3.1.0\"\n\n\
             [[package]]\nname = \"nyx-desktop\"\nversion = \"3.1.0\"\n\n\
             [[package]]\nname = \"nyx-fps-probe\"\nversion = \"3.1.0\"\n\n\
             [[package]]\nname = \"nyx-hub\"\nversion = \"3.1.0\"\n\n\
             [[package]]\nname = \"nyx-proto\"\nversion = \"3.1.0\"\n\n\
             [[package]]\nname = \"nyx-shell\"\nversion = \"3.1.0\"\n\n"
        );
        assert_eq!(
            fx.get("src-tauri/Cargo.toml"),
            "[package]\nname = \"nyx-shell\"\nversion = \"3.1.0\"\nedition = \"2021\"\n"
        );
        assert_eq!(
            fx.get("src-tauri/tauri.conf.json"),
            "{\n  \"productName\": \"GrokHub Shell\",\n  \"version\": \"3.1.0\",\n}\n"
        );
        assert_eq!(
            fx.get("packaging/aur/.SRCINFO"),
            "pkgver = 3.1.0\nsource = grokhub::git+#tag=v3.1.0\n"
        );
        // Dependency version in [workspace.dependencies] is untouched.
        assert!(fx
            .get("Cargo.toml")
            .contains(&format!("serde = {{ version = \"{OLD}\" }}")));

        let log = fx.get("CHANGELOG.md");
        assert!(log.starts_with("# Changelog\n\n## Unreleased\n\n## 3.1.0 — "));
        let carried = log.find("- Carried bullet.").unwrap();
        let first = log.find("- First bullet.").unwrap();
        let plain = log.find("- Plain line.").unwrap();
        assert!(carried < first && first < plain, "order: {log}");
        assert!(!log.contains("# heading"));
        assert!(log.contains("## 3.0.2 — 2026-01-01"));
        assert!(log.contains(
            "- Plain line.\n\n\
             - Shell (Tauri): `nyx-agent-v3.1.0-linux-amd64.deb`, \
             `nyx-agent-v3.1.0-linux-amd64.AppImage`, `Nyx-Agent-Setup-3.1.0.exe` \
             and `nyx-agent-v3.1.0-macos-arm64.dmg`.\n\
             - Arch: the AUR recipe at `pkgver=3.1.0`.\n"
        ));
        for retired in ["grokhub-linux-v", "GrokHub-Setup-", "grokhub-windows-v"] {
            assert!(!log.contains(retired), "{retired} still in {log}");
        }

        assert!(fx.0.join("changelog.d/README.md").exists());
        assert!(!fx.0.join("changelog.d/a-first.md").exists());
        assert!(!fx.0.join("changelog.d/b-second.md").exists());
    }

    #[test]
    fn dry_run_plans_but_writes_nothing() {
        let fx = Fixture::new();
        let before = fx.snapshot();
        let plan = plan_bump(&fx.0, NEW, "2026-10-15").unwrap();
        assert_eq!(fx.snapshot(), before);
        let summary = plan.summary();
        for rel in FILES {
            assert!(summary.contains(&format!("write  {rel}")), "{rel} missing");
        }
        assert!(summary.contains("remove changelog.d/a-first.md"));
        assert!(!summary.contains("README.md"));
        let log = &plan
            .writes
            .iter()
            .find(|(r, _)| r == "CHANGELOG.md")
            .unwrap()
            .1;
        assert!(log.contains("## 3.1.0 — 2026-10-15"));
    }

    #[test]
    fn rejects_bad_same_and_drifted_versions_without_writing() {
        let fx = Fixture::new();
        let before = fx.snapshot();
        assert!(bump_apply(&fx.0, "3.1").unwrap_err().contains("not semver"));
        assert!(bump_apply(&fx.0, OLD)
            .unwrap_err()
            .contains("nothing to bump"));

        fx.put("packaging/PKGBUILD", "pkgver=9.9.9\n");
        let drifted = fx.snapshot();
        let err = bump_apply(&fx.0, NEW).unwrap_err();
        assert!(err.contains("refusing to bump"), "{err}");
        assert_eq!(fx.snapshot(), drifted);
        assert_ne!(drifted, before);
    }

    #[test]
    fn planning_failure_leaves_tree_untouched() {
        let fx = Fixture::new();
        // Passes --check but cannot be folded: no section after Unreleased.
        fx.put("CHANGELOG.md", "# Changelog\n\n## Unreleased\n\n- x\n");
        let before = fx.snapshot();
        let err = bump_apply(&fx.0, NEW).unwrap_err();
        assert!(err.contains("no version section"), "{err}");
        assert_eq!(fx.snapshot(), before);
        assert_eq!(read_version(&fx.0).unwrap(), OLD);
    }

    #[test]
    fn empty_fragments_still_produce_a_section() {
        let fx = Fixture::new();
        fx.put(
            "CHANGELOG.md",
            "# Changelog\n\n## Unreleased\n\n## 3.0.2 — 2026-01-01\n\n- Old.\n",
        );
        fs::remove_file(fx.0.join("changelog.d/a-first.md")).unwrap();
        fs::remove_file(fx.0.join("changelog.d/b-second.md")).unwrap();
        bump_apply(&fx.0, NEW).unwrap();
        assert!(fx
            .get("CHANGELOG.md")
            .contains("- (no changelog fragments)"));
    }

    #[test]
    fn replace_line_exact_and_civil_date_overflow_guards() {
        let src = "# old pkgver=1.0.0\npkgver=1.0.0\n";
        assert_eq!(
            replace_line_exact(src, "pkgver=1.0.0", "pkgver=1.0.1"),
            Some("# old pkgver=1.0.0\npkgver=1.0.1\n".into())
        );
        assert_eq!(
            replace_line_exact("# pkgver=1.0.0\n", "pkgver=1.0.0", "pkgver=1.0.1"),
            None
        );
        assert!(civil_date_from_unix(i64::MAX).is_some());
        assert!(civil_date_from_unix(i64::MIN).is_some());
        assert_eq!(civil_date_from_unix(0), Some("1970-01-01".into()));
    }
}
