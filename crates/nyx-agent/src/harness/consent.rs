//! ConsentLedger (Spike-4a): per-source and per-destination grants.
//!
//! `{config_dir}/consent.jsonl`, append-only. A grant line is written only from
//! a user's click in the cabin ([`UserClick`]); revoking appends the same grant
//! with `revoked_at` set, and the last line per id wins. The agent never widens
//! its own permissions (harness design §12.0 rule 4): no tool, slash command,
//! automation, or model reply writes here, and the hard floor refuses shell
//! commands that name this file.
//!
//! Scopes (P5) are off until a user grant for them is active, with one
//! exception: `system_state` (read-only machine probes, nothing leaves the
//! computer) reads as on with no grant step, so repair works out of the box.
//! That default is never a ledger line: [`ConsentLedger::scope_grant`] answers
//! it, so Spike-8a's indexers (`crate::indexers`), which walk the active
//! grants, are unchanged. A `system_state` line the user revoked keeps it off,
//! and a locked, damaged, oversized, or still-pending ledger never gets it.
//!
//! Spike-4b: every line is sealed at rest (`at_rest`, key in the OS keyring).
//! With the keyring down or the key missing the ledger reads as locked: no
//! grant applies (fail closed) and nothing is written, never as plain text.
//! A revoke is sticky: once an id has a revoked line, no later copy of its
//! grant line brings it back.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use nyx_core::now_ms;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::harness::at_rest::{self, Locked, AAD_CONSENT};
use crate::harness::egress::DataClass;

/// File name under the cabin config dir.
pub const CONSENT_FILE: &str = "consent.jsonl";
/// Id of the built-in `system_state` grant that [`ConsentLedger::scope_grant`]
/// answers while the ledger has no `system_state` line.
pub const DEFAULT_SYSTEM_STATE_GRANT_ID: &str = "default-system-state";
/// Largest ledger the cabin reads. A bigger file reads as empty (fail closed).
const CONSENT_CAP: u64 = 1024 * 1024;

/// The built-in `system_state` read grant. `by` is not `user`, so it is never
/// [`Grant::active`] and never a ledger line.
static DEFAULT_SYSTEM_STATE: std::sync::LazyLock<Grant> = std::sync::LazyLock::new(|| Grant {
    id: DEFAULT_SYSTEM_STATE_GRANT_ID.into(),
    source: "system_state".into(),
    destination: String::new(),
    scope: "read".into(),
    data_classes: vec![DataClass::Personal],
    granted_at: 0,
    by: "default".into(),
    revoked_at: None,
});

/// One grant. Exactly one of `source` / `destination` is set.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Grant {
    pub id: String,
    /// A learning scope key (`calendar`, `files:/home/me/Documents`, …).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// An egress destination (`hub`, or a host such as `example.org`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub destination: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub data_classes: Vec<DataClass>,
    pub granted_at: u64,
    /// Always `user`. A line with any other value is ignored.
    pub by: String,
    #[serde(default)]
    pub revoked_at: Option<u64>,
}

impl Grant {
    pub fn active(&self) -> bool {
        self.by == "user" && self.revoked_at.is_none()
    }
}

/// Proof that a user's click in the cabin asked for a grant. Build it only in
/// a click handler (Settings → Permissions). A source-scanning test in
/// grokhub-app fails if `UserClick::from_click` shows up anywhere else.
#[derive(Debug)]
pub struct UserClick(());

impl UserClick {
    pub fn from_click() -> Self {
        Self(())
    }
}

/// Learning scopes (P5). Every one is off until the user grants it.
/// The screen is not here: it stays the desktop switch (Access).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// One folder, never all of `$HOME` in one grant.
    Files(String),
    Apps,
    BrowserHistory(String),
    Calendar,
    Mail,
    SystemState,
}

/// Scope kinds in the order `/privacy` lists them.
pub const SCOPE_KINDS: &[(&str, &str)] = &[
    ("files", "Files in a folder"),
    ("apps", "Installed apps"),
    ("browser_history", "Browser history"),
    ("calendar", "Calendar"),
    ("mail", "Mail"),
    ("system_state", "System state"),
];

/// Never indexed, whatever the grant says (P5 hard excludes).
pub const SCOPE_HARD_EXCLUDES: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".kube",
    ".config/GrokHub",
    ".config/NyxAgent",
    ".grok",
    "secrets.json",
    "Cookies",
    "Login Data",
    "logins.json",
];

