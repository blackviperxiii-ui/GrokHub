//! One-click diagnostics. No secrets.
//!
//! Labs Diagnostics mode exports a chat/session debug bundle to the Desktop
//! (Downloads when the Desktop syncs to the cloud) as
//! `loadout-diagnostics-DATE-TIME.zip` (JSON + readable Markdown). Paths
//! under the user's home become `/home/user`; tokens, emails, and credential-
//! like strings are redacted before anything is written.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::redact::redact_secrets;
use crate::user_home;

/// Clipboard About → Diagnostics (unchanged path).
pub fn diagnostics_bundle(
    version: &str,
    auth: bool,
    hub_kind: &str,
    skill_count: usize,
    last_receipt: Option<bool>,
    workboard_open: usize,
    notes: &str,
) -> String {
    let receipt = match last_receipt {
        Some(true) => "ok",
        Some(false) => "failed",
        None => "none",
    };
    // The status line can echo a pasted key; it never leaves in the bundle.
    let notes = redact_secrets(&notes.chars().take(400).collect::<String>());
    format!(
        "app {}\nversion {version}\nos {} {}\nauth {}\nhub {hub_kind}\nskills {skill_count}\nlastHost {receipt}\nworkboardOpen {workboard_open}\nnotes {notes}\n",
        crate::brand::product_name(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        if auth { "present" } else { "missing" },
    )
}

/// What a Labs Diagnostics export always includes (shown before / with the
/// save). [`diagnostics_preview_lines`] adds the app logs line.
const DIAGNOSTICS_PREVIEW_LINES: &[&str] = &[
    "Per turn: user text and final reply (secrets redacted)",
    "Raw saved turn with TURN_* labels (Thought / Tool / Say)",
    "Classifier: intent, care, domain, why chat vs task",
    "Selected playbook and why, active personality + content level",
    "Brain policy row, length cap, model/provider",
    "Tool calls + results summary, approvals, errors, timings",
    "App version and OS",
    "Service status",
    "Nothing leaves this machine unless you copy or share the file",
];

/// Preview for one Save: the fixed lines plus whether recent app logs go in,
/// in step with the "Include recent app logs" box.
pub fn diagnostics_preview_lines(include_logs: bool) -> Vec<String> {
    let logs = if include_logs {
        "Recent app logs (last 4,000 characters, redacted)"
    } else {
        "No app logs (tick Include recent app logs to add them)"
    };
    let mut lines: Vec<String> = DIAGNOSTICS_PREVIEW_LINES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    lines.insert(lines.len() - 1, logs.to_string());
    lines
}

/// Classifier slice for one turn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsClassifier {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub intent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub care: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub domain: String,
    /// Why the turn was chat vs task (or another intent).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why_chat_vs_task: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
}

/// Playbook pick for one turn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsPlaybook {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
}

/// Brain policy row applied to the turn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsPolicy {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub row: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub talk: String,
}

/// One tool step summary (args already redacted at source).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsToolCall {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub decision: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub approval_class: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result_summary: String,
    #[serde(default)]
    pub hard_approved: bool,
}

/// One turn in a Labs Diagnostics export.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsTurn {
    pub turn: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub final_reply: String,
    /// Raw saved assistant turn; TURN_* labels stay visible here only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub raw_saved_turn: String,
    #[serde(default)]
    pub classifier: DiagnosticsClassifier,
    #[serde(default)]
    pub playbook: DiagnosticsPlaybook,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub personality: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_level: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brain_policy: Option<DiagnosticsPolicy>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub length_cap: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<DiagnosticsToolCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvals_asked: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvals_granted: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    #[serde(default)]
    pub wall_ms: u64,
    #[serde(default)]
    pub started_ms: u64,
    #[serde(default)]
    pub finished_ms: u64,
}

/// Full Labs Diagnostics export payload (JSON root + Markdown render).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsExport {
    pub app: String,
    pub version: String,
    pub os: String,
    pub arch: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub chat_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub chat_title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub exported_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<DiagnosticsTurn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preview: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub service_status: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub recent_logs: String,
}

impl DiagnosticsExport {
    pub fn with_defaults(version: &str, chat_id: &str, chat_title: &str) -> Self {
        Self {
            app: crate::brand::product_name().into(),
            version: version.into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            chat_id: chat_id.into(),
            chat_title: chat_title.into(),
            exported_at: export_stamp(SystemTime::now()),
            turns: Vec::new(),
            preview: diagnostics_preview_lines(false),
            service_status: Vec::new(),
            recent_logs: String::new(),
        }
    }
}

/// The user's Desktop: the platform's own location (Windows known folder,
/// which OneDrive can redirect; XDG `user-dirs.dirs` on Linux), else
/// `<home>/Desktop`. The platform lookup only counts for the real home, so a
/// `HOME`/`USERPROFILE` override (tests, portable runs) keeps its own Desktop.
pub fn desktop_dir() -> Option<PathBuf> {
    let home = user_home()?;
    let platform = dirs::desktop_dir()
        .filter(|_| dirs::home_dir().as_deref() == Some(home.as_path()))
        .filter(|d| d != &home);
    let dir = platform.unwrap_or_else(|| home.join("Desktop"));
    #[cfg(any(test, feature = "test-support"))]
    let dir = crate::test_support::files_root::refuse_real(dir);
    Some(dir)
}

/// The user's Downloads folder, found the same way as [`desktop_dir`].
pub fn downloads_dir() -> Option<PathBuf> {
    let home = user_home()?;
    let platform = dirs::download_dir()
        .filter(|_| dirs::home_dir().as_deref() == Some(home.as_path()))
        .filter(|d| d != &home);
    let dir = platform.unwrap_or_else(|| home.join("Downloads"));
    #[cfg(any(test, feature = "test-support"))]
    let dir = crate::test_support::files_root::refuse_real(dir);
    Some(dir)
}

/// The user's Documents folder, found the same way as [`desktop_dir`]
/// (OneDrive's when Windows moved it there; the translated name on Linux).
pub fn documents_dir() -> Option<PathBuf> {
    let home = user_home()?;
    let platform = dirs::document_dir()
        .filter(|_| dirs::home_dir().as_deref() == Some(home.as_path()))
        .filter(|d| d != &home);
    let dir = platform.unwrap_or_else(|| home.join("Documents"));
    #[cfg(any(test, feature = "test-support"))]
    let dir = crate::test_support::files_root::refuse_real(dir);
    Some(dir)
}

