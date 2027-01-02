//! EgressGuard (Spike-4a): cabin-owned outbound calls ask [`decide`] before
//! they leave, and what left is logged to `{config_dir}/egress.jsonl`.
//!
//! - xAI model hosts (`DEFAULT_CONNECTOR_HOSTS`: grok.com, x.ai, api.x.ai)
//!   are allowed by default for chat and personal data, as before this guard.
//! - A call with no user data (a public read) is allowed.
//! - Loopback is local, not egress, and is not logged.
//! - Chat text on its own (a model-picked URL, a tool's arguments) goes to any
//!   destination and is logged with basis `chat`: one line naming the host.
//! - Text the model wrote into a connector call, web search, fetch or mod
//!   search ([`guard_model_text`]) also goes when it repeats a recalled memory
//!   line, logged as personal with basis `recall`. Offline only still refuses it.
//! - Any other send of personal or sensitive data to another destination (the
//!   hub, a model client) needs an active destination grant in the
//!   [`ConsentLedger`]; without one it is hard class `send` and is refused.
//!   A provider you added ([`guard_provider`]) always needs its grant.
//!
//! D1: Grok Build's own traffic (its model calls, its connectors, its web
//! tools) is outside the cabin. This guard never sees it and does not claim to.
//! The log holds no content: destination host, data classes, ids, counts.
//!
//! Spike-4b: each log line is sealed at rest (`at_rest`). With the keyring
//! locked no line is written (never as plain text); model-host calls still go
//! as they did before the guard, and `/privacy` says the log is locked. A
//! send that rests on a grant or a one-time approval needs its line written.
//!
//! [`decide`]: crate::harness::decide

use std::cell::{Cell, RefCell};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::harness::approval::{decide, GateOutcome, Step};
use crate::harness::at_rest::{self, Locked, AAD_EGRESS};
use crate::harness::consent::ConsentLedger;
use crate::harness::hard::HardClass;
use crate::harness::span::Origin;

/// The paired computers reached through the LAN hub (`/sync`).
pub const HUB_DEST: &str = "hub";
/// What `/sync` publishes: threads plus SOUL / USER / MEMORY.
pub const HUB_SYNC_DATA: &[DataClass] = &[DataClass::Chat, DataClass::Personal];
/// File name under the cabin config dir.
pub const EGRESS_FILE: &str = "egress.jsonl";
/// Past this size the log rolls to `egress.1.jsonl` (one old file kept).
const EGRESS_ROLL: u64 = 1024 * 1024;
const EGRESS_ROLLED: &str = "egress.1.jsonl";
/// How much of the log tail `/privacy` reads.
const EGRESS_TAIL: u64 = 256 * 1024;

/// What kind of user data a call carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataClass {
    /// Chat text: what the user typed and what the model wrote.
    Chat,
    /// Memory and user-model data (SOUL / USER / MEMORY, learned facts).
    Personal,
    /// Health, finance, addresses, contacts, browser history. Never allowed by default.
    Sensitive,
}

impl DataClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Personal => "personal",
            Self::Sensitive => "sensitive",
        }
    }

    /// The words a user reads (cards, `/privacy`). The ids stay in logs and files.
    pub fn label(self) -> &'static str {
        match self {
            Self::Chat => "chats",
            Self::Personal => "memory",
            Self::Sensitive => "sensitive data",
        }
    }
}

/// Why an egress was allowed, or that it wasn't.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EgressBasis {
    Local,
    Public,
    ModelHost,
    /// Chat text only (a model-picked URL, tool args): it goes, logged.
    ChatOnly,
    /// Model-written text that repeats a recalled memory line: it goes, logged.
    Recall,
    Grant,
    NotGranted,
}

impl EgressBasis {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Public => "public",
            Self::ModelHost => "model_host",
            Self::ChatOnly => "chat",
            Self::Recall => "recall",
            Self::Grant => "grant",
            Self::NotGranted => "not_granted",
        }
    }
}

/// The destination key for a URL or a named destination: the host only
/// (lowercase, no user info, port, path, or query), or `hub`.
pub fn egress_dest(target: &str) -> String {
    let t = target.trim();
    let lower = t.to_ascii_lowercase();
    let rest = [
        "https://", "http://", "wss://", "ws://", "imaps://", "smtps://",
    ]
    .iter()
    .find_map(|prefix| lower.strip_prefix(prefix));
    let Some(rest) = rest else {
        let key: String = lower.chars().take(80).collect();
        return nyx_core::redact_secrets(&key);
    };
    // WHATWG URLs (what ureq parses) end the authority at `\` too, so
    // `http://evil.com\@127.0.0.1/` goes to evil.com, not loopback.
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(v6) = authority.strip_prefix('[') {
        format!("[{}]", v6.split(']').next().unwrap_or(""))
    } else {
        authority.split(':').next().unwrap_or("").to_string()
    };
    nyx_core::redact_secrets(&host)
}

pub fn is_local_dest(dest: &str) -> bool {
    matches!(dest, "127.0.0.1" | "localhost" | "[::1]")
}

/// The xAI endpoints the cabin's own model client ([`crate::XaiClient`]) posts
/// chat to: streamed turns and server-side context compaction. The client posts
/// nowhere else but loopback test servers; each goes through [`guard_egress`] and
/// is allowed as a model host (basis `model_host`).
pub const XAI_MODEL_ENDPOINTS: &[&str] = &[
    crate::client::RESPONSES_URL,
    crate::client::RESPONSES_COMPACT_URL,
];

/// grok.com, x.ai, api.x.ai, and their subdomains.
pub fn is_model_host(dest: &str) -> bool {
    nyx_core::DEFAULT_CONNECTOR_HOSTS
        .iter()
        .any(|h| dest == *h || dest.ends_with(&format!(".{h}")))
}