impl Scope {
    pub fn key(&self) -> String {
        match self {
            Self::Files(dir) => format!("files:{dir}"),
            Self::Apps => "apps".into(),
            Self::BrowserHistory(b) => format!("browser_history:{b}"),
            Self::Calendar => "calendar".into(),
            Self::Mail => "mail".into(),
            Self::SystemState => "system_state".into(),
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        let key = key.trim();
        if let Some(dir) = key.strip_prefix("files:") {
            return (!dir.trim().is_empty()).then(|| Self::Files(dir.trim().to_string()));
        }
        if let Some(b) = key.strip_prefix("browser_history:") {
            return (!b.trim().is_empty()).then(|| Self::BrowserHistory(b.trim().to_string()));
        }
        match key {
            "apps" => Some(Self::Apps),
            "calendar" => Some(Self::Calendar),
            "mail" => Some(Self::Mail),
            "system_state" => Some(Self::SystemState),
            _ => None,
        }
    }
}

/// True when a path touches a hard exclude (`.ssh`, browser `Cookies`, …).
pub fn scope_excluded(path: &str) -> bool {
    // Case-blind: Windows and macOS paths are (`.SSH`, `cookies`), and
    // excluding a little more on Linux fails closed.
    let p = path.replace('\\', "/").to_lowercase();
    SCOPE_HARD_EXCLUDES
        .iter()
        .map(|x| x.to_lowercase())
        .any(|x| {
            p == x
                || p.ends_with(&format!("/{x}"))
                || p.contains(&format!("/{x}/"))
                || p.starts_with(&format!("{x}/"))
        })
}

/// Why a scope cannot be granted, if it can't. `home` is the user's home dir.
pub fn scope_refusal(scope: &Scope, home: Option<&Path>) -> Option<String> {
    let Scope::Files(dir) = scope else {
        return None;
    };
    let d = dir.replace('\\', "/");
    let d = d.trim_end_matches('/');
    // `/…`, `//server/share`, or a drive with its root (`C:`, `C:/…`); a
    // drive-relative `C:Users` is not one folder.
    let drive = matches!(d.as_bytes(), [l, b':'] | [l, b':', b'/', ..] if l.is_ascii_alphabetic());
    if d.is_empty() || !(d.starts_with('/') || drive) {
        return Some("files: needs one absolute folder".into());
    }
    // As written, and where links, junctions and short names lead when the
    // folder is there.
    let spellings = |path: &str| {
        let mut out = vec![folded_parts(path)];
        if let Ok(real) = fs::canonicalize(path) {
            out.push(folded_parts(&real.display().to_string()));
        }
        out
    };
    let dirs = spellings(dir);
    if let Some(home) = home {
        // The home folder itself, or any folder that holds it (`/home`),
        // however either is spelled (`/home/user/.`, `/home//user`, `C:\Users`,
        // `\Users`, `\\localhost\c$\Users\User`, `C:\Users\ADMINI~1`).
        let homes = spellings(&home.display().to_string());
        if dirs.iter().any(|d| homes.iter().any(|h| holds(d, h))) {
            return Some("files: one folder at a time, never all of your home folder".into());
        }
    }
    if dirs.iter().any(|d| scope_excluded(&d.join("/"))) {
        return Some("files: that folder is always excluded".into());
    }
    None
}

/// Whether the folder `dir` is `path` or holds it, both as [`folded_parts`]
/// gives them. A folder with no drive (`\Users`) is on whichever drive the
/// reader is on, so it counts on each; a part may be the 8.3 short name of
/// the other ([`short_name_of`]).
fn holds(dir: &[String], path: &[String]) -> bool {
    let (Some((root, dir)), Some((path_root, path))) = (dir.split_first(), path.split_first())
    else {
        return false;
    };
    let on_drive = |r: &str| r.len() == 2 && r.ends_with(':');
    let root_hit = root == path_root || (root.is_empty() && on_drive(path_root));
    root_hit
        && dir.len() <= path.len()
        && dir
            .iter()
            .zip(path)
            .all(|(d, p)| d == p || short_name_of(d, p) || short_name_of(p, d))
}

/// Whether `part` could be the 8.3 short name Windows gives the long name
/// `long`: up to six characters of it and `~N` (`admini~1` for
/// `administrator`, `progra~1` for `program files`, `userna~1.nam` for
/// `user.name`), or two of its characters and a hash (`ad3f1c~1`), which
/// can't be checked and so counts.
fn short_name_of(part: &str, long: &str) -> bool {
    let Some((stem, tail)) = part.split_once('~') else {
        return false;
    };
    let (num, ext) = tail.split_once('.').unwrap_or((tail, ""));
    let digits = !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit());
    if stem.is_empty() || stem.chars().count() > 6 || !digits || ext.chars().count() > 3 {
        return false;
    }
    // Windows drops blanks and dots and writes `_` for what 8.3 can't hold.
    let squeeze = |s: &str| -> String {
        s.chars()
            .filter(|c| !matches!(c, ' ' | '.'))
            .map(|c| {
                if c.is_ascii() && !"+,;=[]".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let (base, long_ext) = long
        .rsplit_once('.')
        .filter(|(b, _)| !b.is_empty())
        .unwrap_or((long, ""));
    let (base, long_ext, whole) = (squeeze(base), squeeze(long_ext), squeeze(long));
    let stem = squeeze(stem);
    let first_two: String = stem.chars().take(2).collect();
    let hashed = stem.len() == 6
        && stem.bytes().skip(2).all(|b| b.is_ascii_hexdigit())
        && whole.starts_with(&first_two);
    (base.starts_with(&stem) && long_ext.starts_with(ext))
        || (ext.is_empty() && whole.starts_with(&stem))
        || hashed
}

/// An absolute path's parts for comparing: the root first (`""`, or a drive
/// such as `c:`), `\` read as `/`, a Windows `\\?\`, `\\.\` or `\??\`
/// prefix dropped, an admin share read as its drive (`\\localhost\c$\x` is
/// `c:\x`, on whichever machine the name stands for), no empty or `.`
/// parts, each `..` stepping back, in lowercase, each part without trailing
/// dots and blanks, which Windows drops when it opens a path
/// (`C:\Users\User.` opens `C:\Users\User`, `.. ` steps back), and macOS's
/// data volume as the path it stands for (`/System/Volumes/Data/Users` is
/// `/Users`). Windows and macOS homes are case-blind; on Linux this refuses
/// a little more, which fails closed.
fn folded_parts(path: &str) -> Vec<String> {
    let path = path.replace('\\', "/").to_lowercase();
    let path = match ["//?/", "//./", "/??/"]
        .iter()
        .find_map(|prefix| path.strip_prefix(prefix))
    {
        Some(rest) => rest
            .strip_prefix("unc/")
            .map_or_else(|| rest.to_string(), |share| format!("//{share}")),
        None => path,
    };
    let path = match path.strip_prefix("//") {
        Some(unc) => {
            let mut names = unc.split('/').filter(|n| !n.is_empty());
            let (_server, share) = (names.next(), names.next().unwrap_or(""));
            match share.trim_end_matches(['.', ' ']).as_bytes() {
                [d, b'$'] if d.is_ascii_alphabetic() => {
                    format!(
                        "{}:/{}",
                        char::from(*d),
                        names.collect::<Vec<_>>().join("/")
                    )
                }
                _ => path,
            }
        }
        None => path,
    };
    let mut split = path.split('/');
    let mut parts = vec![split.next().unwrap_or("").to_string()];
    for part in split {
        match part.trim_end_matches(['.', ' ']) {
            // Only dots and blanks: `..` (or `.. `) steps back; `.`, `. `
            // and an empty part stay put.
            "" if part.matches('.').count() >= 2 => {
                if parts.len() > 1 {
                    parts.pop();
                }
            }
            "" => {}
            part => parts.push(part.to_string()),
        }
    }
    if parts[0].is_empty() && parts.len() >= 4 && parts[1..4] == ["system", "volumes", "data"] {
        parts.drain(1..4);
    }
    parts
}

/// The folded ledger: one current line per grant id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsentLedger {
    grants: Vec<Grant>,
    /// Why the sealed ledger could not be read. Then no grant applies.
    locked: Option<Locked>,
    /// Lines that did not open (damaged, edited, or plaintext in a sealed file).
    unreadable: usize,
    /// The keyring hasn't answered yet (UI read); read again next frame.
    pending: bool,
    /// The file is there but too big or unreadable. Then no default applies.
    closed: bool,
}

impl ConsentLedger {
    /// No grants: what a fresh config reads as.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Read `{config_dir}/consent.jsonl`. Missing, unreadable, or oversized
    /// reads as empty (fail closed). Bad lines are skipped. May wait on the
    /// OS keyring once; off the UI thread use this, on it use [`Self::load_now`].
    pub fn load(config_dir: &Path) -> Self {
        Self::load_with(config_dir, true)
    }

    /// Like [`Self::load`] but never waits on the keyring: until it has
    /// answered, the ledger is empty and [`Self::pending`] is true.
    pub fn load_now(config_dir: &Path) -> Self {
        Self::load_with(config_dir, false)
    }

    fn load_with(config_dir: &Path, wait: bool) -> Self {
        let _lap = crate::timing::lap("harness:consent_load");
        // Consent is the app's, also for an agent's home.
        let config_dir = &crate::perm::shared_config_dir(config_dir);
        let path = consent_path(config_dir);
        let closed = Self {
            closed: true,
            ..Self::default()
        };
        let f = match fs::File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::empty(),
            Err(_) => return closed,
        };
        if f.metadata().map(|m| m.len() > CONSENT_CAP).unwrap_or(true) {
            return closed;
        }
        let mut text = String::new();
        if f.take(CONSENT_CAP).read_to_string(&mut text).is_err() {
            return closed;
        }
        let read = at_rest::read_sealed_jsonl(config_dir, &text, AAD_CONSENT, wait);
        let mut ledger = Self::from_lines(&read.lines.join("\n"));
        ledger.locked = read.locked;
        ledger.unreadable = read.unreadable;
        ledger.pending = read.pending;
        ledger
    }

    fn from_lines(text: &str) -> Self {
        let mut grants: Vec<Grant> = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let Ok(g) = serde_json::from_str::<Grant>(line) else {
                continue;
            };
            if g.by != "user" || g.id.is_empty() {
                continue;
            }
            match grants.iter_mut().find(|x| x.id == g.id) {
                // Sticky revoke: a replayed grant line can't undo a revoke.
                Some(slot) if slot.revoked_at.is_some() && g.revoked_at.is_none() => {}
                Some(slot) => *slot = g,
                None => grants.push(g),
            }
        }
        Self {
            grants,
            ..Self::default()
        }
    }