/// Folders a sync client uploads: the OneDrive roots Windows names in the
/// environment.
fn sync_roots_from_env() -> Vec<PathBuf> {
    ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"]
        .iter()
        .filter_map(std::env::var_os)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// True when `dir` sits inside a folder a sync client uploads (OneDrive,
/// Dropbox, Google Drive, iCloud Drive).
pub fn dir_is_cloud_synced(dir: &Path) -> bool {
    is_cloud_synced(dir, &sync_roots_from_env())
}

/// True when `dir` sits inside a cloud-synced folder: one of `sync_roots`,
/// or a path part named like a OneDrive, Dropbox, Google Drive or iCloud
/// Drive sync root.
fn is_cloud_synced(dir: &Path, sync_roots: &[PathBuf]) -> bool {
    if sync_roots.iter().any(|root| dir.starts_with(root)) {
        return true;
    }
    dir.components().any(|part| {
        let name = part.as_os_str().to_string_lossy().to_ascii_lowercase();
        name == "onedrive"
            || name.starts_with("onedrive - ")
            || name == "dropbox"
            || name.starts_with("dropbox (")
            || name == "google drive"
            || name == "my drive"
            || name == "icloud drive"
            || name == "mobile documents"
    })
}

/// Where a diagnostics zip goes: the Desktop, unless it syncs to the cloud,
/// then Downloads, then the home folder. `None` when all three sync, so a
/// save never uploads itself.
fn pick_diagnostics_dir(
    desktop: PathBuf,
    downloads: PathBuf,
    home: PathBuf,
    sync_roots: &[PathBuf],
) -> Option<PathBuf> {
    [desktop, downloads, home]
        .into_iter()
        .find(|d| !is_cloud_synced(d, sync_roots))
}

/// `loadout-diagnostics-YYYYMMDD-HHMMSS.zip` from a wall-clock stamp.
pub fn diagnostics_zip_name(at: SystemTime) -> String {
    format!("loadout-diagnostics-{}.zip", file_stamp(at))
}

/// Destination path for a new export: the Desktop, or a local folder when
/// the Desktop syncs to the cloud (see [`pick_diagnostics_dir`]).
pub fn diagnostics_zip_path(at: SystemTime) -> Result<PathBuf, String> {
    let missing = || "HOME is unset; cannot find Desktop".to_string();
    let home = user_home().ok_or_else(missing)?;
    let desktop = desktop_dir().ok_or_else(missing)?;
    let downloads = downloads_dir().ok_or_else(missing)?;
    let dir = pick_diagnostics_dir(desktop, downloads, home, &sync_roots_from_env()).ok_or_else(
        || "Not saved: your Desktop, Downloads and home folder all sync to the cloud".to_string(),
    )?;
    #[cfg(any(test, feature = "test-support"))]
    let dir = crate::test_support::files_root::refuse_real(dir);
    Ok(dir.join(diagnostics_zip_name(at)))
}

/// Where a diagnostics zip lands, for its status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticsPlace {
    /// The Diagnostics folder in your files (`Documents/Loadout/Diagnostics`).
    Diagnostics,
    /// The Desktop (your files sync to the cloud, the Desktop doesn't).
    Desktop,
    /// Downloads or home, because the others sync to the cloud.
    Elsewhere,
}

/// Destination for a new export: the Diagnostics folder in your files
/// (under `config`'s `folders.json`), unless that folder syncs to the cloud
/// or can't be made; then [`diagnostics_zip_path`]'s Desktop chain. A bundle
/// never uploads itself.
pub fn diagnostics_zip_path_in(config: &Path, at: SystemTime) -> Result<PathBuf, String> {
    let kind = crate::user_files::UserFolder::Diagnostics;
    let planned = crate::user_files::folder_path(config, kind);
    if !is_cloud_synced(&planned, &sync_roots_from_env()) {
        if let Ok(dir) = crate::user_files::folder(config, kind) {
            return Ok(dir.join(diagnostics_zip_name(at)));
        }
    }
    diagnostics_zip_path(at)
}

/// Which [`DiagnosticsPlace`] `path` is in.
pub fn diagnostics_place(config: &Path, path: &Path) -> DiagnosticsPlace {
    let dir = path.parent();
    let diagnostics =
        crate::user_files::folder_path(config, crate::user_files::UserFolder::Diagnostics);
    if dir == Some(diagnostics.as_path()) {
        DiagnosticsPlace::Diagnostics
    } else if dir.is_some() && dir == desktop_dir().as_deref() {
        DiagnosticsPlace::Desktop
    } else {
        DiagnosticsPlace::Elsewhere
    }
}

/// Redact secrets, bare token shapes (AWS, Slack, Stripe, Google, Notion,
/// JWTs, URL passwords, PEM private keys), emails/PII, credential
/// assignments (`DB_PASSWORD=…`, `"api_key": "…"`), and home-rooted paths
/// for a diagnostics export.
pub fn redact_for_diagnostics(input: &str, home: Option<&str>) -> String {
    let s = crate::redact::redact_token_shapes(input);
    let (s, _) = crate::pii::redact_recall(&s);
    let mut s = redact_credential_values(&s);
    if let Some(home) = home.map(str::trim).filter(|h| !h.is_empty()) {
        s = redact_home_paths(&s, home);
    }
    s
}

/// How much of a log's end is read to show its last characters. Redacting
/// takes time with every byte, and a log has no size limit.
const LOG_READ: u64 = 64 * 1024;
/// The redacted text that must stand before the tail shown when only the end
/// of a log was read. A private key block that began before the part read is
/// not redacted in it; this much text in front keeps what is left of the
/// block out of the tail. A log so full of secrets that the part read
/// redacts down to less is read whole instead.
const LOG_LEAD: usize = 16_000;

/// The last `most` bytes of a log, from the start of a line, and whether
/// that is the whole log. A cut falls inside a line, maybe inside a key or a
/// character, so what is left of that line is dropped.
fn log_end(file: &mut (impl Read + Seek), most: u64) -> std::io::Result<(String, bool)> {
    let len = file.seek(SeekFrom::End(0))?;
    let from = len.saturating_sub(most);
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.take(most).read_to_end(&mut bytes)?;
    if from > 0 {
        let line = bytes
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |at| at + 1);
        bytes.drain(..line);
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok((text, from == 0))
}

/// The last `tail` characters of the redacted log at `path`, for a
/// diagnostics export; `None` when it can't be read as text. Redacted first,
/// then cut: a key the cut lands inside is still a key.
pub fn redacted_log_tail(path: &Path, home: Option<&str>, tail: usize) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let (text, whole) = log_end(&mut file, LOG_READ).ok()?;
    let mut redacted = redact_for_diagnostics(&text, home);
    if !whole && redacted.chars().count() < tail + LOG_LEAD {
        let (text, _) = log_end(&mut file, u64::MAX).ok()?;
        redacted = redact_for_diagnostics(&text, home);
    }
    let n = redacted.chars().count();
    Some(redacted.chars().skip(n.saturating_sub(tail)).collect())
}

/// The first `max` characters of redacted `input`, the last one "…" when
/// more was cut. Redacted first, then cut, as [`redacted_log_tail`] does.
pub fn redacted_clip(input: &str, home: Option<&str>, max: usize) -> String {
    let redacted = redact_for_diagnostics(input, home);
    if redacted.chars().count() <= max {
        return redacted;
    }
    let mut out: String = redacted.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Apply [`redact_for_diagnostics`] to every string field on a turn,
/// metadata included (custom playbook names, policy reasons, tool names).
pub fn redact_turn(mut turn: DiagnosticsTurn, home: Option<&str>) -> DiagnosticsTurn {
    let r = |s: &mut String| *s = redact_for_diagnostics(s, home);
    r(&mut turn.user_text);
    r(&mut turn.final_reply);
    r(&mut turn.raw_saved_turn);
    let c = &mut turn.classifier;
    for s in [
        &mut c.intent,
        &mut c.care,
        &mut c.domain,
        &mut c.why_chat_vs_task,
        &mut c.by,
    ] {
        r(s);
    }
    let p = &mut turn.playbook;
    for s in [&mut p.name, &mut p.id, &mut p.why] {
        r(s);
    }
    if let Some(p) = &mut turn.brain_policy {
        for s in [&mut p.row, &mut p.goal, &mut p.reason, &mut p.talk] {
            r(s);
        }
    }
    for s in [
        &mut turn.personality,
        &mut turn.content_level,
        &mut turn.length_cap,
        &mut turn.model,
        &mut turn.provider,
    ] {
        r(s);
    }
    for t in &mut turn.tool_calls {
        for s in [
            &mut t.tool,
            &mut t.decision,
            &mut t.approval_class,
            &mut t.result_summary,
        ] {
            r(s);
        }
    }
    for s in turn
        .errors
        .iter_mut()
        .chain(turn.approvals_asked.iter_mut())
        .chain(turn.approvals_granted.iter_mut())
    {
        r(s);
    }
    turn
}

/// Key names whose value is a credential, matched inside the key
/// (`DATABASE_PASSWORD`, `x-api-key`, `client_secret`).
const CREDENTIAL_KEYS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "access_key",
    "accesskey",
    "accountkey",
    "account_key",
    "account-key",
    "storage_key",
    "private_key",
    "privatekey",
    "credential",
    "authorization",
];