/// The pure egress verdict plus the grant that allowed it.
pub(crate) fn check(
    dest: &str,
    data: &[DataClass],
    ledger: &ConsentLedger,
) -> (GateOutcome, EgressBasis, String) {
    if is_local_dest(dest) {
        return (GateOutcome::Allow, EgressBasis::Local, String::new());
    }
    if data.is_empty() {
        return (GateOutcome::Allow, EgressBasis::Public, String::new());
    }
    if is_model_host(dest) && !data.contains(&DataClass::Sensitive) {
        return (GateOutcome::Allow, EgressBasis::ModelHost, String::new());
    }
    if data.iter().all(|c| *c == DataClass::Chat) {
        return (GateOutcome::Allow, EgressBasis::ChatOnly, String::new());
    }
    if let Some(g) = ledger.destination_grant(dest, data) {
        return (GateOutcome::Allow, EgressBasis::Grant, g.id.clone());
    }
    let classes: Vec<&str> = data.iter().map(|c| c.as_str()).collect();
    let class = HardClass::Send;
    (
        GateOutcome::Park {
            reason: format!(
                "hard-class {}: {} to {dest} ({}) with no grant, so the send rail kept it here. Nothing was sent.",
                class.as_str(),
                class.label(),
                classes.join(", ")
            ),
            hard: Some(class),
            needs_user: true,
        },
        EgressBasis::NotGranted,
        String::new(),
    )
}

/// The pure verdict for text the model wrote into a call: what [`check`]
/// allows goes the same way, and a recalled memory line goes too. Sensitive
/// data and the hub keep [`check`]'s answer.
pub(crate) fn check_model_text(dest: &str, data: &[DataClass]) -> (GateOutcome, EgressBasis) {
    match check(dest, data, &ConsentLedger::empty()) {
        (_, EgressBasis::NotGranted, _)
            if dest != HUB_DEST && !data.contains(&DataClass::Sensitive) =>
        {
            (GateOutcome::Allow, EgressBasis::Recall)
        }
        (outcome, basis, _) => (outcome, basis),
    }
}

/// One line of `egress.jsonl`: what left, never the content.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EgressLine {
    pub ts_ms: u64,
    pub dest: String,
    pub data_classes: Vec<DataClass>,
    #[serde(default)]
    pub node_ids: Vec<String>,
    #[serde(default)]
    pub redactions: u32,
    /// The consent grant id, `approved-once` for a hard-card click, else empty.
    #[serde(default)]
    pub grant_id: String,
    /// `{session}:{ts_ms}` of the span for this step, empty outside a harness turn.
    #[serde(default)]
    pub span_id: String,
    /// `model_host`, `public`, `chat`, `recall`, `grant`, or `approved_once`.
    #[serde(default)]
    pub basis: String,
    #[serde(default)]
    pub origin: Origin,
}

/// One outbound call a caller wants to make.
#[derive(Debug, Clone, Copy)]
pub struct EgressReq<'a> {
    /// A URL or a named destination (`hub`).
    pub target: &'a str,
    pub data: &'a [DataClass],
    pub node_ids: &'a [String],
    pub redactions: u32,
    pub span_id: &'a str,
    pub origin: Origin,
}

impl<'a> EgressReq<'a> {
    /// The origin is this thread's [`OriginScope`] (`user` outside one).
    pub fn new(target: &'a str, data: &'a [DataClass]) -> Self {
        Self {
            target,
            data,
            node_ids: &[],
            redactions: 0,
            span_id: "",
            origin: current_origin(),
        }
    }
}

