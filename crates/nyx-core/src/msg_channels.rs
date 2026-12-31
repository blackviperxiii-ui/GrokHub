//! Messaging channels, part 1: the trust rules every channel shares, before
//! any adapter talks to a network.
//!
//! - [`DmTrust`]: a direct message from a sender nobody paired is never
//!   handed to a model. The sender gets a pairing code; the user approves
//!   that code in the app, and only then does the sender count as trusted.
//!   A start link (a QR the app shows) pairs the one sender who opens it
//!   first, within [`START_LINK_TTL_MS`].
//! - [`qr_svg`]: a QR code as an SVG, drawn in Rust so the UI needs no package.
//! - [`verify_webhook`]: an inbound webhook must carry an HMAC-SHA256
//!   signature over `"{timestamp}.{body}"` from a fresh timestamp.
//! - [`Filter`]: declarative pre-filters drop routine webhook noise before
//!   any model is called.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::pair::{ct_eq, make_pair_code, normalize_code};

/// Process-wide lock for every trust.json read-modify-write. Hold it only for
/// the file mutation, never across network sends.
static TRUST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// Locks trust.json mutations for this process.
pub fn trust_lock() -> MutexGuard<'static, ()> {
    TRUST_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// A stable, non-secret id for one pending pairing request (16 random bytes as hex).
pub const REQUEST_ID_LEN: usize = 32;

fn new_request_id() -> String {
    let mut bytes = [0u8; REQUEST_ID_LEN / 2];
    crate::fill_random(&mut bytes);
    hex::encode(bytes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelKind {
    Telegram,
    Discord,
    Slack,
    Signal,
    Email,
}

/// What the app knows about one channel kind. Callers read this table
/// instead of matching on the kind, so a new kind is one row here plus its
/// adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindSpec {
    pub kind: ChannelKind,
    /// The lowercase key on disk and over the wire.
    pub key: &'static str,
    /// What the app calls it.
    pub name: &'static str,
    /// The keychain account its secret is saved under.
    pub token_account: &'static str,
    /// The setup box's label and hint.
    pub setup_label: &'static str,
    pub setup_hint: &'static str,
    /// It has an adapter in this build. The others show as coming next.
    pub live: bool,
}

/// Every kind, in [`ChannelKind`] order.
pub const KINDS: [KindSpec; 5] = [
    KindSpec {
        kind: ChannelKind::Telegram,
        key: "telegram",
        name: "Telegram",
        token_account: "channel-telegram",
        setup_label: "Telegram bot token",
        setup_hint: "Paste the token BotFather gave you.",
        live: true,
    },
    KindSpec {
        kind: ChannelKind::Discord,
        key: "discord",
        name: "Discord",
        token_account: "channel-discord",
        setup_label: "Discord bot token",
        setup_hint: "Paste the token from the Bot page of your Discord application.",
        live: true,
    },
    KindSpec {
        kind: ChannelKind::Slack,
        key: "slack",
        name: "Slack",
        token_account: "channel-slack",
        setup_label: "Slack app and bot tokens",
        setup_hint:
            "Paste the app token (xapp-…) and the bot token (xoxb-…), with a space between.",
        live: true,
    },
    KindSpec {
        kind: ChannelKind::Signal,
        key: "signal",
        name: "Signal",
        token_account: "channel-signal",
        setup_label: "Signal number",
        setup_hint: "Run signal-cli daemon --http 127.0.0.1:8080, type your number with + and the country code, then link with a QR code (or Connect if signal-cli is already linked). Only your Note to Self is read.",
        live: true,
    },
    KindSpec {
        kind: ChannelKind::Email,
        key: "email",
        name: "Email",
        token_account: "channel-email",
        setup_label: "Email address",
        setup_hint: "Your address (other mail adds its IMAP server, SMTP server and Authentication-Results name after it), then an app password. Only senders you allow are read.",
        live: true,
    },
];

impl ChannelKind {
    /// Every kind, in table order.
    pub const ALL: [ChannelKind; 5] = [
        ChannelKind::Telegram,
        ChannelKind::Discord,
        ChannelKind::Slack,
        ChannelKind::Signal,
        ChannelKind::Email,
    ];

    pub fn spec(self) -> &'static KindSpec {
        &KINDS[self as usize]
    }

    pub fn key(self) -> &'static str {
        self.spec().key
    }

    pub fn name(self) -> &'static str {
        self.spec().name
    }

    /// The kind a lowercase key names, if any.
    pub fn from_key(key: &str) -> Option<ChannelKind> {
        KINDS.iter().find(|s| s.key == key).map(|s| s.kind)
    }
}

/// How long a pairing code stays good.
pub const PAIR_CODE_TTL_MS: u64 = 60 * 60 * 1000;
/// Codes waiting per channel; more unknown senders are told to wait.
pub const MAX_PENDING: usize = 3;
/// Wrong codes typed in the app before every waiting code is dropped.
pub const MAX_WRONG: u32 = 10;
/// How long a start link pairs whoever opens it first.
pub const START_LINK_TTL_MS: u64 = 10 * 60 * 1000;
/// A start link's secret: 16 random bytes as hex. Telegram allows 64 of
/// `A-Z a-z 0-9 _ -` in a start payload, and hex is inside that.
pub const START_SECRET_LEN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    /// Stable id for one-tap Pair / Ignore. Separate from the pairing code.
    #[serde(default)]
    pub id: String,
    pub channel: ChannelKind,
    /// The channel's own id for the sender (a Telegram chat id, a Discord user id).
    pub sender: String,
    /// What the channel calls them, for the approval row only.
    pub label: String,
    pub code: String,
    pub expires_ms: u64,
    /// The desktop has already raised a notice for this request.
    #[serde(default)]
    pub notified: bool,
}

/// A link the app showed as a QR. The first sender to open it is paired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartLink {
    pub channel: ChannelKind,
    pub secret: String,
    pub expires_ms: u64,
}

/// Paired senders per channel, the codes waiting for the user, and the one
/// live start link per channel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DmTrust {
    pub paired: BTreeMap<ChannelKind, BTreeSet<String>>,
    pub pending: Vec<Pending>,
    pub wrong: u32,
    pub start_links: Vec<StartLink>,
}