fn is_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

pub fn is_credential_key(key: &str) -> bool {
    // `max_tokens` / `tokens_used` count tokens; they are not a token.
    let key = key.to_ascii_lowercase().replace("tokens", "");
    CREDENTIAL_KEYS.iter().any(|k| key.contains(k))
}

/// The quote a header at `at` sits inside, if its line opened one before it
/// (`curl -H 'Authorization: …'`).
fn open_quote_before(b: &[u8], at: usize) -> Option<u8> {
    let line = b[..at]
        .iter()
        .rposition(|c| *c == b'\n')
        .map_or(0, |n| n + 1);
    let mut open = None;
    for c in &b[line..at] {
        match open {
            Some(q) if *c == q => open = None,
            None if matches!(*c, b'"' | b'\'') => open = Some(*c),
            _ => {}
        }
    }
    open
}

/// How far an `Authorization` header's value runs past its scheme.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AuthReach {
    /// `Basic dXNlcjpwYXNz`: the scheme and the one word after it.
    Word,
    /// `Digest username=…, response=…`: to the end of the line.
    Line,
}

const AUTH_SCHEMES: &[(&str, AuthReach)] = &[
    ("basic", AuthReach::Word),
    ("bearer", AuthReach::Word),
    ("token", AuthReach::Word),
    ("digest", AuthReach::Line),
    ("negotiate", AuthReach::Line),
    ("ntlm", AuthReach::Line),
    ("aws4-hmac-sha256", AuthReach::Line),
];

/// A blank between a header's scheme and its credential; a shell writes it
/// `\ ` outside quotes.
fn is_header_blank(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\\')
}

/// The scheme `value` starts with, when it is an `Authorization` header's
/// value: how far the value runs, and where the credential starts. Text that
/// only has the word before a colon (`the user's authorization: it is…`)
/// starts with no scheme.
fn auth_scheme(value: &str) -> Option<(AuthReach, usize)> {
    let b = value.as_bytes();
    let lead = b.iter().take_while(|c| is_header_blank(**c)).count();
    AUTH_SCHEMES.iter().find_map(|(scheme, reach)| {
        let end = lead + scheme.len();
        let named = b.get(lead..end)?.eq_ignore_ascii_case(scheme.as_bytes());
        let gap = b[end..].iter().take_while(|c| is_header_blank(**c)).count();
        (named && gap > 0).then_some((*reach, end + gap))
    })
}