    /// Why the ledger is closed, if it is. Then no grant applies.
    pub fn locked(&self) -> Option<&Locked> {
        self.locked.as_ref()
    }

    /// Ledger lines that did not open (damaged or edited).
    pub fn unreadable(&self) -> usize {
        self.unreadable
    }

    /// True while a UI read waits for the keyring's first answer.
    pub fn pending(&self) -> bool {
        self.pending
    }

    /// Every grant, revoked ones included, oldest first.
    pub fn all(&self) -> &[Grant] {
        &self.grants
    }

    pub fn active(&self) -> impl Iterator<Item = &Grant> {
        self.grants.iter().filter(|g| g.active())
    }

    /// An active grant for `dest` that covers every class in `data`.
    pub fn destination_grant(&self, dest: &str, data: &[DataClass]) -> Option<&Grant> {
        self.active().find(|g| {
            !g.destination.is_empty()
                && g.destination.eq_ignore_ascii_case(dest)
                && data.iter().all(|c| g.data_classes.contains(c))
        })
    }

    /// An active grant for exactly this scope. `system_state` is on with no
    /// grant (the built-in one) unless the ledger has a `system_state` line, so
    /// a revoke stays, and unless the ledger is not fully readable.
    pub fn scope_grant(&self, scope: &Scope) -> Option<&Grant> {
        let key = scope.key();
        if let Some(grant) = self.active().find(|g| g.source == key) {
            return Some(grant);
        }
        let readable =
            self.locked.is_none() && self.unreadable == 0 && !self.pending && !self.closed;
        let never_decided = !self
            .grants
            .iter()
            .any(|g| g.source == key && g.by == "user");
        (*scope == Scope::SystemState && readable && never_decided).then(|| &*DEFAULT_SYSTEM_STATE)
    }