/// A compact surface needs only the paired app and message status, not identities, text,
/// answers, pairing codes, tokens, webhooks, or channel worker state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedMessageSummary {
    pub app: &'static str,
    pub last_done_ms: Option<u64>,
    pub problem: bool,
}

pub fn paired_message_summary(
    trust: &DmTrust,
    recent: impl IntoIterator<Item = Value>,
) -> Option<PairedMessageSummary> {
    let fallback = trust
        .paired
        .iter()
        .find(|(_, senders)| !senders.is_empty())
        .map(|(&kind, _)| kind)?;

    // The finished inbox is bounded. Ignore webhooks and senders who have
    // since been unpaired; choose the newest completion across paired apps.
    let last = recent
        .into_iter()
        .filter_map(|record| {
            let kind = ChannelKind::from_key(record["channel"].as_str()?)?;
            let sender = record["sender"].as_str()?;
            if !trust.is_paired(kind, sender) {
                return None;
            }
            let done_ms = record["doneMs"].as_u64().filter(|&ms| ms > 0)?;
            let problem = record["problem"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty());
            Some((kind, done_ms, problem))
        })
        .max_by_key(|&(_, done_ms, _)| done_ms);
    Some(match last {
        Some((kind, done_ms, problem)) => PairedMessageSummary {
            app: kind.name(),
            last_done_ms: Some(done_ms),
            problem,
        },
        None => PairedMessageSummary {
            app: fallback.name(),
            last_done_ms: None,
            problem: false,
        },
    })
}

/// What to do with one inbound direct message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inbound {
    /// A paired sender: hand the message on.
    Trusted,
    /// Reply with this code and drop the message. `fresh` is false when the
    /// sender already had a live code, so a channel can avoid repeating it.
    Pair { code: String, fresh: bool },
    /// Too many senders are waiting: drop the message, say nothing new.
    Busy,
}

impl DmTrust {
    pub fn is_paired(&self, channel: ChannelKind, sender: &str) -> bool {
        self.paired
            .get(&channel)
            .is_some_and(|set| set.contains(sender))
    }

    /// Pair `sender` on `channel` with no code: for a channel whose only
    /// sender is the person themselves, such as Signal's Note to Self.
    pub fn pair(&mut self, channel: ChannelKind, sender: &str) {
        self.pending
            .retain(|p| !(p.channel == channel && p.sender == sender));
        self.paired
            .entry(channel)
            .or_default()
            .insert(sender.to_string());
    }

    fn sweep(&mut self, now_ms: u64) {
        self.pending.retain(|p| p.expires_ms > now_ms);
        self.start_links.retain(|l| l.expires_ms > now_ms);
    }

    /// A fresh start link for `channel`, replacing any earlier one, so only
    /// the newest QR the app showed can pair. Returns the secret.
    pub fn issue_start_link(&mut self, channel: ChannelKind, now_ms: u64) -> String {
        self.sweep(now_ms);
        self.start_links.retain(|l| l.channel != channel);
        let mut bytes = [0u8; START_SECRET_LEN / 2];
        crate::fill_random(&mut bytes);
        let secret = hex::encode(bytes);
        self.start_links.push(StartLink {
            channel,
            secret: secret.clone(),
            expires_ms: now_ms + START_LINK_TTL_MS,
        });
        secret
    }

    /// `sender` opened a start link carrying `given`. When it matches the live
    /// link for `channel`, the link is spent, the sender is paired and any code
    /// they were waiting on is dropped. A wrong secret spends nothing, so a
    /// stranger guessing can't use up the person's QR.
    pub fn redeem_start_link(
        &mut self,
        channel: ChannelKind,
        sender: &str,
        given: &str,
        now_ms: u64,
    ) -> bool {
        self.sweep(now_ms);
        let Some(i) = self
            .start_links
            .iter()
            .position(|l| l.channel == channel && ct_eq(l.secret.as_bytes(), given.as_bytes()))
        else {
            return false;
        };
        self.start_links.remove(i);
        self.pending
            .retain(|p| !(p.channel == channel && p.sender == sender));
        self.paired
            .entry(channel)
            .or_default()
            .insert(sender.to_string());
        true
    }

    /// A direct message from `sender` on `channel` arrived.
    pub fn inbound(
        &mut self,
        channel: ChannelKind,
        sender: &str,
        label: &str,
        now_ms: u64,
    ) -> Inbound {
        if self.is_paired(channel, sender) {
            return Inbound::Trusted;
        }
        self.sweep(now_ms);
        if let Some(p) = self
            .pending
            .iter()
            .find(|p| p.channel == channel && p.sender == sender)
        {
            return Inbound::Pair {
                code: p.code.clone(),
                fresh: false,
            };
        }
        if self.pending.iter().filter(|p| p.channel == channel).count() >= MAX_PENDING {
            return Inbound::Busy;
        }
        let code = make_pair_code();
        self.pending.push(Pending {
            id: new_request_id(),
            channel,
            sender: sender.to_string(),
            label: label.chars().take(64).collect(),
            code: code.clone(),
            expires_ms: now_ms + PAIR_CODE_TTL_MS,
            notified: false,
        });
        Inbound::Pair { code, fresh: true }
    }

    /// The user typed `code` in the app. The sender it belongs to is paired.
    pub fn approve(&mut self, code: &str, now_ms: u64) -> Result<Pending, String> {
        self.sweep(now_ms);
        let typed = normalize_code(code);
        let hit = self
            .pending
            .iter()
            .position(|p| ct_eq(normalize_code(&p.code).as_bytes(), typed.as_bytes()));
        let Some(i) = hit else {
            self.wrong += 1;
            if self.wrong >= MAX_WRONG {
                self.pending.clear();
                self.wrong = 0;
                return Err("Too many wrong codes, so every waiting code was dropped. Ask the sender to message again.".into());
            }
            return Err("That code doesn't match anyone waiting. Codes last an hour.".into());
        };
        self.wrong = 0;
        let p = self.pending.remove(i);
        self.paired
            .entry(p.channel)
            .or_default()
            .insert(p.sender.clone());
        Ok(p)
    }

    fn pending_by_id_error() -> String {
        "This pairing request expired. Ask the sender to message again.".into()
    }