/// Mask the value in `KEY=value`, `KEY: value` and `"key": "value"` when the
/// key names a credential, numbers and escaped quotes included. An
/// `Authorization` header's value is a scheme and then the credential
/// (`Basic dXNlcjpwYXNz`), so the scheme does not stand in for the value:
/// both are masked ([`AuthReach`]).
pub(crate) fn redact_credential_values(input: &str) -> String {
    let b = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < b.len() {
        if !is_key_byte(b[i]) {
            let ch = input[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let start = i;
        while i < b.len() && is_key_byte(b[i]) {
            i += 1;
        }
        out.push_str(&input[start..i]);
        if !is_credential_key(&input[start..i]) {
            continue;
        }
        let mut j = i;
        if j + 1 < b.len() && b[j] == b'\\' && matches!(b[j + 1], b'"' | b'\'') {
            j += 2;
        } else if j < b.len() && matches!(b[j], b'"' | b'\'') {
            j += 1;
        }
        while j < b.len() && matches!(b[j], b' ' | b'\t') {
            j += 1;
        }
        if j >= b.len() || !matches!(b[j], b'=' | b':') {
            continue;
        }
        j += 1;
        while j < b.len() && matches!(b[j], b' ' | b'\t') {
            j += 1;
        }
        let (quote, escaped_quote) =
            if j + 1 < b.len() && b[j] == b'\\' && matches!(b[j + 1], b'"' | b'\'') {
                let q = b[j + 1];
                j += 2;
                (Some(q), true)
            } else if j < b.len() && matches!(b[j], b'"' | b'\'') {
                let q = b[j];
                j += 1;
                (Some(q), false)
            } else {
                (None, false)
            };
        let vstart = j;
        let header = quote.is_none()
            && input[start..i]
                .to_ascii_lowercase()
                .contains("authorization");
        let scheme = if header {
            auth_scheme(&input[vstart..])
        } else {
            None
        };
        let closing = scheme.and_then(|_| open_quote_before(b, start));
        if let Some((_, credential)) = scheme {
            j = vstart + credential;
        }
        while j < b.len()
            && match (quote, escaped_quote, scheme) {
                (Some(q), true, _) => {
                    !(b[j] == b'\\' && j + 1 < b.len() && b[j + 1] == q) && b[j] != b'\n'
                }
                (Some(q), false, _) => b[j] != q && b[j] != b'\n',
                (None, _, Some((AuthReach::Line, _))) => {
                    !matches!(b[j], b'\n' | b'\r') && Some(b[j]) != closing
                }
                (None, _, Some((AuthReach::Word, _))) => {
                    !b[j].is_ascii_whitespace() && Some(b[j]) != closing
                }
                (None, _, None) => {
                    !b[j].is_ascii_whitespace() && !matches!(b[j], b',' | b';' | b'}')
                }
            }
        {
            // Inside a quoted value, skip escaped characters (e.g. `\\`, `\"`).
            if quote.is_some() && b[j] == b'\\' && j + 1 < b.len() && b[j + 1] != b'\n' {
                j += 1;
            }
            j += 1;
        }
        let value = &input[vstart..j];
        if value.is_empty() || value == "[redacted]" {
            continue;
        }
        out.push_str(&input[i..vstart]);
        out.push_str("[redacted]");
        i = j;
    }
    out
}

/// True when `input` holds a credential assignment the bundle would mask:
/// `API_KEY=…`, `--password=…`, `"token": "…"` or an `Authorization`
/// header. For a caller that must not keep such a line.
pub fn has_credential_value(input: &str) -> bool {
    redact_credential_values(input) != input
}

/// Short reason line for intent (chat vs task and friends).
pub fn why_chat_vs_task(intent: &str, by: &str) -> String {
    let intent = intent.trim().to_ascii_lowercase();
    let by = by.trim();
    let base = match intent.as_str() {
        "chat" => "chat: short greeting or casual talk, not an action ask",
        "task" => "task: action verb, files, or tools — not casual chat",
        "question" => "question: asking for an answer, not a change",
        "repair" => "repair: something broken or failing",
        "research" => "research: look up / summarize sources",
        "creative" => "creative: draft or write",
        "background" => "background: scheduled or headless job",
        other if !other.is_empty() => return format!("{other}: classified as {other}"),
        _ => "unclassified",
    };
    if by.is_empty() {
        base.into()
    } else {
        format!("{base} (by {by})")
    }
}

/// Content level label for the active personality gate.
pub fn content_level_label(explicit_personalities: bool, personality_explicit: bool) -> String {
    if explicit_personalities && personality_explicit {
        "adults-only".into()
    } else if explicit_personalities {
        "adults-only allowed (standard voice)".into()
    } else {
        "standard".into()
    }
}

/// Readable Markdown for a diagnostics export.
pub fn diagnostics_markdown(export: &DiagnosticsExport) -> String {
    let mut out = String::new();
    out.push_str(crate::brand::filled("# {product} diagnostics\n\n"));
    out.push_str(&format!(
        "- App: {} {}\n- OS: {} {}\n- Chat: {} ({})\n- Exported: {}\n\n",
        export.app,
        export.version,
        export.os,
        export.arch,
        if export.chat_title.is_empty() {
            "(untitled)"
        } else {
            &export.chat_title
        },
        export.chat_id,
        export.exported_at
    ));
    if !export.preview.is_empty() {
        out.push_str("## What's included\n\n");
        for line in &export.preview {
            out.push_str(&format!("- {line}\n"));
        }
        out.push('\n');
    }
    if !export.service_status.is_empty() {
        out.push_str("## Service status\n\n");
        for line in &export.service_status {
            out.push_str(&format!("- {line}\n"));
        }
        out.push('\n');
    }
    for turn in &export.turns {
        out.push_str(&format!("## Turn {}\n\n", turn.turn));
        out.push_str("### User\n\n");
        out.push_str(&fence(&turn.user_text));
        out.push_str("\n### Final reply\n\n");
        out.push_str(&fence(&turn.final_reply));
        if !turn.raw_saved_turn.is_empty() {
            out.push_str("\n### Raw saved turn (TURN_* labels)\n\n");
            out.push_str(&fence(&turn.raw_saved_turn));
        }
        out.push_str("\n### Classifier\n\n");
        out.push_str(&format!(
            "- Intent: {}\n- Care: {}\n- Domain: {}\n- Why chat vs task: {}\n- By: {}\n",
            empty_dash(&turn.classifier.intent),
            empty_dash(&turn.classifier.care),
            empty_dash(&turn.classifier.domain),
            empty_dash(&turn.classifier.why_chat_vs_task),
            empty_dash(&turn.classifier.by)
        ));
        out.push_str("\n### Playbook\n\n");
        out.push_str(&format!(
            "- Name: {}\n- Id: {}\n- Why: {}\n",
            empty_dash(&turn.playbook.name),
            empty_dash(&turn.playbook.id),
            empty_dash(&turn.playbook.why)
        ));
        out.push_str(&format!(
            "\n### Personality / content\n\n- Personality: {}\n- Content level: {}\n",
            empty_dash(&turn.personality),
            empty_dash(&turn.content_level)
        ));
        if let Some(p) = &turn.brain_policy {
            out.push_str(&format!(
                "\n### Brain policy\n\n- Row: {}\n- Goal: {}\n- Reason: {}\n- Talk: {}\n",
                empty_dash(&p.row),
                empty_dash(&p.goal),
                empty_dash(&p.reason),
                empty_dash(&p.talk)
            ));
        }
        out.push_str(&format!(
            "\n### Length cap / model\n\n- Length cap: {}\n- Model: {}\n- Provider: {}\n",
            empty_dash(&turn.length_cap),
            empty_dash(&turn.model),
            empty_dash(&turn.provider)
        ));
        if !turn.tool_calls.is_empty() {
            out.push_str("\n### Tool calls\n\n");
            for t in &turn.tool_calls {
                out.push_str(&format!(
                    "- {} — decision {}, class {}, hard_approved={}, result: {}\n",
                    empty_dash(&t.tool),
                    empty_dash(&t.decision),
                    empty_dash(&t.approval_class),
                    t.hard_approved,
                    empty_dash(&t.result_summary)
                ));
            }
        }
        if !turn.approvals_asked.is_empty() || !turn.approvals_granted.is_empty() {
            out.push_str("\n### Approvals\n\n");
            for a in &turn.approvals_asked {
                out.push_str(&format!("- Asked: {a}\n"));
            }
            for a in &turn.approvals_granted {
                out.push_str(&format!("- Granted: {a}\n"));
            }
        }
        if !turn.errors.is_empty() {
            out.push_str("\n### Errors\n\n");
            for e in &turn.errors {
                out.push_str(&format!("- {e}\n"));
            }
        }
        out.push_str(&format!(
            "\n### Timings\n\n- Wall ms: {}\n- Started ms: {}\n- Finished ms: {}\n\n",
            turn.wall_ms, turn.started_ms, turn.finished_ms
        ));
    }
    if !export.recent_logs.is_empty() {
        out.push_str("## Recent app logs\n\n");
        out.push_str(&fence(&export.recent_logs));
        out.push('\n');
    }
    out.push_str(
        "\n---\nLocal only. Secrets, tokens, emails, and home paths were redacted before write.\n",
    );
    out
}

/// Write `diagnostics.json` + `diagnostics.md` into a new zip at `path`, or
/// at `name-2.zip`, `name-3.zip`… when that file exists. Never overwrites an
/// earlier bundle. Returns the path written.
pub fn write_diagnostics_zip(path: &Path, export: &DiagnosticsExport) -> Result<PathBuf, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Desktop folder: {e}"))?;
    }
    let json =
        serde_json::to_string_pretty(export).map_err(|e| format!("diagnostics json: {e}"))?;
    let md = diagnostics_markdown(export);
    let (file, path) = create_new_numbered(path)?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("diagnostics.json", opts)
        .map_err(|e| format!("zip json: {e}"))?;
    zip.write_all(json.as_bytes())
        .map_err(|e| format!("zip json write: {e}"))?;
    zip.start_file("diagnostics.md", opts)
        .map_err(|e| format!("zip md: {e}"))?;
    zip.write_all(md.as_bytes())
        .map_err(|e| format!("zip md write: {e}"))?;
    zip.finish().map_err(|e| format!("zip finish: {e}"))?;
    Ok(path)
}

/// Where another export named `<app>-<kind>-<stamp>.<ext>` goes: the same
/// folder as a diagnostics bundle.
pub fn export_path_in(
    config: &Path,
    at: SystemTime,
    kind: &str,
    ext: &str,
) -> Result<PathBuf, String> {
    let name = diagnostics_zip_name(at).replacen("-diagnostics-", &format!("-{kind}-"), 1);
    Ok(diagnostics_zip_path_in(config, at)?
        .with_file_name(name)
        .with_extension(ext))
}

fn export_file(path: &Path) -> Result<(std::fs::File, PathBuf), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("export folder: {e}"))?;
    }
    create_new_numbered(path)
}

/// Write `files` into a new zip at `path`, numbering the name if it's taken.
pub fn write_export_zip(path: &Path, files: &[(&str, String)]) -> Result<PathBuf, String> {
    let (file, path) = export_file(path)?;
    let written = (|| {
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, body) in files {
            zip.start_file(*name, opts).map_err(|e| e.to_string())?;
            zip.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
        }
        zip.finish().map(drop).map_err(|e| e.to_string())
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&path);
        return Err(format!("export zip: {e}"));
    }
    Ok(path)
}

/// Write `body` to a new file at `path`, numbering the name if it's taken.
pub fn write_export_file(path: &Path, body: &str) -> Result<PathBuf, String> {
    let (mut file, path) = export_file(path)?;
    if let Err(e) = file.write_all(body.as_bytes()) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(format!("export file: {e}"));
    }
    Ok(path)
}

/// Create `path` only if it doesn't exist, else the first free `stem-N.ext`.
fn create_new_numbered(path: &Path) -> Result<(std::fs::File, PathBuf), String> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("diagnostics")
        .to_string();
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("zip");
    for n in 1u32.. {
        let candidate = if n == 1 {
            path.to_path_buf()
        } else {
            path.with_file_name(format!("{stem}-{n}.{ext}"))
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => return Ok((f, candidate)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("create zip: {e}")),
        }
    }
    unreachable!("an unbounded name search returns or errors")
}