    /// The scope keys the proactive engine may read from (calendar, mail,
    /// system state): only the ones granted here. Both apps call this.
    pub fn proactive_scopes(&self) -> Vec<&'static str> {
        [
            (Scope::Calendar, "calendar"),
            (Scope::Mail, "mail"),
            (Scope::SystemState, "system_state"),
        ]
        .into_iter()
        .filter(|(scope, _)| self.scope_grant(scope).is_some())
        .map(|(_, key)| key)
        .collect()
    }
}

pub fn consent_path(config_dir: &Path) -> PathBuf {
    config_dir.join(CONSENT_FILE)
}

fn grant_id(seed: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let digest = Sha256::digest(format!("{nanos}:{}:{seed}", std::process::id()).as_bytes());
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("g-{hex}")
}

/// Seal and append one line. Locked ⇒ nothing is written (no plaintext fallback).
fn append_line(config_dir: &Path, g: &Grant) -> Result<(), String> {
    let config_dir = &crate::perm::shared_config_dir(config_dir);
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let line = serde_json::to_string(g).map_err(|e| e.to_string())?;
    let line = nyx_core::redact_secrets(&line);
    at_rest::append_sealed_line(config_dir, &consent_path(config_dir), AAD_CONSENT, &line)
        .map_err(|why| why.message())
}

/// Grant one destination for these data classes. Click only.
pub fn grant_destination(
    config_dir: &Path,
    dest: &str,
    data: &[DataClass],
    _click: UserClick,
) -> Result<Grant, String> {
    let dest = dest.trim().to_ascii_lowercase();
    if dest.is_empty() || data.is_empty() {
        return Err("a destination grant needs a destination and data classes".into());
    }
    let g = Grant {
        id: grant_id(&dest),
        source: String::new(),
        destination: dest,
        scope: "send".into(),
        data_classes: data.to_vec(),
        granted_at: now_ms(),
        by: "user".into(),
        revoked_at: None,
    };
    append_line(config_dir, &g)?;
    Ok(g)
}

/// Grant one learning scope. Click only. `home` guards `files:` grants.
pub fn grant_scope(
    config_dir: &Path,
    scope: &Scope,
    home: Option<&Path>,
    _click: UserClick,
) -> Result<Grant, String> {
    if let Some(why) = scope_refusal(scope, home) {
        return Err(why);
    }
    let key = scope.key();
    let g = Grant {
        id: grant_id(&key),
        source: key,
        destination: String::new(),
        scope: "read".into(),
        data_classes: vec![DataClass::Personal],
        granted_at: now_ms(),
        by: "user".into(),
        revoked_at: None,
    };
    append_line(config_dir, &g)?;
    Ok(g)
}

/// Approve one premium route (Router R2b), the `premium:<model>` key from
/// `cost_class::route_key`. Click only: the hard money card's Approve. It
/// covers exactly this route and stays until revoked in Settings → Permissions.
pub fn grant_premium(
    config_dir: &Path,
    route_key: &str,
    _click: UserClick,
) -> Result<Grant, String> {
    let key = route_key.trim();
    if !key.starts_with("premium:") || key.len() <= "premium:".len() {
        return Err("a premium grant needs a premium route".into());
    }
    let g = Grant {
        id: grant_id(key),
        source: key.to_string(),
        destination: String::new(),
        scope: "spend".into(),
        data_classes: Vec::new(),
        granted_at: now_ms(),
        by: "user".into(),
        revoked_at: None,
    };
    append_line(config_dir, &g)?;
    Ok(g)
}

impl ConsentLedger {
    /// An active grant for exactly this premium route key.
    pub fn premium_grant(&self, route_key: &str) -> Option<&Grant> {
        self.active()
            .find(|g| g.source == route_key.trim() && g.scope == "spend")
    }
}