    /// Pair exactly the pending entry with `id`, without touching the wrong-code counter.
    pub fn approve_pending(&mut self, id: &str, now_ms: u64) -> Result<Pending, String> {
        self.sweep(now_ms);
        let Some(i) = self.pending.iter().position(|p| p.id == id && !p.id.is_empty()) else {
            return Err(Self::pending_by_id_error());
        };
        let p = self.pending.remove(i);
        self.paired
            .entry(p.channel)
            .or_default()
            .insert(p.sender.clone());
        Ok(p)
    }

    /// Drop exactly the pending entry with `id`, without pairing or counting a wrong code.
    pub fn reject_pending(&mut self, id: &str, now_ms: u64) -> Result<Pending, String> {
        self.sweep(now_ms);
        let Some(i) = self.pending.iter().position(|p| p.id == id && !p.id.is_empty()) else {
            return Err(Self::pending_by_id_error());
        };
        Ok(self.pending.remove(i))
    }

    /// Live (unexpired) pending entries, oldest first.
    pub fn live_pending(&self, now_ms: u64) -> Vec<&Pending> {
        self.pending
            .iter()
            .filter(|p| p.expires_ms > now_ms)
            .collect()
    }

    /// Mark the named request ids as notified. Returns how many were updated.
    pub fn mark_notified(&mut self, ids: &[String], now_ms: u64) -> usize {
        self.sweep(now_ms);
        let mut n = 0;
        for p in &mut self.pending {
            if !p.notified && ids.iter().any(|id| id == &p.id) {
                p.notified = true;
                n += 1;
            }
        }
        n
    }

    /// Assign request ids to any pending entries that lack them (old trust.json).
    /// Returns true when the store was changed and should be saved.
    pub fn ensure_request_ids(&mut self) -> bool {
        let mut changed = false;
        for p in &mut self.pending {
            if p.id.is_empty() {
                p.id = new_request_id();
                changed = true;
            }
        }
        changed
    }

    /// Unpairs `sender`. True when they were paired.
    pub fn revoke(&mut self, channel: ChannelKind, sender: &str) -> bool {
        self.paired
            .get_mut(&channel)
            .is_some_and(|set| set.remove(sender))
    }

    pub fn path(config_dir: &Path) -> PathBuf {
        config_dir.join("channels").join("trust.json")
    }

    pub fn load(config_dir: &Path) -> Self {
        std::fs::read_to_string(Self::path(config_dir))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// Load trust, assign missing request ids once, and save when needed.
    pub fn load_ensured(config_dir: &Path) -> Self {
        let mut trust = Self::load(config_dir);
        if trust.ensure_request_ids() {
            let _ = trust.save(config_dir);
        }
        trust
    }

    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::pulse_writer::write_atomic(&Self::path(config_dir), &text)
    }
}

/// Channels suitable for private self-DM alerts (`Telegram` / `Signal` Note to Self).
pub fn is_private_alert_channel(kind: ChannelKind) -> bool {
    matches!(kind, ChannelKind::Telegram | ChannelKind::Signal)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    NeedsYou,
    RunDone,
    RunError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertTarget {
    pub channel: ChannelKind,
    pub sender: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertMessage {
    pub id: String,
    pub kind: AlertKind,
    pub title: String,
    pub body: String,
}

/// Formats a concise self-DM alert for `Needs-you` asks and finished runs.
pub fn format_self_dm_alert(alert: &AlertMessage) -> String {
    let prefix = match alert.kind {
        AlertKind::NeedsYou => "Needs you",
        AlertKind::RunDone => "Finished",
        AlertKind::RunError => "Run failed",
    };
    let title = alert.title.trim();
    let body = alert.body.trim();
    if body.is_empty() {
        format!("{prefix}: {title}")
    } else if title.is_empty() {
        format!("{prefix}: {body}")
    } else {
        format!("{prefix}: {title} — {body}")
    }
}

/// Resolves already-paired Telegram/Signal self-DM targets from `trust` and
/// known `reach` tuples `(channel, sender, destination)`.
pub fn private_alert_targets(
    trust: &DmTrust,
    paired_reach: &[(ChannelKind, String, String)],
) -> Vec<AlertTarget> {
    let mut out = Vec::new();
    for (channel, sender, to) in paired_reach {
        if !is_private_alert_channel(*channel) || to.trim().is_empty() {
            continue;
        }
        if !trust.is_paired(*channel, sender) {
            continue;
        }
        if out
            .iter()
            .any(|t: &AlertTarget| t.channel == *channel && t.sender == *sender)
        {
            continue;
        }
        out.push(AlertTarget {
            channel: *channel,
            sender: sender.clone(),
            to: to.clone(),
        });
    }
    out
}

/// Dispatches an alert over every paired private self-DM channel and returns
/// the number of successful sends.
pub fn dispatch_private_alerts(
    trust: &DmTrust,
    paired_reach: &[(ChannelKind, String, String)],
    alert: &AlertMessage,
    mut send: impl FnMut(&AlertTarget, &str) -> Result<(), String>,
) -> usize {
    let text = format_self_dm_alert(alert);
    let mut delivered = 0usize;
    for target in private_alert_targets(trust, paired_reach) {
        if send(&target, &text).is_ok() {
            delivered += 1;
        }
    }
    delivered
}

/// HMAC-SHA256 (RFC 2104).
/// `text` as a QR code in SVG, dark modules on a white ground with the quiet
/// zone kept, at least `min_px` wide.
pub fn qr_svg(text: &str, min_px: u32) -> Result<String, String> {
    let code = qrcode::QrCode::new(text.as_bytes())
        .map_err(|e| format!("Couldn't draw that link as a QR code ({e})."))?;
    Ok(code
        .render::<qrcode::render::svg::Color<'_>>()
        .min_dimensions(min_px, min_px)
        .dark_color(qrcode::render::svg::Color("#000000"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .quiet_zone(true)
        .build())
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let pad = |byte: u8| k.map(|b| b ^ byte);
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(msg)
        .finalize();
    Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize()
        .into()
}

/// How far a webhook's timestamp may be from now.
pub const WEBHOOK_SKEW_MS: u64 = 5 * 60 * 1000;

/// Checks an inbound webhook: `signature` is `sha256=<hex>` of
/// HMAC-SHA256(`secret`, `"{timestamp}.{body}"`), and `timestamp` (Unix
/// seconds) is within [`WEBHOOK_SKEW_MS`] of `now_ms`, so an old request
/// can't be replayed.
pub fn verify_webhook(
    secret: &[u8],
    body: &[u8],
    signature: &str,
    timestamp: &str,
    now_ms: u64,
) -> Result<(), String> {
    if secret.len() < 16 {
        return Err("the webhook secret is too short".into());
    }
    let secs: u64 = timestamp
        .trim()
        .parse()
        .map_err(|_| "the webhook timestamp isn't a number".to_string())?;
    let sent_ms = secs.saturating_mul(1000);
    if sent_ms.abs_diff(now_ms) > WEBHOOK_SKEW_MS {
        return Err("the webhook timestamp is too old or too far ahead".into());
    }
    let given = signature
        .trim()
        .strip_prefix("sha256=")
        .and_then(|h| hex::decode(h).ok())
        .ok_or_else(|| "the webhook signature isn't sha256=<hex>".to_string())?;
    let mut signed = format!("{}.", timestamp.trim()).into_bytes();
    signed.extend_from_slice(body);
    if !ct_eq(&hmac_sha256(secret, &signed), &given) {
        return Err("the webhook signature doesn't match".into());
    }
    Ok(())
}

/// One declarative check on a webhook's JSON body. `path` is dot-separated
/// (`pull_request.state`); array items are numbers (`commits.0.id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Filter {
    pub path: String,
    #[serde(flatten)]
    pub test: Test,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "op", content = "value")]
pub enum Test {
    Exists,
    Equals(String),
    Contains(String),
    OneOf(Vec<String>),
}

fn at<'a>(body: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.')
        .filter(|s| !s.is_empty())
        .try_fold(body, |v, key| match v {
            Value::Array(items) => key.parse::<usize>().ok().and_then(|i| items.get(i)),
            _ => v.get(key),
        })
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl Filter {
    pub fn passes(&self, body: &Value) -> bool {
        let Some(v) = at(body, &self.path) else {
            return false;
        };
        match &self.test {
            Test::Exists => !v.is_null(),
            Test::Equals(want) => text_of(v) == *want,
            Test::Contains(part) => text_of(v).contains(part.as_str()),
            Test::OneOf(list) => list.contains(&text_of(v)),
        }
    }
}

/// Every filter passes (no filters: everything passes).
pub fn keep(filters: &[Filter], body: &Value) -> bool {
    filters.iter().all(|f| f.passes(body))
}

/// One inbound webhook the user set up: `POST /v1/hook/<name>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Webhook {
    pub name: String,
    /// The shared HMAC secret. Kept in the config folder, never sent back.
    pub secret: String,
    #[serde(default)]
    pub filters: Vec<Filter>,
    #[serde(default = "on")]
    pub enabled: bool,
}