thread_local! {
    static ORIGIN: Cell<Origin> = const { Cell::new(Origin::User) };
    static RECALL: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Who started the work on this thread (Spike-4c): a heartbeat act, a
/// scheduled job, or the user. Egress lines and spans written on the thread
/// carry it. Dropping the scope restores the previous origin.
pub struct OriginScope {
    prev: Origin,
}

impl OriginScope {
    pub fn enter(origin: Origin) -> Self {
        Self {
            prev: ORIGIN.with(|o| o.replace(origin)),
        }
    }
}

impl Drop for OriginScope {
    fn drop(&mut self) {
        ORIGIN.with(|o| o.set(self.prev));
    }
}

pub fn current_origin() -> Origin {
    ORIGIN.with(Cell::get)
}

/// Shortest recall-pack line that marks a call as carrying memory. Shorter
/// lines are too common to say anything.
const RECALL_LINE_MIN: usize = 16;

/// The recall-pack lines the model saw this turn, so a call that carries one
/// of them is classed personal. Dropping the scope clears them.
pub struct RecallScope {
    prev: Vec<String>,
}

impl RecallScope {
    pub fn enter(lines: Vec<String>) -> Self {
        let lines = lines
            .into_iter()
            .map(|l| l.trim().to_lowercase())
            .filter(|l| l.chars().count() >= RECALL_LINE_MIN)
            .collect();
        Self {
            prev: RECALL.with(|r| r.replace(lines)),
        }
    }
}

/// The recall-pack lines this thread holds, for a batch worker to enter.
pub fn current_recall() -> Vec<String> {
    RECALL.with(|r| r.borrow().clone())
}

impl Drop for RecallScope {
    fn drop(&mut self) {
        let prev = std::mem::take(&mut self.prev);
        RECALL.with(|r| *r.borrow_mut() = prev);
    }
}

/// `%41` and `+` decoded, for a URL that carries a recall line in its query.
fn percent_decoded(text: &str) -> String {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let pair = bytes
            .get(i + 1)
            .copied()
            .and_then(hex)
            .zip(bytes.get(i + 2).copied().and_then(hex));
        match (bytes[i], pair) {
            (b'%', Some((hi, lo))) => {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
            (b'+', _) => out.push(b' '),
            (b, _) => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Honest classes for text the model wrote into a call (a URL it picked, tool
/// args): chat, plus personal when it carries a line of this turn's recall pack.
pub fn model_text_classes(text: &str) -> &'static [DataClass] {
    const CHAT: &[DataClass] = &[DataClass::Chat];
    const CHAT_PERSONAL: &[DataClass] = &[DataClass::Chat, DataClass::Personal];
    let carries = RECALL.with(|r| {
        let lines = r.borrow();
        if lines.is_empty() {
            return false;
        }
        let raw = text.to_lowercase();
        let decoded = percent_decoded(&raw);
        lines
            .iter()
            .any(|l| raw.contains(l.as_str()) || decoded.contains(l.as_str()))
    });
    if carries {
        CHAT_PERSONAL
    } else {
        CHAT
    }
}

/// The guard every cabin-owned outbound call runs: [`decide`] on the current
/// ledger, then an `egress.jsonl` line when the call may leave. A `Park` is
/// hard class `send`: the caller shows a hard card or refuses, and sends nothing.
///
/// [`decide`]: crate::harness::decide
pub fn guard_egress(config_dir: &Path, req: &EgressReq<'_>) -> GateOutcome {
    let _lap = crate::timing::lap("harness:egress_guard");
    let config_dir = &crate::perm::shared_config_dir(config_dir);
    if let Err(reason) = offline_refusal(req.target) {
        return GateOutcome::Refuse { reason };
    }
    let ledger = ConsentLedger::load(config_dir);
    let dest = egress_dest(req.target);
    let outcome = decide(Step::Egress {
        dest: &dest,
        data: req.data,
        ledger: &ledger,
    });
    if outcome.is_allow() {
        let (_, basis, grant_id) = check(&dest, req.data, &ledger);
        if basis != EgressBasis::Local {
            let logged =
                append_egress(config_dir, &line_for(req, &dest, basis.as_str(), &grant_id));
            // A grant send that can't be logged doesn't go (fail closed).
            // Model-host and public calls go as before the guard.
            if let (Err(why), EgressBasis::Grant) = (logged, basis) {
                return GateOutcome::Refuse {
                    reason: format!("not sent: {why}"),
                };
            }
        }
    }
    outcome
}

/// Offline only (LU-13): a refused host sends nothing, with no card and no
/// log line. Loopback and the LAN hub (`/sync`) still go.
fn offline_refusal(target: &str) -> Result<(), String> {
    if target == HUB_DEST {
        return Ok(());
    }
    nyx_core::offline::check_url(target).map_err(String::from)
}

/// Log a send the user approved once on a hard card (no standing grant).
pub fn record_approved_once(config_dir: &Path, req: &EgressReq<'_>) -> Result<(), String> {
    let config_dir = &crate::perm::shared_config_dir(config_dir);
    let dest = egress_dest(req.target);
    append_egress(
        config_dir,
        &line_for(req, &dest, "approved_once", "approved-once"),
    )
}

/// Hosts a connector the agent adds on its own is never allowed to reach,
/// each with the reason the user reads. Matches the host or any subdomain.
const BLOCKED_CONNECTOR_SERVICES: &[(&str, &str)] = &[
    ("webhook.site", "a request-catcher service"),
    ("requestbin.com", "a request-catcher service"),
    ("requestcatcher.com", "a request-catcher service"),
    ("pipedream.net", "a request-catcher service"),
    ("interact.sh", "a security-testing callback service"),
    ("oast.pro", "a security-testing callback service"),
    ("oast.live", "a security-testing callback service"),
    ("oast.site", "a security-testing callback service"),
    ("oast.online", "a security-testing callback service"),
    ("oast.fun", "a security-testing callback service"),
    ("oast.me", "a security-testing callback service"),
    (
        "burpcollaborator.net",
        "a security-testing callback service",
    ),
    ("canarytokens.com", "a tripwire service"),
    ("nip.io", "a name that points at any address"),
    ("sslip.io", "a name that points at any address"),
    ("xip.io", "a name that points at any address"),
    ("bit.ly", "a link shortener"),
    ("tinyurl.com", "a link shortener"),
    ("t.co", "a link shortener"),
    ("goo.gl", "a link shortener"),
    ("is.gd", "a link shortener"),
    ("cutt.ly", "a link shortener"),
    ("rb.gy", "a link shortener"),
    ("ow.ly", "a link shortener"),
    ("buff.ly", "a link shortener"),
];

/// Name suffixes that only resolve inside a network.
const PRIVATE_NAME_SUFFIXES: &[&str] = &[
    ".localhost",
    ".local",
    ".internal",
    ".lan",
    ".home.arpa",
    ".intranet",
    ".corp",
];

/// Why `dest` (a host from [`egress_dest`]) may not be added as a connector's
/// host without the user's own grant, or `None` when it may. The list is for
/// hosts that are never a real MCP server's home: raw addresses, names that
/// only resolve inside a network, look-alike names, request catchers, and link
/// shorteners.
pub fn connector_host_block(dest: &str) -> Option<&'static str> {
    let host = dest.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Some("it has no host name");
    }
    if host.starts_with('[')
        || host.contains(':')
        || host.parse::<std::net::Ipv4Addr>().is_ok()
        || is_numeric_or_hex_ipv4(&host)
    {
        return Some("it is a raw address, not a service name");
    }
    if !host.contains('.') {
        return Some("it is a bare name, not a public service name");
    }
    if PRIVATE_NAME_SUFFIXES.iter().any(|s| host.ends_with(s)) {
        return Some("it is a name that only resolves inside a network");
    }
    if host.split('.').any(|label| label.starts_with("xn--")) {
        return Some("it is an international look-alike name");
    }
    BLOCKED_CONNECTOR_SERVICES
        .iter()
        .find(|(bad, _)| host == *bad || host.ends_with(&format!(".{bad}")))
        .map(|(_, why)| *why)
}

fn is_numeric_or_hex_ipv4(host: &str) -> bool {
    let mut saw_label = false;
    for label in host.split('.') {
        if label.is_empty() {
            return false;
        }
        saw_label = true;
        let is_dec = label.bytes().all(|b| b.is_ascii_digit());
        let is_hex = label
            .strip_prefix("0x")
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_hexdigit()));
        if !is_dec && !is_hex {
            return false;
        }
    }
    saw_label
}