/// One line for the top of the preview: what the redaction hid, counted
/// from the placeholders in the rendered bundle.
pub fn diagnostics_redaction_summary(markdown: &str) -> String {
    let keys =
        markdown.matches("[redacted]").count() + markdown.matches("[redacted private key]").count();
    let emails = markdown.matches("[email]").count();
    let phones = markdown.matches("[phone]").count();
    let paths = markdown.matches("/home/user").count();
    let other = ["[card]", "[ssn]", "[address]"]
        .iter()
        .map(|t| markdown.matches(t).count())
        .sum::<usize>();
    let n = |count: usize, one: &str, many: &str| {
        format!("{count} {}", if count == 1 { one } else { many })
    };
    let mut line = format!(
        "Redacted: {}, {}, {}, {}",
        n(keys, "key", "keys"),
        n(emails, "email", "emails"),
        n(phones, "phone", "phones"),
        n(paths, "home path", "home paths"),
    );
    if other > 0 {
        line.push_str(&format!(", {}", n(other, "other detail", "other details")));
    }
    line
}

/// Status line after a successful write, naming the folder when it is not
/// the Desktop (`on_desktop` false) (triggers a Saved toast; the chat's notice carries the Open
/// folder action).
pub fn diagnostics_saved_status(path: &Path, place: DiagnosticsPlace) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("diagnostics.zip");
    match (place, path.parent()) {
        (DiagnosticsPlace::Diagnostics, _) => format!("Saved {name} to Diagnostics"),
        (DiagnosticsPlace::Elsewhere, Some(dir)) => format!(
            "Saved {name} to {} (your Documents and Desktop sync to the cloud, so it stays on this PC)",
            dir.display()
        ),
        _ => format!("Saved {name} to your Desktop"),
    }
}

fn empty_dash(s: &str) -> &str {
    if s.trim().is_empty() {
        "—"
    } else {
        s
    }
}

fn fence(body: &str) -> String {
    if body.trim().is_empty() {
        "_(empty)_\n".into()
    } else {
        format!("```\n{body}\n```\n")
    }
}

fn file_stamp(at: SystemTime) -> String {
    let secs = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    // UTC YYYYMMDD-HHMMSS without chrono.
    let days = secs / 86_400;
    let day_secs = secs % 86_400;
    let (y, m, d) = civil_from_days(days as i64);
    let hh = day_secs / 3600;
    let mm = (day_secs % 3600) / 60;
    let ss = day_secs % 60;
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}")
}

fn export_stamp(at: SystemTime) -> String {
    let stamp = file_stamp(at);
    // 20261028-041530 → 2026-10-28T04:15:30Z
    format!(
        "{}-{}-{}T{}:{}:{}Z",
        &stamp[0..4],
        &stamp[4..6],
        &stamp[6..8],
        &stamp[9..11],
        &stamp[11..13],
        &stamp[13..15]
    )
}