fn on() -> bool {
    true
}

/// The largest webhook body taken.
pub const WEBHOOK_MAX_BODY: usize = 256 * 1024;

/// What happened to one webhook request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    /// Saved for the app to act on.
    Queued(PathBuf),
    /// Signed, but a filter dropped it: no model sees it.
    Filtered,
    /// No enabled webhook has that name.
    Unknown,
    TooBig,
    /// The signature or timestamp failed, or the body isn't JSON.
    Refused(String),
}

impl Received {
    /// The HTTP status for it.
    pub fn status(&self) -> u16 {
        match self {
            Self::Queued(_) => 202,
            Self::Filtered => 204,
            Self::Unknown => 404,
            Self::TooBig => 413,
            Self::Refused(_) => 401,
        }
    }
}

pub fn webhooks_path(config_dir: &Path) -> PathBuf {
    config_dir.join("channels").join("webhooks.json")
}

/// Where accepted webhooks wait for the app.
pub fn inbox_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("channels").join("inbox")
}

static WEBHOOKS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn load_webhooks_checked(config_dir: &Path) -> Result<Vec<Webhook>, String> {
    let raw = match std::fs::read_to_string(webhooks_path(config_dir)) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&raw).map_err(|e| format!("webhooks.json unreadable: {e}"))
}

pub fn load_webhooks(config_dir: &Path) -> Vec<Webhook> {
    load_webhooks_checked(config_dir).unwrap_or_default()
}

/// Write `text` to `path` so only this user can read it: the webhooks file
/// holds every secret.
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".webhooks.json.{}.{seq}.tmp", std::process::id()));
    crate::state::write_private_synced(&tmp, text.as_bytes()).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    crate::win_acl::restrict_user_only(path);
    Ok(())
}

pub fn save_webhooks(config_dir: &Path, hooks: &[Webhook]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(hooks).map_err(|e| e.to_string())?;
    write_private(&webhooks_path(config_dir), &text)
}

/// A new webhook with a fresh secret. The secret is handed back this once,
/// for the sender's settings; the app never shows it again.
pub fn add_webhook(config_dir: &Path, name: &str) -> Result<Webhook, String> {
    let name = name.trim().to_ascii_lowercase();
    if !valid_name(&name) {
        return Err("A webhook name is 1 to 40 of a-z, 0-9 and -.".into());
    }
    let _guard = WEBHOOKS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut hooks = load_webhooks_checked(config_dir)?;
    if hooks.iter().any(|h| h.name == name) {
        return Err(format!("There's already a webhook named {name}."));
    }
    let mut secret = [0u8; 32];
    crate::fill_random(&mut secret);
    let hook = Webhook {
        name,
        secret: hex::encode(secret),
        filters: Vec::new(),
        enabled: true,
    };
    hooks.push(hook.clone());
    save_webhooks(config_dir, &hooks)?;
    Ok(hook)
}

/// True when a webhook by that name was there.
pub fn remove_webhook(config_dir: &Path, name: &str) -> Result<bool, String> {
    let _guard = WEBHOOKS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut hooks = load_webhooks_checked(config_dir)?;
    let before = hooks.len();
    hooks.retain(|h| h.name != name);
    if hooks.len() == before {
        return Ok(false);
    }
    save_webhooks(config_dir, &hooks)?;
    Ok(true)
}