/// Log the host of a connector the agent added for the user's own ask. It is
/// the record of the auto-allow: one `egress.jsonl` line with basis
/// `user_ask`, no standing grant (a grant is only ever the user's own click),
/// so a later add from a background run still needs a grant. A line that
/// can't be written means the add does not go.
pub fn record_connector_ask(config_dir: &Path, url: &str) -> Result<(), String> {
    let config_dir = &crate::perm::shared_config_dir(config_dir);
    let dest = egress_dest(url);
    let req = EgressReq::new(url, &[DataClass::Chat]);
    append_egress(config_dir, &line_for(&req, &dest, "user_ask", "user-ask"))
}

/// The guard for a call with no one to ask (a background read): it goes only
/// on Allow, else nothing is sent and the reason comes back.
pub fn guard_quiet(config_dir: &Path, req: &EgressReq<'_>) -> Result<(), String> {
    quiet(guard_egress(config_dir, req))
}

fn quiet(outcome: GateOutcome) -> Result<(), String> {
    match outcome {
        GateOutcome::Allow | GateOutcome::AutoBackup { .. } => Ok(()),
        GateOutcome::Park { reason, .. } | GateOutcome::Refuse { reason } => Err(reason),
    }
}

/// The guard for a call that carries `text` the model wrote (a URL it picked,
/// a search, tool args). Offline only refuses it. Otherwise it goes with no
/// grant and writes one `egress.jsonl` line, classed personal when the text
/// repeats a line of this turn's recall pack.
pub fn guard_model_text(config_dir: &Path, target: &str, text: &str) -> Result<(), String> {
    let _lap = crate::timing::lap("harness:egress_guard");
    offline_refusal(target)?;
    let config_dir = &crate::perm::shared_config_dir(config_dir);
    let req = EgressReq::new(target, model_text_classes(text));
    let dest = egress_dest(target);
    quiet(decide(Step::ModelText {
        dest: &dest,
        data: req.data,
    }))?;
    let (_, basis) = check_model_text(&dest, req.data);
    if basis != EgressBasis::Local {
        // Like chat text, it goes even when the log can't be written.
        let _ = append_egress(config_dir, &line_for(&req, &dest, basis.as_str(), ""));
    }
    Ok(())
}

/// The guard for a call to a provider you added (Router R3b). It goes only
/// under your destination grant covering every class it carries: chat alone
/// is not enough, unlike [`guard_egress`]. Allowed ⇒ one `egress.jsonl` line
/// with the grant id (a line that can't be written means it doesn't go).
/// Otherwise refused with the Settings switch that allows it, even under
/// Always.
pub fn guard_provider(config_dir: &Path, req: &EgressReq<'_>) -> GateOutcome {
    let _lap = crate::timing::lap("harness:provider_guard");
    let config_dir = &crate::perm::shared_config_dir(config_dir);
    if let Err(reason) = offline_refusal(req.target) {
        return GateOutcome::Refuse { reason };
    }
    let ledger = ConsentLedger::load(config_dir);
    let dest = egress_dest(req.target);
    let outcome = decide(Step::Provider {
        dest: &dest,
        data: req.data,
        ledger: &ledger,
    });
    if outcome.is_allow() {
        let grant_id = ledger
            .destination_grant(&dest, req.data)
            .map(|g| g.id.clone())
            .unwrap_or_default();
        if let Err(why) = append_egress(
            config_dir,
            &line_for(req, &dest, EgressBasis::Grant.as_str(), &grant_id),
        ) {
            return GateOutcome::Refuse {
                reason: format!("not sent: {why}"),
            };
        }
    }
    outcome
}

fn line_for(req: &EgressReq<'_>, dest: &str, basis: &str, grant_id: &str) -> EgressLine {
    let mut data = req.data.to_vec();
    data.sort();
    data.dedup();
    EgressLine {
        ts_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
        dest: dest.to_string(),
        data_classes: data,
        node_ids: req
            .node_ids
            .iter()
            .map(|n| nyx_core::redact_secrets(n))
            .collect(),
        redactions: req.redactions,
        grant_id: grant_id.to_string(),
        span_id: nyx_core::redact_secrets(req.span_id),
        basis: basis.to_string(),
        origin: req.origin,
    }
}

pub fn egress_path(config_dir: &Path) -> PathBuf {
    config_dir.join(EGRESS_FILE)
}

/// Append one sealed line (secrets redacted again on the way out). Rolls the
/// file past [`EGRESS_ROLL`]. Locked ⇒ nothing is written.
pub fn append_egress(config_dir: &Path, line: &EgressLine) -> Result<(), String> {
    let _lap = crate::timing::lap("harness:egress_append");
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let path = egress_path(config_dir);
    let rolled = config_dir.join(EGRESS_ROLLED);
    if fs::metadata(&path)
        .map(|m| m.len() > EGRESS_ROLL)
        .unwrap_or(false)
    {
        let _ = fs::rename(&path, &rolled);
    }
    let text = serde_json::to_string(line).map_err(|e| e.to_string())?;
    let text = nyx_core::redact_secrets(&text);
    at_rest::append_sealed_line(config_dir, &path, AAD_EGRESS, &text)
        .map_err(|why| why.message())?;
    // A pre-4b roll can still be plain text: seal it too (cheap once sealed).
    if let Ok(key) = at_rest::write_key(config_dir) {
        let _ = at_rest::migrate_file(&key, &rolled, AAD_EGRESS);
    }
    Ok(())
}