/// Days since Unix epoch → (year, month, day). Proleptic Gregorian.
fn civil_from_days(days: i64) -> (i32, u32, u32) {
    // Howard Hinnant civil_from_days.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

fn replace_ignore_ascii_case(input: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || needle.len() > input.len() {
        return input.to_string();
    }
    let needle_lower = needle.to_ascii_lowercase();
    let nb = needle_lower.as_bytes();
    let ib = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if i + nb.len() <= ib.len()
            && input.is_char_boundary(i)
            && input.is_char_boundary(i + nb.len())
            && ib[i..i + nb.len()]
                .iter()
                .zip(nb)
                .all(|(a, b)| a.to_ascii_lowercase() == *b)
        {
            out.push_str(replacement);
            i += nb.len();
        } else {
            let ch = input[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn redact_home_paths(input: &str, home: &str) -> String {
    let home = home.trim_end_matches(['/', '\\']);
    if home.is_empty() {
        return input.to_string();
    }
    let home_slash = home.replace('\\', "/");
    let home_backslash = home.replace('/', "\\");
    let home_double_backslash = home_backslash.replace('\\', "\\\\");
    let mut s = input.to_string();
    if home_double_backslash != home_backslash {
        s = replace_ignore_ascii_case(&s, &home_double_backslash, "/home/user");
    }
    if home_backslash != home {
        s = replace_ignore_ascii_case(&s, &home_backslash, "/home/user");
    }
    s = replace_ignore_ascii_case(&s, home, "/home/user");
    if home_slash != home {
        s = replace_ignore_ascii_case(&s, &home_slash, "/home/user");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file that counts the bytes read from it.
    struct Counted<R> {
        inner: R,
        read: usize,
    }

    impl<R: Read> Read for Counted<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read += n;
            Ok(n)
        }
    }

    impl<R: Seek> Seek for Counted<R> {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(to)
        }
    }

    #[test]
    fn only_the_end_of_a_long_log_is_read_from_the_start_of_a_line() {
        // 304,000 bytes of 19-byte lines. The last 65,536 bytes start 14
        // bytes into a line; the 5 bytes left of it are dropped, and 3,449
        // whole lines stay.
        let line = "2026-01-01 step ok\n";
        let log = line.repeat(16_000);
        let mut file = Counted {
            inner: std::io::Cursor::new(log.as_bytes()),
            read: 0,
        };
        let (text, whole) = log_end(&mut file, LOG_READ).expect("read");
        assert_eq!(
            file.read, 65_536,
            "a long log is not read whole to show its last characters"
        );
        assert!(!whole);
        assert_eq!(text.len(), 65_531);
        assert_eq!(text, line.repeat(3_449));

        // A log shorter than that is read whole, from its first byte.
        let mut short = Counted {
            inner: std::io::Cursor::new("started\nready\n".as_bytes()),
            read: 0,
        };
        assert_eq!(
            log_end(&mut short, LOG_READ).expect("read"),
            ("started\nready\n".to_string(), true)
        );
    }

    #[test]
    fn a_clip_redacts_before_it_cuts() {
        // Cut first, the 160 characters would end nine characters into the
        // key, and what is left of it is no longer a key to the redactor.
        let lead = "x".repeat(150);
        let text = format!("{lead}sk-abcdefghijklmnopqrstuv");
        assert_eq!(redacted_clip(&text, None, 160), format!("{lead}[redacted]"));
        assert_eq!(redacted_clip("short", None, 160), "short");
        assert_eq!(redacted_clip("abcdef", None, 4), "abc…");
    }

    #[test]
    fn no_secret_leak() {
        let t = diagnostics_bundle(
            "2.0.0",
            true,
            "grokhub-hub-v1",
            2,
            Some(true),
            1,
            "token sk-nope",
        );
        assert!(t.contains("version 2.0.0"));
        assert!(t.contains("skills 2"));
        assert!(!t.contains("sk-nope") || t.contains("notes"));
    }

    #[test]
    fn bundle_names_the_os_and_redacts_a_key_in_the_notes() {
        let t = diagnostics_bundle(
            "2.10.92-beta (beta @ abc1234)",
            false,
            "grokhub-hub-v1",
            0,
            None,
            0,
            "Saved key sk-abcdefghijklmnopqrstuv",
        );
        assert!(t.contains("version 2.10.92-beta (beta @ abc1234)\n"), "{t}");
        assert!(
            t.contains(&format!(
                "\nos {} {}\n",
                std::env::consts::OS,
                std::env::consts::ARCH
            )),
            "{t}"
        );
        assert!(t.contains("notes Saved key [redacted]\n"), "{t}");
        assert!(!t.contains("sk-abcdefghijklmnopqrstuv"), "{t}");
        assert!(
            t.contains("auth missing\nhub grokhub-hub-v1\nskills 0\nlastHost none\n"),
            "{t}"
        );
    }

    #[test]
    fn redact_for_diagnostics_strips_secret_email_and_home() {
        let home = "/home/alice";
        let raw = format!(
            "key sk-abcdefghijklmnopqrstuv mail user@example.com path {home}/secret/token.env"
        );
        let out = redact_for_diagnostics(&raw, Some(home));
        assert!(!out.contains("sk-abcdefghijklmnopqrstuv"), "{out}");
        assert!(!out.contains("user@example.com"), "{out}");
        assert!(
            out.contains("[email]") || out.contains("[redacted]"),
            "{out}"
        );
        assert!(!out.contains("/home/alice"), "{out}");
        assert!(out.contains("/home/user/secret/token.env"), "{out}");
    }

    #[test]
    fn why_chat_vs_task_names_chat_and_task() {
        assert!(why_chat_vs_task("chat", "rules").contains("chat:"));
        assert!(why_chat_vs_task("task", "rules").contains("task:"));
        assert!(why_chat_vs_task("task", "rules").contains("by rules"));
    }

    #[test]
    fn zip_name_and_write_round_trip() {
        let at = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let name = diagnostics_zip_name(at);
        assert_eq!(name, "loadout-diagnostics-20231114-221320.zip");

        let dir = std::env::temp_dir().join(format!("gh-diag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(&name);
        let mut export = DiagnosticsExport::with_defaults("9.9.9-test", "thr-1", "Hangout");
        export.turns.push(redact_turn(
            DiagnosticsTurn {
                turn: 1,
                user_text: "hi sk-abcdefghijklmnopqrstuv".into(),
                final_reply: "hey".into(),
                raw_saved_turn: "TURN_SAY:\nhey\n".into(),
                classifier: DiagnosticsClassifier {
                    intent: "chat".into(),
                    care: "casual".into(),
                    domain: "general".into(),
                    why_chat_vs_task: why_chat_vs_task("chat", "rules"),
                    by: "rules".into(),
                },
                playbook: DiagnosticsPlaybook {
                    name: "hangout".into(),
                    id: "hangout".into(),
                    why: "matched chat × casual".into(),
                },
                personality: "nyx".into(),
                content_level: "standard".into(),
                brain_policy: Some(DiagnosticsPolicy {
                    row: "chat × casual".into(),
                    goal: "rapport".into(),
                    reason: "casual talk".into(),
                    talk: "short".into(),
                }),
                length_cap: "short, under 60 words".into(),
                model: "grok-4".into(),
                provider: "xai".into(),
                tool_calls: vec![],
                approvals_asked: vec![],
                approvals_granted: vec![],
                errors: vec![],
                wall_ms: 120,
                started_ms: 1,
                finished_ms: 121,
            },
            Some("/home/alice"),
        ));
        assert_eq!(write_diagnostics_zip(&path, &export).unwrap(), path);
        assert!(path.is_file());
        let meta = std::fs::metadata(&path).unwrap();
        assert!(meta.len() > 40, "zip should be non-empty");

        let file = std::fs::File::open(&path).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        let mut json = String::new();
        zip.by_name("diagnostics.json")
            .unwrap()
            .read_to_string(&mut json)
            .unwrap();
        let mut md = String::new();
        zip.by_name("diagnostics.md")
            .unwrap()
            .read_to_string(&mut md)
            .unwrap();
        assert!(json.contains("\"intent\": \"chat\""), "{json}");
        assert!(!json.contains("sk-abcdefghijklmnopqrstuv"), "{json}");
        assert!(md.contains("TURN_SAY:"), "{md}");
        assert!(md.contains("Length cap:"), "{md}");
        assert!(md.contains("Why chat vs task:"), "{md}");
        assert_eq!(
            diagnostics_saved_status(&path, DiagnosticsPlace::Desktop),
            "Saved loadout-diagnostics-20231114-221320.zip to your Desktop"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn credential_assignments_are_redacted_in_env_json_and_yaml_forms() {
        let raw = "DATABASE_PASSWORD=not-a-real-password\n\
                   {\"api_key\": \"abc123xyz\", \"name\": \"harbor\"}\n\
                   client_secret: hunter2\n\
                   PIN_TOKEN=12345\n\
                   api_key: \"abc\\\"tail-secret\" next\n\
                   max_tokens: 4000\n\
                   author: Pat";
        assert_eq!(
            redact_for_diagnostics(raw, None),
            "DATABASE_PASSWORD=[redacted]\n\
             {\"api_key\": \"[redacted]\", \"name\": \"harbor\"}\n\
             client_secret: [redacted]\n\
             PIN_TOKEN=[redacted]\n\
             api_key: \"[redacted]\" next\n\
             max_tokens: 4000\n\
             author: Pat"
        );
    }

    #[test]
    fn an_authorization_header_is_redacted_to_the_end_of_its_value() {
        // The value is base64 of a made-up name and password.
        let raw = concat!(
            "Authorization: Basic ",
            "YWRtaW46aHVudGVyMmZha2U=\n",
            "Proxy-Authorization: Basic ",
            "abc=\n",
            "curl -H 'Authorization: Basic ",
            "YWRtaW46aHVudGVyMmZha2U=' https://example.com\n",
            "curl -H \"authorization: Digest username=user, response=",
            "0a1b2c3d\" -v\n",
            "{\"Authorization\": \"Basic ",
            "YWRtaW46aHVudGVyMmZha2U=\", \"name\": \"harbor\"}\n",
            "the line after stays"
        );
        assert_eq!(
            redact_for_diagnostics(raw, None),
            "Authorization: [redacted]\n\
             Proxy-Authorization: [redacted]\n\
             curl -H 'Authorization: [redacted]' https://example.com\n\
             curl -H \"authorization: [redacted]\" -v\n\
             {\"Authorization\": \"[redacted]\", \"name\": \"harbor\"}\n\
             the line after stays"
        );
    }

    #[test]
    fn only_a_real_authorization_header_loses_the_rest_of_its_value() {
        // Ordinary text with the word before a colon keeps its line: one
        // word goes, as for any other credential key.
        assert_eq!(
            redact_for_diagnostics(
                "We need the user's authorization: it is required before the deploy step runs, see notes.",
                None
            ),
            "We need the user's authorization: [redacted] is required before the deploy step runs, see notes."
        );
        assert_eq!(
            redact_for_diagnostics(
                "authorization_endpoint: https://example.com/oauth/authorize and then other words here",
                None
            ),
            "authorization_endpoint: [redacted] and then other words here"
        );
        assert_eq!(
            redact_for_diagnostics(
                "{\"authorization\": null, \"name\": \"harbor\", \"note\": \"kept?\"}",
                None
            ),
            "{\"authorization\": [redacted], \"name\": \"harbor\", \"note\": \"kept?\"}"
        );
        // Basic, Bearer and Token: the scheme and the one word after it.
        let raw = concat!(
            "it's fine. Authorization: Basic ",
            "YWRtaW46aHVudGVyMmZha2U= and it's done\n",
            "AUTHORIZATION: BEARER ",
            "abcdefghijklmnopqrstuvwxyz then the next step ran\n",
            "Authorization: Token ",
            "0a1b2c3d4e5f retry in 5 s\n",
            "curl -H Authorization:\\ Basic\\ ",
            "YWRtaW46aHVudGVyMmZha2U= https://example.com\n",
            // Any other scheme this knows: to the end of the line.
            "Authorization: Negotiate ",
            "YIIFaAYGKwYBBQUCoIIFXDCC and more\n",
            "Authorization: AWS4-HMAC-SHA256 Credential=FAKE/20260101/region/s3/aws4_request, Signature=",
            "0a1b2c3d\n",
            "the line after stays"
        );
        assert_eq!(
            redact_for_diagnostics(raw, None),
            "it's fine. Authorization: [redacted] and it's done\n\
             AUTHORIZATION: [redacted] then the next step ran\n\
             Authorization: [redacted] retry in 5 s\n\
             curl -H Authorization:[redacted] https://example.com\n\
             Authorization: [redacted]\n\
             Authorization: [redacted]\n\
             the line after stays"
        );
    }

    #[test]
    fn a_line_with_a_credential_assignment_is_told_from_one_without() {
        for line in [
            "export API_KEY=plainvalue123",
            "mysql -u root --password=hunter2fake",
            concat!(
                "curl -H \"Authorization: Basic ",
                "YWRtaW46aHVudGVyMmZha2U=\" https://example.com"
            ),
        ] {
            assert!(has_credential_value(line), "{line}");
        }
        for line in [
            "git status",
            "cat docs/secret-santa.md",
            "cargo run -- --max_tokens=4000",
            "docker login --password-stdin",
        ] {
            assert!(!has_credential_value(line), "{line}");
        }
    }

    #[test]
    fn storage_connection_string_keys_are_redacted() {
        assert_eq!(
            redact_for_diagnostics(
                "AccountName=harbor;AccountKey=FAKEfakeFAKEfake+FAKE/fake==;EndpointSuffix=example.com \
                 SharedAccessKey=FAKEfakeFAKEfake+FAKE/fake= accountkeeper: Pat",
                None
            ),
            "AccountName=harbor;AccountKey=[redacted];EndpointSuffix=example.com \
             SharedAccessKey=[redacted] accountkeeper: Pat"
        );
        // The same key as an environment variable, a config line and JSON.
        assert_eq!(
            redact_for_diagnostics(
                "AZURE_STORAGE_ACCOUNT_KEY=FAKEfakeFAKEfake+FAKE/fake== \
                 account_key: FAKEfakeFAKEfake+FAKE/fake== \
                 \"account-key\": \"FAKEfakeFAKEfake+FAKE/fake==\" \
                 AZURE_STORAGE_KEY=FAKEfakeFAKEfake+FAKE/fake== storage_class: hot",
                None
            ),
            "AZURE_STORAGE_ACCOUNT_KEY=[redacted] account_key: [redacted] \
             \"account-key\": \"[redacted]\" AZURE_STORAGE_KEY=[redacted] storage_class: hot"
        );
    }

    #[test]
    fn redact_turn_covers_playbook_policy_and_tool_metadata() {
        let turn = redact_turn(
            DiagnosticsTurn {
                turn: 1,
                playbook: DiagnosticsPlaybook {
                    name: "mail pat@example.com".into(),
                    id: "custom".into(),
                    why: String::new(),
                },
                brain_policy: Some(DiagnosticsPolicy {
                    row: "task × careful".into(),
                    goal: "deploy".into(),
                    reason: "token=abc123xyz".into(),
                    talk: "short".into(),
                }),
                tool_calls: vec![DiagnosticsToolCall {
                    tool: "bash /home/alice/bin/run".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            Some("/home/alice"),
        );
        assert_eq!(turn.playbook.name, "mail [email]");
        assert_eq!(turn.brain_policy.unwrap().reason, "token=[redacted]");
        assert_eq!(turn.tool_calls[0].tool, "bash /home/user/bin/run");
    }

    #[test]
    fn a_second_save_with_the_same_name_gets_a_new_file() {
        let dir = std::env::temp_dir().join(format!("gh-diag-clobber-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("loadout-diagnostics-20231114-221320.zip");
        let first = DiagnosticsExport::with_defaults("1.0.0", "thr-1", "First");
        let second = DiagnosticsExport::with_defaults("1.0.0", "thr-2", "Second");
        assert_eq!(write_diagnostics_zip(&path, &first).unwrap(), path);
        let next = write_diagnostics_zip(&path, &second).unwrap();
        assert_eq!(next, dir.join("loadout-diagnostics-20231114-221320-2.zip"));
        let read_title = |p: &Path| {
            let mut zip = zip::ZipArchive::new(std::fs::File::open(p).unwrap()).unwrap();
            let mut json = String::new();
            zip.by_name("diagnostics.json")
                .unwrap()
                .read_to_string(&mut json)
                .unwrap();
            serde_json::from_str::<DiagnosticsExport>(&json)
                .unwrap()
                .chat_title
        };
        assert_eq!(read_title(&path), "First");
        assert_eq!(read_title(&next), "Second");
        // No cap on the suffix.
        for n in 3..=100 {
            std::fs::write(
                dir.join(format!("loadout-diagnostics-20231114-221320-{n}.zip")),
                b"",
            )
            .unwrap();
        }
        assert_eq!(
            write_diagnostics_zip(&path, &first).unwrap(),
            dir.join("loadout-diagnostics-20231114-221320-101.zip")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A localized or moved Desktop from `user-dirs.dirs` wins over
    /// `~/Desktop`; without one the bundle goes to `~/Desktop`.
    #[test]
    fn a_cloud_synced_desktop_falls_back_to_a_local_folder() {
        let home = PathBuf::from("/home/user");
        let downloads = home.join("Downloads");
        assert_eq!(
            pick_diagnostics_dir(home.join("Desktop"), downloads.clone(), home.clone(), &[]),
            Some(home.join("Desktop")),
            "a plain local Desktop keeps the zip"
        );
        assert_eq!(
            pick_diagnostics_dir(
                home.join("OneDrive").join("Desktop"),
                downloads.clone(),
                home.clone(),
                &[]
            ),
            Some(downloads),
            "a OneDrive-style Desktop sends it to Downloads"
        );
        let corp = PathBuf::from("/home/user/Work Sync");
        assert_eq!(
            pick_diagnostics_dir(
                corp.join("Desktop"),
                corp.join("Downloads"),
                home.clone(),
                std::slice::from_ref(&corp)
            ),
            Some(home.clone()),
            "a sync root named in the environment counts, and home is the last resort"
        );
        let synced_home = PathBuf::from("/home/user/OneDrive");
        assert_eq!(
            pick_diagnostics_dir(
                synced_home.join("Desktop"),
                synced_home.join("Downloads"),
                synced_home.clone(),
                &[]
            ),
            None,
            "when every folder syncs, nothing is written"
        );
        for synced in [
            "/home/user/OneDrive - Contoso/Desktop",
            "/home/user/Dropbox/Desktop",
            "/home/user/Dropbox (Personal)/Desktop",
            "/home/user/Google Drive/My Drive/Desktop",
            "/home/user/Library/Mobile Documents/com~apple~CloudDocs/Desktop",
        ] {
            assert!(is_cloud_synced(Path::new(synced), &[]), "{synced}");
        }
        for local in [
            "/home/user/Desktop",
            "/home/user/Schreibtisch",
            "/home/user/onedrive-notes/Desktop",
        ] {
            assert!(!is_cloud_synced(Path::new(local), &[]), "{local}");
        }
    }

    #[test]
    fn a_bundle_goes_to_diagnostics_unless_that_folder_syncs() {
        let root = std::env::temp_dir().join(format!("gh-diag-in-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let config = root.join("cfg");
        std::fs::create_dir_all(&config).unwrap();
        let files = root.join("files");
        crate::user_files::set_files_root(&config, &files).unwrap();
        let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let path = diagnostics_zip_path_in(&config, at).unwrap();
        assert_eq!(path.parent(), Some(files.join("Diagnostics").as_path()));
        assert_eq!(
            diagnostics_place(&config, &path),
            DiagnosticsPlace::Diagnostics
        );
        // A files folder inside OneDrive is skipped for the old chain, here in
        // a home of this test's own.
        let home = root.join("home");
        let _home = crate::test_support::files_root::pin_home(&home);
        let synced = root.join("OneDrive").join("Nyx Agent");
        crate::user_files::set_files_root(&config, &synced).unwrap();
        let other = diagnostics_zip_path_in(&config, at).unwrap();
        assert_eq!(other.parent(), Some(home.join("Desktop").as_path()));
        assert_eq!(
            diagnostics_place(&config, &other),
            DiagnosticsPlace::Desktop
        );
        assert!(!synced.join("Diagnostics").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn saved_status_names_the_folder_when_it_is_not_the_desktop() {
        let zip = Path::new("/home/user/Downloads/a.zip");
        assert_eq!(
            diagnostics_saved_status(
                Path::new("/home/user/Documents/Loadout/Diagnostics/a.zip"),
                DiagnosticsPlace::Diagnostics
            ),
            "Saved a.zip to Diagnostics"
        );
        assert_eq!(
            diagnostics_saved_status(
                Path::new("/home/user/Desktop/a.zip"),
                DiagnosticsPlace::Desktop
            ),
            "Saved a.zip to your Desktop"
        );
        assert_eq!(
            diagnostics_saved_status(zip, DiagnosticsPlace::Elsewhere),
            format!(
                "Saved a.zip to {} (your Documents and Desktop sync to the cloud, so it stays on this PC)",
                Path::new("/home/user/Downloads").display()
            )
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn desktop_follows_xdg_user_dirs() {
        let home = std::env::temp_dir().join(format!("gh-diag-xdg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".config")).unwrap();
        let old_home = std::env::var_os("HOME");
        let old_xdg = std::env::var_os("XDG_CONFIG_HOME");
        unsafe { std::env::set_var("HOME", &home) };
        unsafe { std::env::remove_var("XDG_CONFIG_HOME") };
        assert_eq!(desktop_dir(), Some(home.join("Desktop")));
        std::fs::write(
            home.join(".config/user-dirs.dirs"),
            "XDG_DESKTOP_DIR=\"$HOME/Schreibtisch\"\n",
        )
        .unwrap();
        assert_eq!(desktop_dir(), Some(home.join("Schreibtisch")));
        match old_home {
            Some(v) => unsafe { std::env::set_var("HOME", v) },
            None => unsafe { std::env::remove_var("HOME") },
        }
        if let Some(v) = old_xdg {
            unsafe { std::env::set_var("XDG_CONFIG_HOME", v) };
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn content_level_labels() {
        assert_eq!(content_level_label(false, false), "standard");
        assert_eq!(content_level_label(false, true), "standard");
        assert_eq!(
            content_level_label(true, false),
            "adults-only allowed (standard voice)"
        );
        assert_eq!(content_level_label(true, true), "adults-only");
    }

    #[test]
    fn bare_keys_of_every_shape_are_redacted_in_json_and_markdown() {
        let samples = [
            "AKIAFAKEFAKEFAKE0000",
            "ASIAFAKEFAKEFAKE0000",
            "xoxb-0000-FAKE-fake-token",
            "xoxp-0000-FAKE-fake-token",
            "xapp-0-FAKE-0000-faketoken",
            "sk_live_FAKEFAKE0000",
            "rk_live_FAKEFAKE0000",
            "sk_test_FAKEFAKE0000",
            "rk_test_FAKEFAKE0000",
            "AIzaFAKEFAKEFAKEFAKEFAKEFAKEFAKEFA",
            "eyJhbGciOiJub25lIn0.eyJzdWIiOiJ0ZXN0In0.ZmFrZXNpZw",
            "ntn_FAKEFAKEFAKEFAKEFAKE",
            "secret_FAKEFAKEFAKEFAKEFAKE",
            "hunter2fake",
            "not-a-real-key-body",
        ];
        let raw = "aws AKIAFAKEFAKEFAKE0000 ASIAFAKEFAKEFAKE0000\n\
                   slack xoxb-0000-FAKE-fake-token xoxp-0000-FAKE-fake-token xapp-0-FAKE-0000-faketoken\n\
                   stripe sk_live_FAKEFAKE0000 rk_live_FAKEFAKE0000 sk_test_FAKEFAKE0000 rk_test_FAKEFAKE0000\n\
                   google AIzaFAKEFAKEFAKEFAKEFAKEFAKEFAKEFA\n\
                   jwt eyJhbGciOiJub25lIn0.eyJzdWIiOiJ0ZXN0In0.ZmFrZXNpZw\n\
                   notion ntn_FAKEFAKEFAKEFAKEFAKE secret_FAKEFAKEFAKEFAKEFAKE\n\
                   db postgres://app:hunter2fake@db.local:5432/app\n\
                   -----BEGIN OPENSSH PRIVATE KEY-----\n\
                   not-a-real-key-body\n\
                   -----END OPENSSH PRIVATE KEY-----\n\
                   done";
        let mut export = DiagnosticsExport::with_defaults("9.9.9-test", "thr-1", "Keys");
        export.recent_logs = redact_for_diagnostics(raw, None);
        let json = serde_json::to_string(&export).unwrap();
        let md = diagnostics_markdown(&export);
        for sample in samples {
            assert!(!json.contains(sample), "{sample} in JSON: {json}");
            assert!(!md.contains(sample), "{sample} in Markdown: {md}");
        }
        assert!(
            md.contains("db postgres://app:[redacted]@db.local:5432/app"),
            "{md}"
        );
        assert!(md.contains("[redacted private key]\ndone"), "{md}");
    }

    #[test]
    fn the_preview_counts_what_redaction_hid() {
        assert_eq!(
            diagnostics_redaction_summary("no secrets here"),
            "Redacted: 0 keys, 0 emails, 0 phones, 0 home paths"
        );
        assert_eq!(
            diagnostics_redaction_summary(
                "key [redacted] and [redacted]\n[redacted private key]\n\
                 mail [email] at /home/user/a and /home/user/b, call [phone], card [card]"
            ),
            "Redacted: 3 keys, 1 email, 1 phone, 2 home paths, 1 other detail"
        );
    }

    #[test]
    fn redact_masks_json_escaped_credentials_case_insensitive_windows_home_and_non_utf8_logs() {
        let raw_cred = r#"body="{\"api_key\":\"my_super_secret_token_999\"}""#;
        let out_cred = redact_for_diagnostics(raw_cred, None);
        assert!(
            !out_cred.contains("my_super_secret_token_999"),
            "{out_cred}"
        );
        assert!(out_cred.contains("[redacted]"), "{out_cred}");

        let home = r"C:\Users\jerem";
        let lower = redact_for_diagnostics(r"opened c:\users\jerem\AppData\secret.txt", Some(home));
        assert!(!lower.to_ascii_lowercase().contains("jerem"), "{lower}");
        let escaped = redact_for_diagnostics(
            r#"{"path":"C:\\Users\\jerem\\AppData\\secret.txt"}"#,
            Some(home),
        );
        assert!(!escaped.to_ascii_lowercase().contains("jerem"), "{escaped}");

        let dir = std::env::temp_dir().join(format!("gh-diag-utf8-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("bad.log");
        let mut bytes = b"line one ok\n".to_vec();
        bytes.push(0xFF);
        bytes.extend_from_slice(b"\nline two sk-abcdefghijklmnopqrstuv\n");
        std::fs::write(&log_path, &bytes).unwrap();
        let tail = redacted_log_tail(&log_path, None, 200).expect("lossy tail");
        assert!(tail.contains("line two [redacted]"), "{tail}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