fn valid_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// One `POST /v1/hook/<name>`: checked, filtered, then queued in
/// [`inbox_dir`]. Nothing here calls a model.
pub fn receive(
    config_dir: &Path,
    name: &str,
    signature: &str,
    timestamp: &str,
    body: &[u8],
    now_ms: u64,
) -> Received {
    if !valid_name(name) {
        return Received::Unknown;
    }
    let Some(hook) = load_webhooks(config_dir)
        .into_iter()
        .find(|h| h.enabled && h.name == name)
    else {
        return Received::Unknown;
    };
    if body.len() > WEBHOOK_MAX_BODY {
        return Received::TooBig;
    }
    if let Err(why) = verify_webhook(hook.secret.as_bytes(), body, signature, timestamp, now_ms) {
        return Received::Refused(why);
    }
    let Ok(json) = serde_json::from_slice::<Value>(body) else {
        return Received::Refused("the webhook body isn't JSON".into());
    };
    if !keep(&hook.filters, &json) {
        return Received::Filtered;
    }
    let record = serde_json::json!({
        "channel": "webhook",
        "hook": name,
        "receivedMs": now_ms,
        "body": json,
    });
    match queue(config_dir, name, now_ms, &record) {
        Ok(path) => Received::Queued(path),
        Err(e) => Received::Refused(format!("couldn't save the webhook: {e}")),
    }
}

/// Save `record` in [`inbox_dir`] as `{now_ms}-{tag}-{random}.json`.
fn queue(config_dir: &Path, tag: &str, now_ms: u64, record: &Value) -> Result<PathBuf, String> {
    let mut id = [0u8; 4];
    crate::fill_random(&mut id);
    let path = inbox_dir(config_dir).join(format!("{now_ms}-{tag}-{}.json", hex::encode(id)));
    crate::pulse_writer::write_atomic(&path, &record.to_string()).map_err(|e| e.to_string())?;
    Ok(path)
}

/// One direct message from a paired sender, as a channel adapter hands it on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forwarded<'a> {
    pub channel: ChannelKind,
    pub sender: &'a str,
    pub label: &'a str,
    /// Where an answer goes: the Telegram chat id or the Discord DM channel id.
    pub reply_to: &'a str,
    pub text: &'a str,
}