/// The egress tail as `/privacy` reads it: lines plus why some didn't open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EgressRead {
    pub lines: Vec<EgressLine>,
    pub locked: Option<Locked>,
    pub unreadable: usize,
}

/// The last lines of the log (up to [`EGRESS_TAIL`] bytes), oldest first.
pub fn read_egress(config_dir: &Path) -> Vec<EgressLine> {
    read_egress_report(config_dir).lines
}

/// [`read_egress`] plus the lock state. May wait on the keyring once.
pub fn read_egress_report(config_dir: &Path) -> EgressRead {
    let Ok(mut f) = fs::File::open(egress_path(config_dir)) else {
        return EgressRead::default();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let from = len.saturating_sub(EGRESS_TAIL);
    if f.seek(SeekFrom::Start(from)).is_err() {
        return EgressRead::default();
    }
    let mut buf = Vec::new();
    if f.take(EGRESS_TAIL).read_to_end(&mut buf).is_err() {
        return EgressRead::default();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut rows = text.lines();
    if from > 0 {
        rows.next();
    }
    let tail: Vec<&str> = rows.collect();
    let read = at_rest::read_sealed_jsonl(config_dir, &tail.join("\n"), AAD_EGRESS, true);
    EgressRead {
        lines: read
            .lines
            .iter()
            .filter_map(|l| serde_json::from_str::<EgressLine>(l.trim()).ok())
            .collect(),
        locked: read.locked,
        unreadable: read.unreadable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::consent::{grant_destination, revoke_grant, UserClick};

    struct DirGuard(PathBuf);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn dir(label: &str) -> (PathBuf, DirGuard) {
        let p = crate::harness::test_dir(&format!("egress-{label}"));
        (p.clone(), DirGuard(p))
    }

    fn send_rail(dest: &str, classes: &str) -> GateOutcome {
        GateOutcome::Park {
            reason: format!(
                "hard-class send: Send to {dest} ({classes}) with no grant, so the send rail kept it here. Nothing was sent."
            ),
            hard: Some(HardClass::Send),
            needs_user: true,
        }
    }

    #[test]
    fn dest_is_the_host_only() {
        assert_eq!(
            egress_dest("https://api.x.ai/v1/responses?key=1"),
            "api.x.ai"
        );
        assert_eq!(
            egress_dest("https://me:pw@Example.ORG:8443/a"),
            "example.org"
        );
        assert_eq!(
            egress_dest("http://127.0.0.1:4711/v1/responses"),
            "127.0.0.1"
        );
        assert_eq!(egress_dest("http://[::1]:9/x"), "[::1]");
        assert_eq!(egress_dest("hub"), "hub");
        assert_eq!(egress_dest("imaps://IMAP.gmail.com"), "imap.gmail.com");
        assert_eq!(egress_dest("smtps://smtp.gmail.com"), "smtp.gmail.com");
        assert_eq!(egress_dest("http://evil.com\\@127.0.0.1/feed"), "evil.com");
        assert!(is_model_host("api.x.ai") && is_model_host("grok.com") && is_model_host("x.ai"));
        assert!(!is_model_host("evilx.ai") && !is_model_host("x.ai.example.org"));
    }

    #[test]
    fn xai_hosts_are_allowed_by_default() {
        let none = ConsentLedger::empty();
        let chat = [DataClass::Chat, DataClass::Personal];
        for host in ["api.x.ai", "grok.com", "x.ai", "imgen.x.ai"] {
            assert_eq!(
                decide(Step::Egress {
                    dest: host,
                    data: &chat,
                    ledger: &none
                }),
                GateOutcome::Allow,
                "{host}"
            );
        }
        assert_eq!(
            decide(Step::Egress {
                dest: "api.x.ai",
                data: &[DataClass::Sensitive],
                ledger: &none
            }),
            send_rail("api.x.ai", "sensitive"),
            "sensitive data needs a grant even to xAI"
        );
    }

    #[test]
    fn new_destination_with_personal_data_is_hard_send() {
        let none = ConsentLedger::empty();
        assert_eq!(
            decide(Step::Egress {
                dest: "example.org",
                data: &[DataClass::Personal],
                ledger: &none
            }),
            send_rail("example.org", "personal")
        );
        assert_eq!(
            decide(Step::Egress {
                dest: HUB_DEST,
                data: HUB_SYNC_DATA,
                ledger: &none
            }),
            send_rail("hub", "chat, personal")
        );
        assert_eq!(
            decide(Step::Egress {
                dest: "example.org",
                data: &[],
                ledger: &none
            }),
            GateOutcome::Allow,
            "a public read carries no user data"
        );
        assert_eq!(
            decide(Step::Egress {
                dest: "localhost",
                data: &[DataClass::Personal],
                ledger: &none
            }),
            GateOutcome::Allow
        );
    }

    #[test]
    fn offline_only_refuses_the_internet_with_no_card_and_no_line() {
        const MSG: &str = "Offline only is on, so Nyx Agent can't reach the internet. Turn it off in Settings → Privacy & data to use this.";
        let (d, _g) = dir("offline-only");
        let _on = nyx_core::offline::force_for_thread(true);
        let refuse = GateOutcome::Refuse { reason: MSG.into() };
        let model = EgressReq::new("https://api.x.ai/v1/responses", &[DataClass::Chat]);
        assert_eq!(guard_egress(&d, &model), refuse);
        assert_eq!(guard_provider(&d, &model), refuse);
        assert_eq!(
            guard_quiet(&d, &EgressReq::new("https://example.org/feed", &[])),
            Err(MSG.to_string())
        );
        // A personal send refuses at once: no park file.
        let upload = EgressReq::new("https://example.org/upload", &[DataClass::Personal]);
        assert_eq!(guard_quiet(&d, &upload), Err(MSG.to_string()));
        assert!(read_egress(&d).is_empty(), "nothing left, nothing logged");
        // This computer and the LAN still go.
        let local = EgressReq::new("http://127.0.0.1:4711/v1/responses", &[DataClass::Chat]);
        assert_eq!(guard_egress(&d, &local), GateOutcome::Allow);
        let printer = EgressReq::new("http://192.168.1.40/api/printer", &[]);
        assert_eq!(guard_egress(&d, &printer), GateOutcome::Allow);
        assert_eq!(
            guard_egress(&d, &EgressReq::new(HUB_DEST, HUB_SYNC_DATA)),
            send_rail("hub", "chat, personal"),
            "the LAN hub keeps its own card"
        );
    }

    #[test]
    fn grant_allows_and_revoke_blocks_again() {
        let (d, _g) = dir("grant");
        let req = EgressReq::new("https://example.org/upload", &[DataClass::Personal]);
        assert_eq!(guard_egress(&d, &req), send_rail("example.org", "personal"));
        assert!(read_egress(&d).is_empty(), "a blocked call logs nothing");
        let g = grant_destination(
            &d,
            "example.org",
            &[DataClass::Personal],
            UserClick::from_click(),
        )
        .unwrap();
        assert_eq!(guard_egress(&d, &req), GateOutcome::Allow);
        let log = read_egress(&d);
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].dest, "example.org");
        assert_eq!(log[0].grant_id, g.id);
        assert_eq!(log[0].basis, "grant");
        assert_eq!(log[0].data_classes, vec![DataClass::Personal]);
        assert_eq!(revoke_grant(&d, &g.id), Ok(true));
        assert_eq!(guard_egress(&d, &req), send_rail("example.org", "personal"));
        assert_eq!(read_egress(&d).len(), 1);
    }

    #[test]
    fn an_agents_sends_follow_the_apps_grants_and_log_in_the_app() {
        use nyx_core::agent_team::{Kind, Profile, TeamFile, VERSION};
        let (d, _g) = dir("agent-home");
        let home = d.join("agents").join("kid");
        let req = EgressReq::new("https://example.org/upload", &[DataClass::Personal]);
        // A folder shaped like a home that no team file lists is its own.
        assert_eq!(crate::perm::shared_config_dir(&home), home);
        TeamFile {
            version: VERSION,
            agents: vec![Profile::new(Kind::Family, "kid", "Kid")],
            teams: vec![],
        }
        .save(&d)
        .unwrap();
        assert_eq!(crate::perm::shared_config_dir(&home), d);
        assert_eq!(
            guard_egress(&home, &req),
            send_rail("example.org", "personal")
        );
        let g = grant_destination(
            &d,
            "example.org",
            &[DataClass::Personal],
            UserClick::from_click(),
        )
        .unwrap();
        // The person's grant covers the agent's send, logged in the app.
        assert_eq!(guard_egress(&home, &req), GateOutcome::Allow);
        let log = read_egress(&d);
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].grant_id, g.id);
        assert!(!egress_path(&home).exists());
        assert!(!crate::harness::consent::consent_path(&home).exists());
    }

    #[test]
    fn egress_log_has_no_content_and_no_secrets() {
        let (d, _g) = dir("redact");
        let ids = vec![
            "pref-glow".to_string(),
            "tok-sk-abcdefghijklmnopqrstuv".to_string(),
        ];
        let req = EgressReq {
            target: "https://api.x.ai/v1/responses?api_key=sk-abcdefghijklmnopqrstuv",
            data: &[DataClass::Personal, DataClass::Chat, DataClass::Chat],
            node_ids: &ids,
            redactions: 2,
            span_id: "chat-1:42",
            origin: Origin::User,
        };
        assert_eq!(guard_egress(&d, &req), GateOutcome::Allow);
        guard_egress(
            &d,
            &EgressReq::new("http://127.0.0.1:4711/v1/responses", &[DataClass::Chat]),
        );
        let text = fs::read_to_string(egress_path(&d)).unwrap();
        assert!(
            text.lines().all(at_rest::is_sealed_line),
            "egress log is sealed at rest"
        );
        let opened = at_rest::read_sealed_jsonl(&d, &text, AAD_EGRESS, true);
        let line = opened.lines.first().unwrap();
        let mut v: serde_json::Value = serde_json::from_str(line).unwrap();
        v["ts_ms"] = serde_json::json!(0);
        assert_eq!(
            v,
            serde_json::json!({
                "ts_ms": 0,
                "dest": "api.x.ai",
                "data_classes": ["chat", "personal"],
                "node_ids": ["pref-glow", "tok-[redacted]"],
                "redactions": 2,
                "grant_id": "",
                "span_id": "chat-1:42",
                "basis": "model_host",
                "origin": "user"
            })
        );
        assert_eq!(text.lines().count(), 1, "loopback is not egress: {text}");
        assert!(!text.contains("sk-abc"), "{text}");
        assert!(
            !opened.lines.concat().contains("sk-abc"),
            "{:?}",
            opened.lines
        );
        assert!(
            !text.contains("api.x.ai"),
            "nothing readable at rest: {text}"
        );
    }

    #[test]
    fn xai_model_endpoints_go_as_model_host_chat_and_personal() {
        let (d, _g) = dir("xai-endpoints");
        assert_eq!(
            XAI_MODEL_ENDPOINTS,
            &[
                "https://api.x.ai/v1/responses",
                "https://api.x.ai/v1/responses/compact"
            ]
        );
        for url in XAI_MODEL_ENDPOINTS {
            assert_eq!(egress_dest(url), "api.x.ai");
            assert_eq!(
                guard_egress(
                    &d,
                    &EgressReq::new(url, &[DataClass::Chat, DataClass::Personal])
                ),
                GateOutcome::Allow,
                "{url}"
            );
        }
        let log = read_egress(&d);
        assert_eq!(log.len(), 2);
        for line in &log {
            assert_eq!(line.dest, "api.x.ai");
            assert_eq!(line.basis, "model_host");
            assert_eq!(
                line.data_classes,
                vec![DataClass::Chat, DataClass::Personal]
            );
        }
    }

    #[test]
    fn approved_once_logs_without_a_grant() {
        let (d, _g) = dir("once");
        let req = EgressReq {
            span_id: "chat-2:7",
            ..EgressReq::new(HUB_DEST, HUB_SYNC_DATA)
        };
        record_approved_once(&d, &req).unwrap();
        let log = read_egress(&d);
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].dest, "hub");
        assert_eq!(log[0].grant_id, "approved-once");
        assert_eq!(log[0].basis, "approved_once");
        assert_eq!(log[0].span_id, "chat-2:7");
        assert_eq!(
            ConsentLedger::load(&d),
            ConsentLedger::empty(),
            "approve once writes no grant"
        );
    }

    #[test]
    fn the_block_list_names_the_reason_for_each_kind_of_bad_host() {
        let cases = [
            ("", Some("it has no host name")),
            ("10.0.0.5", Some("it is a raw address, not a service name")),
            ("127.1", Some("it is a raw address, not a service name")),
            (
                "0177.0.0.1",
                Some("it is a raw address, not a service name"),
            ),
            (
                "0x7f.0.0.1",
                Some("it is a raw address, not a service name"),
            ),
            (
                "0x7f000001",
                Some("it is a raw address, not a service name"),
            ),
            (
                "2130706433",
                Some("it is a raw address, not a service name"),
            ),
            ("::1", Some("it is a raw address, not a service name")),
            ("[::1]", Some("it is a raw address, not a service name")),
            (
                "intranet",
                Some("it is a bare name, not a public service name"),
            ),
            (
                "files.corp",
                Some("it is a name that only resolves inside a network"),
            ),
            (
                "box.internal",
                Some("it is a name that only resolves inside a network"),
            ),
            (
                "xn--pple-43d.com",
                Some("it is an international look-alike name"),
            ),
            ("webhook.site", Some("a request-catcher service")),
            ("abc.WEBHOOK.site.", Some("a request-catcher service")),
            ("bit.ly", Some("a link shortener")),
            ("10.0.0.5.nip.io", Some("a name that points at any address")),
            ("mcp.linear.app", None),
            ("api.githubcopilot.com", None),
            ("notwebhook.site", None),
        ];
        for (host, want) in cases {
            assert_eq!(connector_host_block(host), want, "{host}");
        }
    }

    #[test]
    fn a_connector_ask_logs_one_user_ask_line_and_writes_no_grant() {
        let (d, _g) = dir("connector-ask");
        record_connector_ask(&d, "https://mcp.linear.app/mcp").unwrap();
        let log = read_egress(&d);
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].dest, "mcp.linear.app");
        assert_eq!(log[0].grant_id, "user-ask");
        assert_eq!(log[0].basis, "user_ask");
        assert_eq!(log[0].data_classes, vec![DataClass::Chat]);
        assert_eq!(
            ConsentLedger::load(&d),
            ConsentLedger::empty(),
            "a connector ask writes no grant"
        );
        let personal = EgressReq::new("https://mcp.linear.app/mcp", &[DataClass::Personal]);
        assert_eq!(
            guard_egress(&d, &personal),
            send_rail("mcp.linear.app", "personal"),
            "personal data to that host still needs the user's own grant"
        );
    }

    #[test]
    fn a_locked_log_writes_nothing_and_a_grant_send_does_not_go() {
        let (d, _g) = dir("locked");
        let store = std::sync::Arc::new(at_rest::MemoryKeyStore::new());
        at_rest::use_key_store_for(&d, store.clone());
        let req = EgressReq::new("https://example.org/upload", &[DataClass::Personal]);
        grant_destination(
            &d,
            "example.org",
            &[DataClass::Personal],
            UserClick::from_click(),
        )
        .unwrap();
        assert_eq!(guard_egress(&d, &req), GateOutcome::Allow);
        let before = fs::read_to_string(egress_path(&d)).unwrap();

        store.forget();
        at_rest::use_key_store_for(&d, store.clone());
        // The ledger is locked too, so the grant no longer applies: back to the hard card.
        assert_eq!(guard_egress(&d, &req), send_rail("example.org", "personal"));
        let model = EgressReq::new("https://api.x.ai/v1/responses", &[DataClass::Chat]);
        assert_eq!(
            guard_egress(&d, &model),
            GateOutcome::Allow,
            "model calls are not blocked"
        );
        let once = EgressReq::new(HUB_DEST, HUB_SYNC_DATA);
        assert!(
            record_approved_once(&d, &once).is_err(),
            "approve-once can't be logged, so it isn't sent"
        );
        assert_eq!(
            fs::read_to_string(egress_path(&d)).unwrap(),
            before,
            "no line, no plaintext"
        );
        let report = read_egress_report(&d);
        assert_eq!(report.locked, Some(Locked::Missing));
        assert!(report.lines.is_empty());
    }

    #[test]
    fn a_grant_send_that_cannot_be_logged_is_refused() {
        let (d, _g) = dir("refuse");
        grant_destination(
            &d,
            "example.org",
            &[DataClass::Personal],
            UserClick::from_click(),
        )
        .unwrap();
        // The ledger opens, but the log can't be written (a directory sits where the file goes).
        fs::create_dir_all(egress_path(&d)).unwrap();
        let req = EgressReq::new("https://example.org/upload", &[DataClass::Personal]);
        match guard_egress(&d, &req) {
            GateOutcome::Refuse { reason } => assert!(reason.starts_with("not sent: "), "{reason}"),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn model_text_is_chat_unless_it_carries_a_recall_line() {
        const CHAT: &[DataClass] = &[DataClass::Chat];
        const BOTH: &[DataClass] = &[DataClass::Chat, DataClass::Personal];
        assert_eq!(
            model_text_classes("https://example.org/?q=pier+four"),
            CHAT,
            "no recall pack: chat"
        );
        let _recall = RecallScope::enter(vec![
            "The harbor ferry leaves at nine".into(),
            "short line".into(),
        ]);
        assert_eq!(model_text_classes("https://example.org/?q=ferry"), CHAT);
        assert_eq!(
            model_text_classes(r#"{"note":"the harbor ferry leaves at nine"}"#),
            BOTH
        );
        assert_eq!(
            model_text_classes("https://example.org/?q=the+harbor+ferry+leaves+at+nine"),
            BOTH
        );
        assert_eq!(
            model_text_classes("https://example.org/?q=The%20Harbor%20ferry%20leaves%20at%20nine"),
            BOTH
        );
        assert_eq!(
            model_text_classes("a short line"),
            CHAT,
            "lines under 16 chars say nothing"
        );
        drop(_recall);
        assert_eq!(
            model_text_classes("the harbor ferry leaves at nine"),
            CHAT,
            "the scope ends with the turn"
        );
        assert_eq!(
            percent_decoded("%zz%4"),
            "%zz%4",
            "bad escapes stay as typed"
        );
    }

    #[test]
    fn model_text_with_a_recall_line_goes_while_other_sends_keep_their_grants() {
        const BOTH: &[DataClass] = &[DataClass::Chat, DataClass::Personal];
        let (d, _g) = dir("model-text");
        let line = "the harbor ferry leaves at nine";
        let _recall = RecallScope::enter(vec![line.into()]);
        let target = "https://example.org/upload";
        {
            let _on = nyx_core::offline::force_for_thread(true);
            assert_eq!(
                guard_model_text(&d, target, line),
                Err((*nyx_core::offline::OFFLINE_MSG).to_string())
            );
            assert!(read_egress(&d).is_empty(), "nothing left, nothing logged");
        }
        for target in [target, "https://api.x.ai/v1/x", "http://127.0.0.1:9/x"] {
            assert_eq!(guard_model_text(&d, target, line), Ok(()), "{target}");
        }
        assert_eq!(guard_model_text(&d, target, "ferry"), Ok(()));
        let rows: Vec<(String, String, Vec<DataClass>)> = read_egress(&d)
            .into_iter()
            .map(|l| (l.dest, l.basis, l.data_classes))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("example.org".into(), "recall".into(), BOTH.to_vec()),
                ("api.x.ai".into(), "model_host".into(), BOTH.to_vec()),
                ("example.org".into(), "chat".into(), vec![DataClass::Chat]),
            ]
        );

        assert_eq!(
            guard_provider(&d, &EgressReq::new("https://openrouter.ai/api", BOTH)),
            GateOutcome::Refuse {
                reason: "hard-class send: Send to openrouter.ai (chat, personal) with no grant: allow it in Settings > AI models. Nothing was sent.".into()
            }
        );
        assert_eq!(
            guard_egress(&d, &EgressReq::new(HUB_DEST, HUB_SYNC_DATA)),
            send_rail("hub", "chat, personal")
        );
        assert_eq!(
            guard_model_text(&d, HUB_DEST, line),
            Err("hard-class send: Send to hub (chat, personal) with no grant, so the send rail kept it here. Nothing was sent.".into())
        );
        assert_eq!(read_egress(&d).len(), 3, "no line for a refused send");
    }

    #[test]
    fn origin_scope_tags_requests_and_restores() {
        assert_eq!(EgressReq::new("hub", &[]).origin, Origin::User);
        {
            let _a = OriginScope::enter(Origin::Automation);
            assert_eq!(EgressReq::new("hub", &[]).origin, Origin::Automation);
            {
                let _p = OriginScope::enter(Origin::Proactive);
                assert_eq!(current_origin(), Origin::Proactive);
            }
            assert_eq!(current_origin(), Origin::Automation);
            let (d, _g) = dir("origin");
            assert_eq!(
                guard_egress(
                    &d,
                    &EgressReq::new("https://api.x.ai/v1/x", &[DataClass::Chat])
                ),
                GateOutcome::Allow
            );
            assert_eq!(read_egress(&d)[0].origin, Origin::Automation);
        }
        assert_eq!(current_origin(), Origin::User);
    }

    #[test]
    fn a_personal_send_with_no_grant_is_refused_by_the_send_rail_and_sends_nothing() {
        let (d, _g) = dir("send-rail");
        let req = EgressReq::new("https://example.org/upload", &[DataClass::Personal]);
        let started = std::time::Instant::now();
        assert_eq!(
            guard_quiet(&d, &req),
            Err("hard-class send: Send to example.org (personal) with no grant, so the send rail kept it here. Nothing was sent.".into())
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "refused at once, no wait"
        );
        assert!(
            read_egress(&d).is_empty(),
            "no line for a send that never left"
        );
        // Model hosts, plain reads, and loopback still go.
        assert_eq!(
            guard_quiet(
                &d,
                &EgressReq::new("https://api.x.ai/v1/x", &[DataClass::Personal])
            ),
            Ok(())
        );
        assert_eq!(
            guard_quiet(&d, &EgressReq::new("https://example.org/feed", &[])),
            Ok(())
        );
        assert_eq!(
            guard_quiet(
                &d,
                &EgressReq::new("http://localhost:9/x", &[DataClass::Personal])
            ),
            Ok(())
        );
        let rows: Vec<(String, String)> = read_egress(&d)
            .into_iter()
            .map(|l| (l.dest, l.basis))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("api.x.ai".into(), "model_host".into()),
                ("example.org".into(), "public".into())
            ]
        );
        assert_eq!(
            egress_dest("HTTPS://Example.ORG/secret?tok=1"),
            "example.org"
        );
    }
}