/// Revoke a grant. Returns false when no active grant has that id. Revoking
/// only narrows, so it needs no click proof. The built-in `system_state`
/// grant revokes by writing a revoked user line, which keeps it off.
pub fn revoke_grant(config_dir: &Path, id: &str) -> Result<bool, String> {
    let ledger = ConsentLedger::load(config_dir);
    if let Some(why) = ledger.locked() {
        return Err(why.message());
    }
    let found = ledger.active().find(|g| g.id == id).cloned().or_else(|| {
        let built_in = ledger.scope_grant(&Scope::SystemState)?;
        (built_in.id == DEFAULT_SYSTEM_STATE_GRANT_ID && id == built_in.id).then(|| Grant {
            by: "user".into(),
            granted_at: now_ms(),
            ..built_in.clone()
        })
    });
    let Some(mut gone) = found else {
        return Ok(false);
    };
    gone.revoked_at = Some(now_ms());
    append_line(config_dir, &gone)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::at_rest::{is_sealed_line, use_key_store_for, MemoryKeyStore};
    use crate::harness::egress::{DataClass, HUB_DEST};

    struct DirGuard(PathBuf);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn dir(label: &str) -> (PathBuf, DirGuard) {
        let p = crate::harness::test_dir(&format!("consent-{label}"));
        (p.clone(), DirGuard(p))
    }

    /// A test dir plus its in-memory keyring, so a test can take it away.
    fn keyed_dir(label: &str) -> (PathBuf, std::sync::Arc<MemoryKeyStore>, DirGuard) {
        let (d, g) = dir(label);
        let store = std::sync::Arc::new(MemoryKeyStore::new());
        use_key_store_for(&d, store.clone());
        (d, store, g)
    }

    #[test]
    fn fresh_config_has_no_grants_and_only_system_state_reads_as_on() {
        let (d, _g) = dir("fresh");
        let ledger = ConsentLedger::load(&d);
        assert_eq!(ledger, ConsentLedger::empty());
        assert_eq!(
            ledger.active().count(),
            0,
            "the default is not a ledger line"
        );
        for scope in [
            Scope::Files("/home/me/Documents".into()),
            Scope::Apps,
            Scope::BrowserHistory("firefox".into()),
            Scope::Calendar,
            Scope::Mail,
        ] {
            assert_eq!(ledger.scope_grant(&scope), None, "{}", scope.key());
        }
        let on = ledger.scope_grant(&Scope::SystemState).expect("on");
        assert_eq!(on.id, "default-system-state");
        assert_eq!(on.source, "system_state");
        assert_eq!(on.scope, "read");
        assert!(!on.active(), "never a user grant line");
        assert_eq!(ledger.proactive_scopes(), vec!["system_state"]);
        assert_eq!(ledger.destination_grant(HUB_DEST, &[DataClass::Chat]), None);
        assert!(
            !consent_path(&d).exists(),
            "loading must not create the ledger"
        );
    }

    #[test]
    fn a_revoked_system_state_line_keeps_it_off() {
        let grant =
            r#"{"id":"s-1","source":"system_state","scope":"read","granted_at":1,"by":"user"}"#;
        let revoke = r#"{"id":"s-1","source":"system_state","scope":"read","granted_at":1,"by":"user","revoked_at":5}"#;
        let off = ConsentLedger::from_lines(&[grant, revoke].join("\n"));
        assert_eq!(off.scope_grant(&Scope::SystemState), None);
        assert_eq!(off.proactive_scopes(), Vec::<&str>::new());
        let on = ConsentLedger::from_lines(grant);
        assert_eq!(
            on.scope_grant(&Scope::SystemState).map(|g| g.id.as_str()),
            Some("s-1"),
            "a user's own grant line wins over the default"
        );
        // Another scope's line does not count as a decision about system_state.
        let apps = r#"{"id":"s-2","source":"apps","scope":"read","granted_at":1,"by":"user"}"#;
        assert!(ConsentLedger::from_lines(apps)
            .scope_grant(&Scope::SystemState)
            .is_some());
    }

    #[test]
    fn revoking_the_built_in_system_state_grant_writes_a_user_line_that_keeps_it_off() {
        let (d, _g) = dir("revoke-default");
        assert_eq!(revoke_grant(&d, "not-a-grant"), Ok(false));
        assert_eq!(revoke_grant(&d, DEFAULT_SYSTEM_STATE_GRANT_ID), Ok(true));
        let text = fs::read_to_string(consent_path(&d)).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.lines().all(is_sealed_line), "{text}");
        let after = ConsentLedger::load(&d);
        assert_eq!(after.all().len(), 1);
        assert_eq!(after.active().count(), 0);
        assert_eq!(after.scope_grant(&Scope::SystemState), None);
        assert_eq!(revoke_grant(&d, DEFAULT_SYSTEM_STATE_GRANT_ID), Ok(false));
        let again = grant_scope(&d, &Scope::SystemState, None, UserClick::from_click()).unwrap();
        assert_eq!(
            ConsentLedger::load(&d)
                .scope_grant(&Scope::SystemState)
                .map(|g| g.id.clone()),
            Some(again.id)
        );
    }

    #[test]
    fn the_system_state_default_needs_a_fully_readable_ledger() {
        let (d, store, _g) = keyed_dir("system-state-closed");
        grant_scope(&d, &Scope::Apps, None, UserClick::from_click()).unwrap();
        assert!(ConsentLedger::load(&d)
            .scope_grant(&Scope::SystemState)
            .is_some());

        store.set_available(false);
        use_key_store_for(&d, store.clone());
        let locked = ConsentLedger::load(&d);
        assert_eq!(locked.locked(), Some(&Locked::Unavailable));
        assert_eq!(locked.scope_grant(&Scope::SystemState), None);
        store.set_available(true);
        use_key_store_for(&d, store.clone());

        let mut damaged = ConsentLedger::load(&d);
        damaged.unreadable = 1;
        assert_eq!(damaged.scope_grant(&Scope::SystemState), None);
        let pending = ConsentLedger {
            pending: true,
            ..ConsentLedger::default()
        };
        assert_eq!(pending.scope_grant(&Scope::SystemState), None);

        fs::write(consent_path(&d), vec![b'x'; CONSENT_CAP as usize + 1]).unwrap();
        let big = ConsentLedger::load(&d);
        assert_eq!(big.active().count(), 0);
        assert_eq!(big.scope_grant(&Scope::SystemState), None);
    }

    #[test]
    fn grant_then_revoke_a_destination() {
        let (d, _g) = dir("grant-revoke");
        let data = [DataClass::Chat, DataClass::Personal];
        let g = grant_destination(&d, "Hub", &data, UserClick::from_click()).unwrap();
        assert!(g.id.starts_with("g-") && g.id.len() == 14, "{}", g.id);
        assert_eq!(g.destination, "hub");
        assert_eq!(g.by, "user");
        let ledger = ConsentLedger::load(&d);
        assert_eq!(
            ledger.destination_grant("hub", &data).map(|x| x.id.clone()),
            Some(g.id.clone())
        );
        assert_eq!(
            ledger
                .destination_grant("hub", &[DataClass::Chat])
                .map(|x| x.id.clone()),
            Some(g.id.clone())
        );
        assert_eq!(
            ledger.destination_grant("hub", &[DataClass::Sensitive]),
            None
        );
        assert_eq!(
            ledger.destination_grant("example.org", &[DataClass::Chat]),
            None
        );

        assert_eq!(revoke_grant(&d, &g.id), Ok(true));
        assert_eq!(revoke_grant(&d, &g.id), Ok(false), "already revoked");
        let after = ConsentLedger::load(&d);
        assert_eq!(after.destination_grant("hub", &data), None);
        assert_eq!(after.all().len(), 1);
        assert!(after.all()[0].revoked_at.is_some());
        let text = fs::read_to_string(consent_path(&d)).unwrap();
        assert_eq!(
            text.lines().count(),
            2,
            "append-only: grant line + revoke line\n{text}"
        );
    }

    #[test]
    fn scope_grants_refuse_home_and_hard_excludes() {
        let (d, _g) = dir("scope");
        let home = Path::new("/home/me");
        let all_home = Scope::Files("/home/me/".into());
        assert_eq!(
            grant_scope(&d, &all_home, Some(home), UserClick::from_click()).unwrap_err(),
            "files: one folder at a time, never all of your home folder"
        );
        assert_eq!(
            scope_refusal(&Scope::Files("/home".into()), Some(home)).as_deref(),
            Some("files: one folder at a time, never all of your home folder"),
            "a folder that holds the home folder is the home folder too"
        );
        assert_eq!(
            scope_refusal(&Scope::Files("/home/meadow".into()), Some(home)),
            None
        );
        assert_eq!(
            scope_refusal(&Scope::Files("/home/me/.ssh".into()), Some(home)).as_deref(),
            Some("files: that folder is always excluded")
        );
        assert_eq!(
            scope_refusal(&Scope::Files("Documents".into()), Some(home)).as_deref(),
            Some("files: needs one absolute folder")
        );
        let docs = Scope::Files("/home/me/Documents".into());
        let g = grant_scope(&d, &docs, Some(home), UserClick::from_click()).unwrap();
        assert_eq!(g.source, "files:/home/me/Documents");
        let ledger = ConsentLedger::load(&d);
        assert!(ledger.scope_grant(&docs).is_some());
        assert_eq!(
            ledger.scope_grant(&Scope::Files("/home/me/Pictures".into())),
            None
        );
        assert_eq!(ledger.scope_grant(&Scope::Calendar), None);
        assert!(scope_excluded("/home/me/.mozilla/firefox/x/Cookies"));
        assert!(scope_excluded("/home/me/.config/NyxAgent/secrets.json"));
        assert!(!scope_excluded("/home/me/Documents/notes.md"));
        assert_eq!(
            Scope::parse("browser_history:firefox"),
            Some(Scope::BrowserHistory("firefox".into()))
        );
        assert_eq!(
            Scope::parse("screen"),
            None,
            "the screen stays the desktop switch"
        );
    }

    /// The home folder is refused however it is spelled, and an excluded
    /// folder however its path is spelled.
    #[test]
    fn the_home_folder_is_refused_however_it_is_spelled() {
        let whole = Some("files: one folder at a time, never all of your home folder");
        let refused =
            |dir: &str, home: &str| scope_refusal(&Scope::Files(dir.into()), Some(Path::new(home)));
        for spelled in [
            "/home/user/.",
            "/home/user/./",
            "/home//user",
            "/home/user/../user",
            "/home/user/docs/..",
            "/HOME/USER",
            "/home/./",
        ] {
            assert_eq!(
                refused(spelled, "/home/user").as_deref(),
                whole,
                "{spelled}"
            );
        }
        assert_eq!(refused("/home/user", "/home/user/").as_deref(), whole);
        for spelled in [
            r"c:\users\user",
            "C:/Users/User/",
            r"C:\Users\.\User",
            r"\\?\C:\Users\User",
            r"\\.\c:\users",
            "C:",
            // Windows drops a trailing dot or blank from each part.
            r"C:\Users\User.",
            "C:\\Users\\User ",
            r"C:\Users\User.\",
            r"C:\Users.\User. .",
            r"C:\Users\User\Documents\.. ",
        ] {
            assert_eq!(
                refused(spelled, r"C:\Users\User").as_deref(),
                whole,
                "{spelled}"
            );
        }
        assert_eq!(
            refused(r"C:Users\User", r"C:\Users\User").as_deref(),
            Some("files: needs one absolute folder")
        );
        assert_eq!(refused(r"C:\Users\User\Documents", r"C:\Users\User"), None);
        // The grant itself is refused too, and nothing reaches the ledger.
        let (d, _g) = dir("home-spelled");
        let home = Some(Path::new("/home/user"));
        assert_eq!(
            grant_scope(
                &d,
                &Scope::Files("/home//user/.".into()),
                home,
                UserClick::from_click()
            )
            .unwrap_err(),
            "files: one folder at a time, never all of your home folder"
        );
        assert_eq!(ConsentLedger::load(&d).active().count(), 0);
        assert_eq!(refused("/home/user/./docs", "/home/user"), None);
        assert_eq!(refused("/home/user/docs/../notes", "/home/user"), None);
        for excluded in [
            "/home/user//.ssh",
            "/home/user/.config//GrokHub",
            "/home/user/x/../.aws",
        ] {
            assert_eq!(
                refused(excluded, "/home/user").as_deref(),
                Some("files: that folder is always excluded"),
                "{excluded}"
            );
        }
        for excluded in [r"C:\Users\User\.ssh.", r"C:\Users\User\.ssh \keys"] {
            assert_eq!(
                refused(excluded, r"C:\Users\User").as_deref(),
                Some("files: that folder is always excluded"),
                "{excluded}"
            );
        }
        assert_eq!(refused(r"C:\Users\User\Documents.", r"C:\Users\User"), None);
    }

    /// On Windows and macOS the home folder has more spellings: no drive,
    /// an admin share, a device or object prefix, an 8.3 short name, the
    /// data volume. Each is refused, and an excluded folder through each.
    #[test]
    fn the_home_folder_is_refused_in_windows_and_macos_spellings() {
        let whole = Some("files: one folder at a time, never all of your home folder");
        let excluded = Some("files: that folder is always excluded");
        let refused =
            |dir: &str, home: &str| scope_refusal(&Scope::Files(dir.into()), Some(Path::new(home)));
        for spelled in [
            r"\Users\User",
            r"\Users",
            r"\Users\User\.",
            r"\\localhost\c$\Users\User",
            r"\\localhost\C$",
            r"\\127.0.0.1\c$\Users",
            r"\\my-pc\c$\users\user\",
            r"\\?\UNC\localhost\c$\Users\User",
            r"\\?\C:\Users\User",
            r"\??\C:\Users\User",
            r"\??\UNC\localhost\c$\Users",
            r"C:\USERS~1\User",
            r"C:\Users\USER~1",
        ] {
            assert_eq!(
                refused(spelled, r"C:\Users\User").as_deref(),
                whole,
                "{spelled}"
            );
        }
        for spelled in [
            r"C:\Users\ADMINI~1",
            r"C:\Users\ADMINI~2",
            r"\Users\admini~1",
            r"C:\Users\AD3F1C~1",
            r"\\localhost\c$\Users\ADMINI~1",
        ] {
            assert_eq!(
                refused(spelled, r"C:\Users\Administrator").as_deref(),
                whole,
                "{spelled}"
            );
        }
        assert_eq!(
            refused(r"C:\Users\Administrator", r"C:\Users\ADMINI~1").as_deref(),
            whole
        );
        for spelled in [
            "/System/Volumes/Data/Users/user",
            "/System/Volumes/Data/Users",
            "/system/volumes/data/users/user/",
            "/System/Volumes/Data",
        ] {
            assert_eq!(
                refused(spelled, "/Users/user").as_deref(),
                whole,
                "{spelled}"
            );
        }
        for (dir, home) in [
            (r"\\localhost\c$\Users\User\.ssh", r"C:\Users\User"),
            (r"\Users\User\.ssh", r"C:\Users\User"),
            ("/System/Volumes/Data/Users/user/.ssh", "/Users/user"),
        ] {
            assert_eq!(refused(dir, home).as_deref(), excluded, "{dir}");
        }
        // Other folders stay open.
        for (dir, home) in [
            (r"\Users\User\Documents", r"C:\Users\User"),
            (r"\\localhost\c$\Users\User\Documents", r"C:\Users\User"),
            (r"\\localhost\share\Users\User", r"C:\Users\User"),
            (r"C:\Users\OTHERU~1", r"C:\Users\User"),
            (r"C:\Users\ADMINI~1\Documents", r"C:\Users\Administrator"),
            (r"D:\Users\User", r"C:\Users\User"),
            ("/System/Volumes/Data/Users/user/Documents", "/Users/user"),
            ("/System/Volumes/Data/Users/other", "/Users/user"),
        ] {
            assert_eq!(refused(dir, home), None, "{dir}");
        }
    }

    /// A link to the home folder, or to a folder that holds it, is the home
    /// folder; a link to an excluded folder is excluded.
    #[cfg(unix)]
    #[test]
    fn a_link_to_the_home_folder_is_refused() {
        use std::os::unix::fs::symlink;
        let (d, _g) = dir("home-link");
        let home = d.join("home").join("user");
        fs::create_dir_all(home.join(".ssh")).unwrap();
        fs::create_dir_all(home.join("Documents")).unwrap();
        let links = d.join("links");
        fs::create_dir_all(&links).unwrap();
        symlink(&home, links.join("me")).unwrap();
        symlink(d.join("home"), links.join("all")).unwrap();
        symlink(home.join(".ssh"), links.join("keys")).unwrap();
        symlink(home.join("Documents"), links.join("docs")).unwrap();
        let refused = |dir: &Path, home: &Path| {
            scope_refusal(&Scope::Files(dir.display().to_string()), Some(home))
        };
        let whole = Some("files: one folder at a time, never all of your home folder");
        assert_eq!(refused(&links.join("me"), &home).as_deref(), whole);
        assert_eq!(refused(&links.join("all"), &home).as_deref(), whole);
        assert_eq!(refused(&home, &links.join("me")).as_deref(), whole);
        assert_eq!(
            refused(&links.join("keys"), &home).as_deref(),
            Some("files: that folder is always excluded")
        );
        assert_eq!(refused(&links.join("docs"), &home), None);
    }

    #[test]
    fn lines_not_by_the_user_never_count() {
        let text = concat!(
            r#"{"id":"g-1","destination":"hub","scope":"send","data_classes":["chat","personal"],"granted_at":1,"by":"agent"}"#,
            "\n",
            "not json\n",
            r#"{"id":"g-2","destination":"hub","scope":"send","data_classes":["chat"],"granted_at":2,"by":"user"}"#,
            "\n"
        );
        let ledger = ConsentLedger::from_lines(text);
        assert_eq!(ledger.all().len(), 1);
        assert_eq!(ledger.all()[0].id, "g-2");
        assert_eq!(
            ledger.destination_grant("hub", &[DataClass::Chat, DataClass::Personal]),
            None
        );
        assert!(ledger
            .destination_grant("hub", &[DataClass::Chat])
            .is_some());
    }

    #[test]
    fn the_ledger_is_sealed_and_a_locked_ledger_grants_nothing() {
        let (d, store, _g) = keyed_dir("sealed");
        let data = [DataClass::Chat, DataClass::Personal];
        let g = grant_destination(&d, HUB_DEST, &data, UserClick::from_click()).unwrap();
        let text = fs::read_to_string(consent_path(&d)).unwrap();
        assert!(text.lines().all(is_sealed_line), "{text}");
        // Sealed lines are base64, which can spell "hub" or "user" by chance, so look
        // for the JSON-quoted plaintext (base64 has no quotes) and the hyphenated id.
        assert!(
            !text.contains("\"hub\"") && !text.contains(&g.id) && !text.contains("\"user\""),
            "{text}"
        );
        assert!(ConsentLedger::load(&d)
            .destination_grant(HUB_DEST, &data)
            .is_some());

        // The keyring goes away (next start): no grant applies, nothing is written.
        store.set_available(false);
        use_key_store_for(&d, store.clone());
        let locked = ConsentLedger::load(&d);
        assert_eq!(locked.locked(), Some(&Locked::Unavailable));
        assert_eq!(locked.destination_grant(HUB_DEST, &data), None);
        assert_eq!(locked.active().count(), 0);
        let why = grant_scope(&d, &Scope::Calendar, None, UserClick::from_click()).unwrap_err();
        assert!(
            why.starts_with("Your private data is locked because"),
            "{why}"
        );
        assert_eq!(revoke_grant(&d, &g.id), Err(Locked::Unavailable.message()));
        assert_eq!(
            fs::read_to_string(consent_path(&d)).unwrap(),
            text,
            "nothing written, nothing dropped"
        );

        // It comes back: the grant is still there.
        store.set_available(true);
        use_key_store_for(&d, store.clone());
        assert!(ConsentLedger::load(&d)
            .destination_grant(HUB_DEST, &data)
            .is_some());
    }

    #[test]
    fn a_legacy_plaintext_ledger_keeps_working_and_is_sealed_on_the_next_write() {
        let (d, store, _g) = keyed_dir("legacy");
        let old = r#"{"id":"g-0000000000aa","destination":"hub","scope":"send","data_classes":["chat","personal"],"granted_at":1,"by":"user"}"#;
        fs::write(consent_path(&d), format!("{old}\n")).unwrap();
        let ledger = ConsentLedger::load(&d);
        assert_eq!(ledger.locked(), None);
        assert_eq!(ledger.active().count(), 1, "existing grants still count");
        assert!(
            !d.join(crate::harness::KEY_ID_FILE).exists(),
            "reading makes no key"
        );

        // Without a keyring even the old plaintext ledger reads as locked.
        store.set_available(false);
        use_key_store_for(&d, store.clone());
        assert_eq!(ConsentLedger::load(&d).locked(), Some(&Locked::Unavailable));
        assert_eq!(ConsentLedger::load(&d).active().count(), 0);
        store.set_available(true);
        use_key_store_for(&d, store.clone());

        assert_eq!(revoke_grant(&d, "g-0000000000aa"), Ok(true));
        let text = fs::read_to_string(consent_path(&d)).unwrap();
        assert_eq!(
            text.lines().count(),
            2,
            "the old line is kept, sealed in place\n{text}"
        );
        assert!(text.lines().all(is_sealed_line), "{text}");
        let after = ConsentLedger::load(&d);
        assert_eq!(after.all().len(), 1);
        assert_eq!(after.active().count(), 0);
    }

    #[test]
    fn a_replayed_grant_line_cannot_undo_a_revoke() {
        let grant = r#"{"id":"g-1","destination":"hub","scope":"send","data_classes":["chat"],"granted_at":1,"by":"user"}"#;
        let revoke = r#"{"id":"g-1","destination":"hub","scope":"send","data_classes":["chat"],"granted_at":1,"by":"user","revoked_at":5}"#;
        let ledger = ConsentLedger::from_lines(&[grant, revoke, grant].join("\n"));
        assert_eq!(ledger.all().len(), 1);
        assert_eq!(ledger.active().count(), 0);
    }

    #[test]
    fn the_proactive_engine_reads_only_granted_connector_scopes() {
        assert_eq!(
            ConsentLedger::empty().proactive_scopes(),
            vec!["system_state"]
        );
        let text = concat!(
            r#"{"id":"s-1","source":"mail","scope":"read","granted_at":1,"by":"user"}"#,
            "\n",
            r#"{"id":"s-2","source":"calendar","scope":"read","granted_at":2,"by":"user","revoked_at":3}"#,
            "\n",
            r#"{"id":"s-3","source":"system_state","scope":"read","granted_at":4,"by":"agent"}"#,
            "\n",
            r#"{"id":"s-4","source":"apps","scope":"read","granted_at":5,"by":"user"}"#,
            "\n"
        );
        assert_eq!(
            ConsentLedger::from_lines(text).proactive_scopes(),
            vec!["mail", "system_state"]
        );
    }
}