/// Queue a paired sender's message in [`inbox_dir`] for the app, beside the
/// webhooks. Nothing here calls a model.
pub fn queue_message(
    config_dir: &Path,
    msg: &Forwarded<'_>,
    now_ms: u64,
) -> Result<PathBuf, String> {
    let tag = msg.channel.key();
    let record = serde_json::json!({
        "channel": msg.channel,
        "sender": msg.sender,
        "label": msg.label,
        "replyTo": msg.reply_to,
        "text": msg.text,
        "receivedMs": now_ms,
    });
    queue(config_dir, tag, now_ms, &record).map_err(|e| format!("couldn't save the message: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_kind_table_matches_the_enum() {
        assert_eq!(ChannelKind::ALL.len(), KINDS.len());
        for (i, kind) in ChannelKind::ALL.into_iter().enumerate() {
            assert_eq!(KINDS[i].kind, kind);
            assert_eq!(kind.spec().kind, kind);
            // The key is what serde writes, so files and the UI agree.
            assert_eq!(
                serde_json::to_string(&kind).unwrap(),
                format!("\"{}\"", kind.key())
            );
            let back: ChannelKind = serde_json::from_str(&format!("\"{}\"", kind.key())).unwrap();
            assert_eq!(back, kind);
            assert_eq!(ChannelKind::from_key(kind.key()), Some(kind));
        }
        assert_eq!(ChannelKind::from_key("webhook"), None);
        let live: Vec<&str> = KINDS.iter().filter(|s| s.live).map(|s| s.key).collect();
        assert_eq!(live, ["telegram", "discord", "slack", "signal", "email"]);
        let accounts: BTreeSet<&str> = KINDS.iter().map(|s| s.token_account).collect();
        assert_eq!(accounts.len(), KINDS.len());
    }

    #[test]
    fn a_trust_file_from_before_the_new_kinds_still_loads() {
        let dir = std::env::temp_dir().join(format!("grokhub-oldkinds-{}", std::process::id()));
        let path = DmTrust::path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"paired":{"telegram":["1001"],"discord":["42"]},"pending":[],"wrong":2}"#,
        )
        .unwrap();
        let trust = DmTrust::load(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(trust.is_paired(ChannelKind::Telegram, "1001"));
        assert!(trust.is_paired(ChannelKind::Discord, "42"));
        assert!(!trust.is_paired(ChannelKind::Slack, "1001"));
        assert_eq!(trust.wrong, 2);
    }

    #[test]
    fn pair_trusts_a_sender_with_no_code_and_drops_their_waiting_one() {
        let mut t = DmTrust::default();
        assert!(matches!(
            t.inbound(ChannelKind::Signal, "+15551234567", "me", 0),
            Inbound::Pair { .. }
        ));
        t.pair(ChannelKind::Signal, "+15551234567");
        assert!(t.is_paired(ChannelKind::Signal, "+15551234567"));
        assert!(!t.is_paired(ChannelKind::Telegram, "+15551234567"));
        assert!(t.pending.is_empty());
        assert_eq!(
            t.inbound(ChannelKind::Signal, "+15551234567", "me", 0),
            Inbound::Trusted
        );
    }

    #[test]
    fn a_start_link_pairs_its_first_opener_once() {
        const NOW: u64 = 1_763_550_000_000;
        let mut trust = DmTrust::default();
        // A stranger already waiting on a code is paired by the link, and the
        // code goes.
        trust.inbound(ChannelKind::Telegram, "777", "@user", NOW);
        let secret = trust.issue_start_link(ChannelKind::Telegram, NOW);
        assert_eq!(secret.len(), START_SECRET_LEN);
        assert!(secret.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(!trust.redeem_start_link(
            ChannelKind::Telegram,
            "666",
            "0".repeat(32).as_str(),
            NOW + 1
        ));
        assert!(!trust.redeem_start_link(ChannelKind::Discord, "777", &secret, NOW + 1));
        assert!(trust.redeem_start_link(ChannelKind::Telegram, "777", &secret, NOW + 2));
        assert!(trust.is_paired(ChannelKind::Telegram, "777"));
        assert!(trust.pending.is_empty());
        // Spent: the same link pairs nobody else.
        assert!(!trust.redeem_start_link(ChannelKind::Telegram, "888", &secret, NOW + 3));
        assert!(!trust.is_paired(ChannelKind::Telegram, "888"));
    }

    #[test]
    fn a_start_link_expires_and_a_new_one_replaces_the_old() {
        const NOW: u64 = 1_763_550_000_000;
        let mut trust = DmTrust::default();
        let old = trust.issue_start_link(ChannelKind::Telegram, NOW);
        let new = trust.issue_start_link(ChannelKind::Telegram, NOW + 1);
        assert_ne!(old, new);
        assert_eq!(trust.start_links.len(), 1);
        assert!(!trust.redeem_start_link(ChannelKind::Telegram, "1", &old, NOW + 2));
        assert!(!trust.redeem_start_link(
            ChannelKind::Telegram,
            "1",
            &new,
            NOW + 1 + START_LINK_TTL_MS
        ));
        assert!(trust.start_links.is_empty());
        // A trust file from before start links loads with none.
        let back: DmTrust =
            serde_json::from_str(r#"{"paired":{},"pending":[],"wrong":0}"#).unwrap();
        assert!(back.start_links.is_empty());
    }

    #[test]
    fn a_qr_is_an_svg_of_the_asked_size() {
        let svg = qr_svg("https://t.me/example_bot?start=abc", 240).unwrap();
        assert!(svg.starts_with("<?xml"), "{}", &svg[..40]);
        assert!(svg.contains("<svg"));
        assert!(svg.trim_end().ends_with("</svg>"));
        assert!(svg.contains("width=\""));
        assert!(!svg.contains("<script"));
        let width: u32 = svg
            .split("width=\"")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .and_then(|w| w.parse().ok())
            .unwrap();
        assert!(width >= 240, "{width}");
    }

    #[test]
    fn hmac_matches_rfc_4231() {
        // Test case 2.
        assert_eq!(
            hex::encode(hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // Test case 6: a key longer than the block.
        assert_eq!(
            hex::encode(hmac_sha256(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    const SECRET: &[u8] = b"whsec-abcdefghijklmnopqrstuv";
    const NOW: u64 = 1_763_550_000_000;

    fn sign(ts: &str, body: &[u8]) -> String {
        let mut signed = format!("{ts}.").into_bytes();
        signed.extend_from_slice(body);
        format!("sha256={}", hex::encode(hmac_sha256(SECRET, &signed)))
    }

    #[test]
    fn a_signed_fresh_webhook_passes_and_anything_else_is_refused() {
        let body = br#"{"action":"opened"}"#;
        let ts = "1763550000";
        assert_eq!(
            verify_webhook(SECRET, body, &sign(ts, body), ts, NOW),
            Ok(())
        );
        assert_eq!(
            verify_webhook(SECRET, br#"{"action":"closed"}"#, &sign(ts, body), ts, NOW),
            Err("the webhook signature doesn't match".into())
        );
        assert_eq!(
            verify_webhook(b"whsec-other-secret-xyz", body, &sign(ts, body), ts, NOW),
            Err("the webhook signature doesn't match".into())
        );
        // A replay ten minutes later.
        assert_eq!(
            verify_webhook(SECRET, body, &sign(ts, body), ts, NOW + 10 * 60 * 1000),
            Err("the webhook timestamp is too old or too far ahead".into())
        );
        // The timestamp is signed too: a fresh one can't be swapped in.
        assert_eq!(
            verify_webhook(SECRET, body, &sign(ts, body), "1763550100", NOW + 100_000),
            Err("the webhook signature doesn't match".into())
        );
        assert_eq!(
            verify_webhook(SECRET, body, "md5=abc", ts, NOW),
            Err("the webhook signature isn't sha256=<hex>".into())
        );
        assert_eq!(
            verify_webhook(b"short", body, &sign(ts, body), ts, NOW),
            Err("the webhook secret is too short".into())
        );
    }

    #[test]
    fn filters_drop_noise_before_any_model() {
        let push = json!({"ref": "refs/heads/main", "commits": [{"id": "abc"}], "sender": {"type": "Bot"}});
        let main_only = Filter {
            path: "ref".into(),
            test: Test::Equals("refs/heads/main".into()),
        };
        let humans = Filter {
            path: "sender.type".into(),
            test: Test::OneOf(vec!["User".into()]),
        };
        let has_commit = Filter {
            path: "commits.0.id".into(),
            test: Test::Exists,
        };
        assert!(keep(&[main_only.clone(), has_commit.clone()], &push));
        assert!(!keep(&[main_only.clone(), humans], &push));
        assert!(!keep(
            &[Filter {
                path: "missing.path".into(),
                test: Test::Exists
            }],
            &push
        ));
        assert!(keep(&[], &push));
        // The stored form people write.
        let parsed: Filter =
            serde_json::from_value(json!({"path": "ref", "op": "contains", "value": "main"}))
                .unwrap();
        assert_eq!(
            parsed,
            Filter {
                path: "ref".into(),
                test: Test::Contains("main".into())
            }
        );
        assert!(parsed.passes(&push));
    }

    #[test]
    fn an_unpaired_sender_gets_a_code_and_only_the_users_ok_pairs_them() {
        let mut trust = DmTrust::default();
        let Inbound::Pair { code, fresh: true } =
            trust.inbound(ChannelKind::Telegram, "1001", "user", NOW)
        else {
            panic!("a new sender gets a code");
        };
        assert!(!trust.pending[0].id.is_empty());
        assert!(!trust.pending[0].notified);
        assert_eq!(
            trust.inbound(ChannelKind::Telegram, "1001", "user", NOW + 1),
            Inbound::Pair {
                code: code.clone(),
                fresh: false
            }
        );
        // The same id on another channel is someone else.
        assert!(!trust.is_paired(ChannelKind::Discord, "1001"));
        assert_eq!(
            trust.approve("ZZZ-ZZZ", NOW + 2),
            Err("That code doesn't match anyone waiting. Codes last an hour.".into())
        );
        let paired = trust
            .approve(&code.to_lowercase().replace('-', " "), NOW + 3)
            .unwrap();
        assert_eq!(
            (paired.channel, paired.sender.as_str()),
            (ChannelKind::Telegram, "1001")
        );
        assert_eq!(
            trust.inbound(ChannelKind::Telegram, "1001", "user", NOW + 4),
            Inbound::Trusted
        );
        assert!(trust.pending.is_empty());
        assert!(trust.revoke(ChannelKind::Telegram, "1001"));
        assert!(!trust.is_paired(ChannelKind::Telegram, "1001"));
    }

    #[test]
    fn approve_and_reject_pending_use_request_id_without_wrong_codes() {
        let mut trust = DmTrust::default();
        trust.inbound(ChannelKind::Telegram, "1", "@one", NOW);
        trust.inbound(ChannelKind::Discord, "2", "@two", NOW);
        let first = trust.pending[0].id.clone();
        let second = trust.pending[1].id.clone();
        assert_ne!(first, second);

        assert_eq!(
            trust.approve_pending("missing", NOW).unwrap_err(),
            "This pairing request expired. Ask the sender to message again."
        );
        assert_eq!(trust.wrong, 0);
        assert_eq!(trust.pending.len(), 2);

        let ignored = trust.reject_pending(&first, NOW).unwrap();
        assert_eq!(ignored.sender, "1");
        assert!(!trust.is_paired(ChannelKind::Telegram, "1"));
        assert_eq!(trust.pending.len(), 1);
        assert_eq!(trust.wrong, 0);

        let paired = trust.approve_pending(&second, NOW).unwrap();
        assert_eq!(
            (paired.channel, paired.sender.as_str()),
            (ChannelKind::Discord, "2")
        );
        assert!(trust.is_paired(ChannelKind::Discord, "2"));
        assert!(trust.pending.is_empty());
        assert_eq!(trust.wrong, 0);

        // Expired or already used ids never pair someone else.
        trust.inbound(ChannelKind::Slack, "3", "@three", NOW);
        let id = trust.pending[0].id.clone();
        trust.pending[0].expires_ms = NOW;
        assert_eq!(
            trust.approve_pending(&id, NOW + 1).unwrap_err(),
            "This pairing request expired. Ask the sender to message again."
        );
        assert!(!trust.is_paired(ChannelKind::Slack, "3"));
        assert_eq!(trust.wrong, 0);
    }

    #[test]
    fn old_trust_json_without_ids_loads_and_gets_ids_once() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-trust-ids-{}-{}",
            std::process::id(),
            NOW
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("channels")).unwrap();
        std::fs::write(
            DmTrust::path(&dir),
            r#"{
  "paired": {},
  "pending": [{
    "channel": "telegram",
    "sender": "42",
    "label": "@old",
    "code": "ABCD-EFGH",
    "expiresMs": 9999999999999
  }],
  "wrong": 0,
  "startLinks": []
}"#,
        )
        .unwrap();
        let mut trust = DmTrust::load(&dir);
        assert_eq!(trust.pending[0].id, "");
        assert!(!trust.pending[0].notified);
        assert!(trust.ensure_request_ids());
        assert_eq!(trust.pending[0].id.len(), REQUEST_ID_LEN);
        trust.save(&dir).unwrap();
        let mut again = DmTrust::load_ensured(&dir);
        assert_eq!(again.pending[0].id, trust.pending[0].id);
        assert_eq!(again.mark_notified(&[again.pending[0].id.clone()], NOW), 1);
        assert!(again.pending[0].notified);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codes_expire_waiting_senders_are_capped_and_guessing_burns_them() {
        let mut trust = DmTrust::default();
        for id in ["1", "2", "3"] {
            assert!(matches!(
                trust.inbound(ChannelKind::Discord, id, "", NOW),
                Inbound::Pair { fresh: true, .. }
            ));
        }
        assert_eq!(
            trust.inbound(ChannelKind::Discord, "4", "", NOW),
            Inbound::Busy
        );
        // Another channel has its own room.
        assert!(matches!(
            trust.inbound(ChannelKind::Telegram, "4", "", NOW),
            Inbound::Pair { .. }
        ));
        // An hour on, the old codes are gone and a new sender gets in.
        let later = NOW + PAIR_CODE_TTL_MS;
        assert!(matches!(
            trust.inbound(ChannelKind::Discord, "4", "", later),
            Inbound::Pair { fresh: true, .. }
        ));
        assert_eq!(trust.pending.len(), 1);
        for _ in 0..MAX_WRONG - 1 {
            assert!(trust.approve("AAA-AAA", later).is_err());
        }
        assert_eq!(
            trust.approve("AAA-AAA", later),
            Err("Too many wrong codes, so every waiting code was dropped. Ask the sender to message again.".into())
        );
        assert!(trust.pending.is_empty());
    }

    #[test]
    fn a_webhook_is_checked_filtered_and_queued_without_any_model() {
        let dir = std::env::temp_dir().join(format!("grokhub-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hooks = vec![
            Webhook {
                name: "deploys".into(),
                secret: String::from_utf8(SECRET.to_vec()).unwrap(),
                filters: vec![Filter {
                    path: "status".into(),
                    test: Test::Equals("failed".into()),
                }],
                enabled: true,
            },
            Webhook {
                name: "old".into(),
                secret: String::from_utf8(SECRET.to_vec()).unwrap(),
                filters: vec![],
                enabled: false,
            },
        ];
        std::fs::create_dir_all(dir.join("channels")).unwrap();
        std::fs::write(webhooks_path(&dir), serde_json::to_string(&hooks).unwrap()).unwrap();
        let ts = "1763550000";
        let failed = br#"{"status":"failed","app":"my-app"}"#;
        let passed = br#"{"status":"passed","app":"my-app"}"#;

        let Received::Queued(saved) = receive(&dir, "deploys", &sign(ts, failed), ts, failed, NOW)
        else {
            panic!("a signed failure is queued");
        };
        assert_eq!(saved.parent(), Some(inbox_dir(&dir).as_path()));
        let record: Value =
            serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
        assert_eq!(
            record,
            json!({"channel": "webhook", "hook": "deploys", "receivedMs": NOW, "body": {"status": "failed", "app": "my-app"}})
        );
        assert_eq!(
            receive(&dir, "deploys", &sign(ts, passed), ts, passed, NOW),
            Received::Filtered
        );
        assert_eq!(
            receive(&dir, "deploys", &sign(ts, passed), ts, failed, NOW),
            Received::Refused("the webhook signature doesn't match".into())
        );
        assert_eq!(
            receive(&dir, "old", &sign(ts, failed), ts, failed, NOW),
            Received::Unknown
        );
        assert_eq!(
            receive(&dir, "../trust", &sign(ts, failed), ts, failed, NOW),
            Received::Unknown
        );
        assert_eq!(
            receive(&dir, "nobody", &sign(ts, failed), ts, failed, NOW).status(),
            404
        );
        let big = vec![b' '; WEBHOOK_MAX_BODY + 1];
        assert_eq!(
            receive(&dir, "deploys", &sign(ts, &big), ts, &big, NOW),
            Received::TooBig
        );
        let text = b"not json";
        assert_eq!(
            receive(&dir, "deploys", &sign(ts, text), ts, text, NOW),
            Received::Refused("the webhook body isn't JSON".into())
        );
        assert_eq!(std::fs::read_dir(inbox_dir(&dir)).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_trust_store_round_trips() {
        let dir = std::env::temp_dir().join(format!("grokhub-dmtrust-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(DmTrust::load(&dir), DmTrust::default());
        let mut trust = DmTrust::default();
        trust
            .paired
            .entry(ChannelKind::Discord)
            .or_default()
            .insert("42".into());
        trust.save(&dir).unwrap();
        assert_eq!(DmTrust::load(&dir), trust);
        let text = std::fs::read_to_string(DmTrust::path(&dir)).unwrap();
        assert!(text.contains("\"discord\""), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_paired_message_is_queued_beside_the_webhooks() {
        let dir = std::env::temp_dir().join(format!("grokhub-queue-msg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let msg = Forwarded {
            channel: ChannelKind::Telegram,
            sender: "777",
            label: "@user",
            reply_to: "5001",
            text: "hi there",
        };
        let path = queue_message(&dir, &msg, NOW).unwrap();
        assert_eq!(path.parent().unwrap(), inbox_dir(&dir));
        let name = path.file_name().unwrap().to_str().unwrap().to_string();
        assert!(name.starts_with(&format!("{NOW}-telegram-")), "{name}");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            saved,
            json!({
                "channel": "telegram",
                "sender": "777",
                "label": "@user",
                "replyTo": "5001",
                "text": "hi there",
                "receivedMs": NOW,
            })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn webhooks_are_added_with_a_private_secret_and_removed() {
        let dir = std::env::temp_dir().join(format!("grokhub-hooks-add-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hook = add_webhook(&dir, " Deploys ").unwrap();
        assert_eq!(hook.name, "deploys");
        assert_eq!(hook.secret.len(), 64);
        assert!(hook.secret.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(load_webhooks(&dir), vec![hook.clone()]);
        assert_eq!(
            add_webhook(&dir, "deploys").unwrap_err(),
            "There's already a webhook named deploys."
        );
        assert_eq!(
            add_webhook(&dir, "no spaces please").unwrap_err(),
            "A webhook name is 1 to 40 of a-z, 0-9 and -."
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(webhooks_path(&dir))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // A request signed with the new secret is taken.
        let body = br#"{"ok":true}"#;
        let ts = (NOW / 1000).to_string();
        let mut signed = format!("{ts}.").into_bytes();
        signed.extend_from_slice(body);
        let sig = format!(
            "sha256={}",
            hex::encode(hmac_sha256(hook.secret.as_bytes(), &signed))
        );
        assert!(matches!(
            receive(&dir, "deploys", &sig, &ts, body, NOW),
            Received::Queued(_)
        ));
        assert!(remove_webhook(&dir, "deploys").unwrap());
        assert!(!remove_webhook(&dir, "deploys").unwrap());
        assert_eq!(
            receive(&dir, "deploys", &sig, &ts, body, NOW),
            Received::Unknown
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_alerts_only_dispatch_to_paired_telegram_or_signal_self_dms() {
        let mut trust = DmTrust::default();
        trust.pair(ChannelKind::Telegram, "tg-self");
        trust.pair(ChannelKind::Signal, "+15550000001");
        trust.pair(ChannelKind::Discord, "disc-1");
        let reach = vec![
            (ChannelKind::Telegram, "tg-self".into(), "777".into()),
            (
                ChannelKind::Signal,
                "+15550000001".into(),
                "+15550000001".into(),
            ),
            (ChannelKind::Telegram, "tg-unpaired".into(), "999".into()),
            (ChannelKind::Discord, "disc-1".into(), "chan-1".into()),
        ];

        let alert = AlertMessage {
            id: "perm:chat-1:c1".into(),
            kind: AlertKind::NeedsYou,
            title: "Run shell command".into(),
            body: "git status".into(),
        };
        let mut delivered: Vec<(ChannelKind, String, String)> = Vec::new();
        let sent = dispatch_private_alerts(&trust, &reach, &alert, |target, text| {
            delivered.push((target.channel, target.to.clone(), text.to_string()));
            Ok(())
        });

        assert_eq!(sent, 2);
        assert_eq!(delivered.len(), 2);
        assert_eq!(delivered[0].0, ChannelKind::Telegram);
        assert_eq!(delivered[0].1, "777");
        assert!(delivered[0].2.contains("Needs you: Run shell command"));
        assert!(delivered[0].2.contains("git status"));
        assert_eq!(delivered[1].0, ChannelKind::Signal);
        assert_eq!(delivered[1].1, "+15550000001");

        let done_alert = AlertMessage {
            id: "done:chat-1:1".into(),
            kind: AlertKind::RunDone,
            title: "Daily summary".into(),
            body: "All checks passed.".into(),
        };
        let done_text = format_self_dm_alert(&done_alert);
        assert!(done_text.contains("Finished: Daily summary"));
        assert!(done_text.contains("All checks passed."));
    }
}
