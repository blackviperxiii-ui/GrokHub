//! Connectors → Phone and chat apps (messaging channels, part 6): connect a
//! Telegram, Discord or Slack bot, the person's own Signal account (its
//! Note to Self only) or their own mailbox (only senders they allow),
//! approve the pairing codes strangers were sent,
//! unpair senders, show a QR that pairs a phone in one scan (Telegram), and
//! add or remove signed webhooks. Each connected bot has one background worker; its
//! token stays in the OS keychain, and what paired senders write is queued
//! in `channels/inbox/`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nyx_agent::channels_email::EmailLink;
use nyx_agent::channels_net::{
    self, DiscordLink, SignalLink, SlackLink, TelegramLink, POLL_WAIT_S, TELEGRAM_TOKEN_REFUSED,
};
use nyx_agent::harness::DataClass;
use nyx_agent::keyring_blob::Backend;
use nyx_core::msg_channels::{self, ChannelKind, DmTrust};
use nyx_core::{msg_discord, msg_email, msg_signal, msg_split, msg_telegram};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelView {
    pub kind: ChannelKind,
    /// What the page calls it, and what its setup box asks for.
    pub name: &'static str,
    pub setup_label: &'static str,
    pub setup_hint: &'static str,
    /// It can be connected in this build; the others show as coming next.
    pub live: bool,
    /// A token is saved.
    pub connected: bool,
    /// Its worker is listening now.
    pub running: bool,
    /// Why it stopped or what failed last.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingView {
    /// Stable request id for one-tap Pair / Ignore. Never a pairing code.
    pub id: String,
    pub channel: ChannelKind,
    /// `@username` or the name the sender shows.
    pub label: String,
    pub expires_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedView {
    pub channel: ChannelKind,
    pub sender: String,
    /// The user turned approval asks on for this sender.
    pub asks: bool,
    /// They have written to the bot, so asks have a chat to go to.
    pub reachable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelsView {
    pub channels: Vec<ChannelView>,
    pub pending: Vec<PendingView>,
    pub paired: Vec<PairedView>,
    pub webhooks: Vec<WebhookView>,
    /// The newest answered messages and webhooks.
    pub recent: Vec<RecentView>,
    /// A webhook's secret, only in the answer that made it.
    pub new_secret: Option<String>,
    /// What the last step did, for the page's status line.
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentView {
    /// "Telegram", "Discord" or "Webhook".
    pub source: String,
    /// The sender's label or the webhook's name.
    pub from: String,
    /// What they wrote; empty for a webhook.
    pub text: String,
    pub answer: String,
    pub problem: Option<String>,
    pub done_ms: u64,
}

/// Desktop Home reads only the bounded local pairing and finished-message data.
pub fn home_phone_summary(config_dir: &Path) -> Option<msg_channels::PairedMessageSummary> {
    let trust = DmTrust::load(config_dir);
    if !trust.paired.values().any(|senders| !senders.is_empty()) {
        return None;
    }
    msg_channels::paired_message_summary(
        &trust,
        crate::channel_inbox::recent(config_dir, crate::channel_inbox::DONE_KEPT),
    )
}

/// How many answered records the page lists.
const RECENT_SHOWN: usize = 10;

fn recent(config_dir: &Path) -> Vec<RecentView> {
    crate::channel_inbox::recent(config_dir, RECENT_SHOWN)
        .into_iter()
        .map(|r| {
            let field = |k: &str| {
                r.get(k)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            let channel = field("channel");
            let source = match ChannelKind::from_key(&channel) {
                Some(kind) => kind.name(),
                None if channel == "webhook" => "Webhook",
                None => "Unknown",
            };
            RecentView {
                source: source.into(),
                from: if source == "Webhook" {
                    field("hook")
                } else {
                    field("label")
                },
                text: field("text"),
                answer: field("answer").trim().to_string(),
                problem: r
                    .get("problem")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                done_ms: r.get("doneMs").and_then(|v| v.as_u64()).unwrap_or(0),
            }
        })
        .collect()
}

fn ensure_paired(config_dir: &Path, to: &crate::channel_inbox::ReplyTo) -> Result<(), String> {
    if !DmTrust::load(config_dir).is_paired(to.channel, &to.sender) {
        return Err("The sender was unpaired, so the answer wasn't sent.".into());
    }
    Ok(())
}

/// Send an answer back to a paired chat with the bot's saved token, only
/// while the sender is still paired. Long Telegram and Discord answers are
/// split into ordered numbered parts and pairing is re-checked before each
/// part. The text is chat the assistant wrote.
pub fn send_answer(
    config_dir: &Path,
    store: &dyn Backend,
    to: &crate::channel_inbox::ReplyTo,
    text: &str,
) -> Result<(), String> {
    send_answer_with(
        config_dir,
        store,
        to,
        text,
        TelegramLink::new,
        DiscordLink::new,
    )
}

fn send_answer_with<FT, FD>(
    config_dir: &Path,
    store: &dyn Backend,
    to: &crate::channel_inbox::ReplyTo,
    text: &str,
    make_telegram: FT,
    make_discord: FD,
) -> Result<(), String>
where
    FT: FnOnce(&str) -> Result<TelegramLink, String>,
    FD: FnOnce(&str) -> Result<DiscordLink, String>,
{
    ensure_paired(config_dir, to)?;
    let token = channels_net::load_token(store, to.channel)?
        .ok_or_else(|| format!("{} isn't connected any more.", name(to.channel)))?;
    let stop_generation = stop_gen(to.channel);
    let start_gen = stop_generation.load(Ordering::SeqCst);
    let worker_stop = workers().get(&to.channel).map(|w| Arc::clone(&w.stop));
    let stopped = || {
        stop_generation.load(Ordering::SeqCst) != start_gen
            || worker_stop
                .as_ref()
                .is_some_and(|s| s.load(Ordering::SeqCst))
    };
    match to.channel {
        ChannelKind::Telegram => {
            let chat: i64 = to
                .to
                .parse()
                .map_err(|_| "That isn't a Telegram chat id.".to_string())?;
            let link = make_telegram(&token)?;
            let parts = msg_split::split_message(text, msg_telegram::MAX_TEXT);
            for part in &parts {
                ensure_paired(config_dir, to)?;
                link.send_until(config_dir, chat, part, &[DataClass::Chat], &stopped)?;
            }
            Ok(())
        }
        ChannelKind::Discord => {
            let link = make_discord(&token)?;
            let parts = msg_split::split_message(text, msg_discord::MAX_CONTENT);
            for part in &parts {
                ensure_paired(config_dir, to)?;
                link.send_until(config_dir, &to.to, part, &[DataClass::Chat], &stopped)?;
            }
            Ok(())
        }
        ChannelKind::Slack => {
            SlackLink::new(&token)?.send(config_dir, &to.to, text, &[DataClass::Chat])
        }
        ChannelKind::Signal => {
            SignalLink::new(&token)?.send(config_dir, &to.to, text, &[DataClass::Chat])
        }
        // `to.to` is the thread the message kept: its id, references and subject.
        ChannelKind::Email => {
            EmailLink::new(&token)?.send(config_dir, &to.sender, &to.to, text, &[DataClass::Chat])
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookView {
    pub name: String,
    pub enabled: bool,
    pub filters: usize,
    /// Where the sender posts, on the hub this computer shares.
    pub path: String,
}

const KINDS: [ChannelKind; 5] = ChannelKind::ALL;

fn name(kind: ChannelKind) -> &'static str {
    kind.name()
}

struct Worker {
    stop: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    problem: Arc<Mutex<Option<String>>>,
    thread: JoinHandle<()>,
}

static WORKERS: Mutex<BTreeMap<ChannelKind, Worker>> = Mutex::new(BTreeMap::new());

/// Workers asked to stop whose thread may still be finishing a long poll.
static STOPPING: Mutex<BTreeMap<ChannelKind, JoinHandle<()>>> = Mutex::new(BTreeMap::new());

/// How long a new worker waits for the one it replaces: a long poll's wait
/// and a little more for the reply.
const STOP_WAIT: Duration = Duration::from_secs(POLL_WAIT_S + 10);

fn workers() -> std::sync::MutexGuard<'static, BTreeMap<ChannelKind, Worker>> {
    WORKERS.lock().unwrap_or_else(|e| e.into_inner())
}

fn stop_gen(kind: ChannelKind) -> Arc<AtomicU64> {
    static STOP_GEN: std::sync::OnceLock<Mutex<BTreeMap<ChannelKind, Arc<AtomicU64>>>> =
        std::sync::OnceLock::new();
    let mut map = STOP_GEN
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        map.entry(kind)
            .or_insert_with(|| Arc::new(AtomicU64::new(0))),
    )
}

fn stopping() -> std::sync::MutexGuard<'static, BTreeMap<ChannelKind, JoinHandle<()>>> {
    STOPPING.lock().unwrap_or_else(|e| e.into_inner())
}

/// The page as it is now. `store` says which bots have a token.
pub fn view(config_dir: &Path, store: &dyn Backend, status: Option<String>) -> ChannelsView {
    let worker_states: Vec<_> = {
        let running = workers();
        KINDS
            .iter()
            .map(|&kind| {
                let worker = running.get(&kind);
                (
                    kind,
                    worker.is_some_and(|w| w.running.load(Ordering::SeqCst)),
                    worker
                        .and_then(|w| w.problem.lock().unwrap_or_else(|e| e.into_inner()).clone()),
                )
            })
            .collect()
    };
    let channels = worker_states
        .into_iter()
        .map(|(kind, running, problem)| {
            let spec = kind.spec();
            ChannelView {
                kind,
                name: spec.name,
                setup_label: spec.setup_label,
                setup_hint: spec.setup_hint,
                live: spec.live,
                connected: matches!(channels_net::load_token(store, kind), Ok(Some(_))),
                running,
                problem,
            }
        })
        .collect();
    let trust = {
        let _guard = msg_channels::trust_lock();
        DmTrust::load_ensured(config_dir)
    };
    let now = nyx_core::now_ms();
    let pending = trust
        .live_pending(now)
        .into_iter()
        .map(|p| PendingView {
            id: p.id.clone(),
            channel: p.channel,
            label: p.label.clone(),
            expires_ms: p.expires_ms,
        })
        .collect();
    let paired = trust
        .paired
        .iter()
        .flat_map(|(&channel, senders)| {
            senders.iter().map(move |sender| PairedView {
                channel,
                sender: sender.clone(),
                asks: crate::channel_asks::is_approver(config_dir, channel, sender),
                reachable: crate::channel_asks::reachable(config_dir, channel, sender),
            })
        })
        .collect();
    let webhooks = msg_channels::load_webhooks(config_dir)
        .into_iter()
        .map(|h| WebhookView {
            path: format!("/v1/hook/{}", h.name),
            name: h.name,
            enabled: h.enabled,
            filters: h.filters.len(),
        })
        .collect();
    ChannelsView {
        channels,
        pending,
        paired,
        webhooks,
        recent: recent(config_dir),
        new_secret: None,
        status,
    }
}

/// A webhook with a fresh secret, shown this once.
pub fn add_webhook(
    config_dir: &Path,
    store: &dyn Backend,
    name: &str,
) -> Result<ChannelsView, String> {
    let hook = msg_channels::add_webhook(config_dir, name)?;
    let mut next = view(
        config_dir,
        store,
        Some(format!(
            "Added {}. Copy the secret now: it isn't shown again.",
            hook.name
        )),
    );
    next.new_secret = Some(hook.secret);
    Ok(next)
}

pub fn remove_webhook(
    config_dir: &Path,
    store: &dyn Backend,
    name: &str,
) -> Result<ChannelsView, String> {
    if !msg_channels::remove_webhook(config_dir, name)? {
        return Err(format!("There's no webhook named {name}."));
    }
    Ok(view(
        config_dir,
        store,
        Some(format!("Removed {name}. Its secret no longer works.")),
    ))
}

/// Waits `total` in short steps, so a stop is noticed soon.
fn nap(stop: &AtomicBool, total: Duration) {
    let until = Instant::now() + total;
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let now = Instant::now();
        if now >= until {
            return;
        }
        std::thread::sleep((until - now).min(Duration::from_millis(200)));
    }
}

/// Telegram's loop: long polls back to back, waiting longer after each
/// failure (and at least `retry_after` on 429); a refused token ends it.
fn telegram_loop_with<F>(
    config_dir: &Path,
    mut link: TelegramLink,
    wait_s: u64,
    stop: &AtomicBool,
    problem: &Mutex<Option<String>>,
    mut sleep: F,
) where
    F: FnMut(&AtomicBool, Duration),
{
    let mut backoff = Duration::from_secs(1);
    while !stop.load(Ordering::SeqCst) {
        let stopped = || stop.load(Ordering::SeqCst);
        match link.poll_until(config_dir, wait_s, nyx_core::now_ms(), &stopped) {
            Ok(polled) => {
                *problem.lock().unwrap_or_else(|e| e.into_inner()) = polled.unsent.last().cloned();
                backoff = Duration::from_secs(1);
            }
            Err(why) => {
                let fatal = why == TELEGRAM_TOKEN_REFUSED;
                *problem.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
                if fatal {
                    return;
                }
                let wait = backoff.max(link.retry_after().unwrap_or(Duration::ZERO));
                sleep(stop, wait);
                backoff = (backoff * 2).min(Duration::from_secs(60));
            }
        }
    }
}

/// Telegram's loop: long polls back to back, waiting longer after each
/// failure; a refused token ends it.
fn telegram_loop(
    config_dir: &Path,
    link: TelegramLink,
    stop: &AtomicBool,
    problem: &Mutex<Option<String>>,
) {
    telegram_loop_with(config_dir, link, POLL_WAIT_S, stop, problem, nap);
}

fn kind_lock(kind: ChannelKind) -> Arc<Mutex<()>> {
    static LOCKS: std::sync::OnceLock<Mutex<BTreeMap<ChannelKind, Arc<Mutex<()>>>>> =
        std::sync::OnceLock::new();
    let mut map = LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    Arc::clone(map.entry(kind).or_insert_with(|| Arc::new(Mutex::new(()))))
}

/// Start `kind`'s worker with `token`, after any running one stops. Called
/// off the main thread: it can wait out a long poll in flight.
fn start(config_dir: &Path, kind: ChannelKind, token: &str) -> Result<(), String> {
    let op = kind_lock(kind);
    let _guard = op.lock().unwrap_or_else(|e| e.into_inner());
    stop_unlocked(kind);
    let before = stopping().remove(&kind);
    if let Some(before) = before {
        if !wait_out(before, STOP_WAIT) {
            eprintln!(
                "channels: the last {} worker is still busy; starting anyway",
                name(kind)
            );
        }
    }
    let stop_flag = Arc::new(AtomicBool::new(false));
    let running = Arc::new(AtomicBool::new(true));
    let problem = Arc::new(Mutex::new(None));
    let dir: PathBuf = config_dir.to_path_buf();
    let (s, r, p) = (stop_flag.clone(), running.clone(), problem.clone());
    let thread = match kind {
        ChannelKind::Telegram => {
            let link = TelegramLink::new(token)?;
            std::thread::Builder::new()
                .name("channel-telegram".into())
                .spawn(move || {
                    telegram_loop(&dir, link, &s, &p);
                    r.store(false, Ordering::SeqCst);
                })
                .map_err(|e| e.to_string())?
        }
        ChannelKind::Discord => {
            let mut link = DiscordLink::new(token)?;
            std::thread::Builder::new()
                .name("channel-discord".into())
                .spawn(move || {
                    if let Err(why) = link.run(&dir, &|| s.load(Ordering::SeqCst)) {
                        *p.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
                    }
                    r.store(false, Ordering::SeqCst);
                })
                .map_err(|e| e.to_string())?
        }
        ChannelKind::Slack => {
            let mut link = SlackLink::new(token)?;
            std::thread::Builder::new()
                .name("channel-slack".into())
                .spawn(move || {
                    if let Err(why) = link.run(&dir, &|| s.load(Ordering::SeqCst)) {
                        *p.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
                    }
                    r.store(false, Ordering::SeqCst);
                })
                .map_err(|e| e.to_string())?
        }
        ChannelKind::Signal => {
            let mut link = SignalLink::new(token)?;
            std::thread::Builder::new()
                .name("channel-signal".into())
                .spawn(move || {
                    let report = |why: Option<&str>| {
                        *p.lock().unwrap_or_else(|e| e.into_inner()) = why.map(str::to_string);
                    };
                    if let Err(why) = link.run(&dir, &|| s.load(Ordering::SeqCst), &report) {
                        report(Some(&why));
                    }
                    r.store(false, Ordering::SeqCst);
                })
                .map_err(|e| e.to_string())?
        }
        ChannelKind::Email => {
            let link = EmailLink::new(token)?;
            std::thread::Builder::new()
                .name("channel-email".into())
                .spawn(move || {
                    let report = |why: Option<&str>| {
                        *p.lock().unwrap_or_else(|e| e.into_inner()) = why.map(str::to_string);
                    };
                    if let Err(why) = link.run(&dir, &|| s.load(Ordering::SeqCst), &report) {
                        report(Some(&why));
                    }
                    r.store(false, Ordering::SeqCst);
                })
                .map_err(|e| e.to_string())?
        }
    };
    workers().insert(
        kind,
        Worker {
            stop: stop_flag,
            running,
            problem,
            thread,
        },
    );
    Ok(())
}

/// Ask `kind`'s worker to stop. A long poll in flight ends on its own; the
/// next [`start`] waits for it.
fn stop(kind: ChannelKind) {
    let op = kind_lock(kind);
    let _guard = op.lock().unwrap_or_else(|e| e.into_inner());
    stop_unlocked(kind);
}

fn stop_unlocked(kind: ChannelKind) {
    stop_gen(kind).fetch_add(1, Ordering::SeqCst);
    let Some(worker) = workers().remove(&kind) else {
        return;
    };
    worker.stop.store(true, Ordering::SeqCst);
    stopping().insert(kind, worker.thread);
}

/// Waits up to `limit` for a stopped worker's thread to end, so two pollers
/// never read one bot at once (Telegram answers a second long poll with a
/// conflict). False when it is still going; it then ends on its own.
fn wait_out(thread: JoinHandle<()>, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    while !thread.is_finished() {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = thread.join();
    true
}

/// A quit step: every worker is asked to stop.
pub fn stop_all() {
    for kind in KINDS {
        stop(kind);
    }
}

/// At launch: start a worker for each bot with a saved token.
pub fn start_saved(config_dir: &Path, store: &dyn Backend) {
    for kind in KINDS {
        if let Ok(Some(token)) = channels_net::load_token(store, kind) {
            let _ = start(config_dir, kind, &token);
        }
    }
}

/// Check `token` with the service, save it, and start listening.
pub fn connect(
    config_dir: &Path,
    store: &dyn Backend,
    kind: ChannelKind,
    token: &str,
) -> Result<ChannelsView, String> {
    let token = token.trim();
    let bot = match kind {
        ChannelKind::Telegram => TelegramLink::new(token)?.check(config_dir)?,
        ChannelKind::Discord => DiscordLink::new(token)?.check(config_dir)?,
        ChannelKind::Slack => SlackLink::new(token)?.check(config_dir)?,
        ChannelKind::Signal => {
            let link = SignalLink::new(token)?;
            let account = link.check(config_dir)?;
            pair_owner(config_dir, &account)?;
            let saved = link.config().saved();
            channels_net::save_token(store, kind, &saved)?;
            start(config_dir, kind, &saved)?;
            return Ok(view(
                config_dir,
                store,
                Some(format!(
                    "Connected Signal as {account}. Only your Note to Self is read, and answers go back there."
                )),
            ));
        }
        ChannelKind::Email => {
            let link = EmailLink::new(token)?;
            let address = link.check(config_dir)?;
            let saved = link.saved();
            channels_net::save_token(store, kind, &saved)?;
            start(config_dir, kind, &saved)?;
            return Ok(view(
                config_dir,
                store,
                Some(format!(
                    "Connected {address}. Mail is read from now on, only from senders you allow, and only when your mail server vouches for them."
                )),
            ));
        }
    };
    channels_net::save_token(store, kind, token)?;
    start(config_dir, kind, token)?;
    Ok(view(
        config_dir,
        store,
        Some(format!(
            "Connected {} as {bot}. Strangers who message it get a pairing code.",
            name(kind)
        )),
    ))
}

/// Signal reads only the person's own Note to Self, so their number is
/// paired with no code: there is nobody else to approve.
fn pair_owner(config_dir: &Path, account: &str) -> Result<(), String> {
    let _guard = msg_channels::trust_lock();
    let mut trust = DmTrust::load_ensured(config_dir);
    trust.pair(ChannelKind::Signal, account);
    trust.save(config_dir)
}

/// Stop listening and forget the token. Paired senders stay paired.
pub fn disconnect(
    config_dir: &Path,
    store: &dyn Backend,
    kind: ChannelKind,
) -> Result<ChannelsView, String> {
    stop(kind);
    channels_net::forget_token(store, kind)?;
    Ok(view(
        config_dir,
        store,
        Some(format!("Disconnected {}.", name(kind))),
    ))
}

fn paired_status(pending: &msg_channels::Pending) -> String {
    let who = if pending.label.is_empty() {
        pending.sender.clone()
    } else {
        pending.label.clone()
    };
    format!("Paired {who} on {}.", name(pending.channel))
}

fn emit_pairing_changed(config_dir: &Path) {
    crate::channel_pairing::emit_changed(config_dir);
}

/// Approve the code a stranger was sent: from now on their messages count.
pub fn approve(config_dir: &Path, store: &dyn Backend, code: &str) -> Result<ChannelsView, String> {
    let pending = {
        let _guard = msg_channels::trust_lock();
        let mut trust = DmTrust::load_ensured(config_dir);
        let approved = trust.approve(code, nyx_core::now_ms());
        // A wrong code still counts toward the limit, so save either way.
        trust.save(config_dir)?;
        approved?
    };
    emit_pairing_changed(config_dir);
    Ok(view(config_dir, store, Some(paired_status(&pending))))
}

/// Pair by the stable request id from a notification or inline Pair button.
pub fn approve_pending(
    config_dir: &Path,
    store: &dyn Backend,
    id: &str,
) -> Result<ChannelsView, String> {
    let pending = {
        let _guard = msg_channels::trust_lock();
        let mut trust = DmTrust::load_ensured(config_dir);
        let approved = trust.approve_pending(id, nyx_core::now_ms())?;
        trust.save(config_dir)?;
        approved
    };
    emit_pairing_changed(config_dir);
    Ok(view(config_dir, store, Some(paired_status(&pending))))
}

/// Ignore a pending pairing request by id without pairing the sender.
pub fn ignore_pending(
    config_dir: &Path,
    store: &dyn Backend,
    id: &str,
) -> Result<ChannelsView, String> {
    {
        let _guard = msg_channels::trust_lock();
        let mut trust = DmTrust::load_ensured(config_dir);
        trust.reject_pending(id, nyx_core::now_ms())?;
        trust.save(config_dir)?;
    }
    emit_pairing_changed(config_dir);
    Ok(view(
        config_dir,
        store,
        Some("Ignored that pairing request.".into()),
    ))
}

/// Let mail from `sender` reach the assistant. Email has no pairing code:
/// a stranger is never written to, so the person adds each sender here.
pub fn allow_email_sender(
    config_dir: &Path,
    store: &dyn Backend,
    sender: &str,
) -> Result<ChannelsView, String> {
    let sender = sender.trim().to_ascii_lowercase();
    if !msg_email::valid_address(&sender) {
        return Err("That isn't an email address.".into());
    }
    {
        let _guard = msg_channels::trust_lock();
        let mut trust = DmTrust::load_ensured(config_dir);
        trust.pair(ChannelKind::Email, &sender);
        trust.save(config_dir)?;
    }
    emit_pairing_changed(config_dir);
    Ok(view(
        config_dir,
        store,
        Some(format!(
            "Mail from {sender} now reaches you here when its server vouches for it."
        )),
    ))
}

/// Unpair a sender: their next message gets a new pairing code.
pub fn unpair(
    config_dir: &Path,
    store: &dyn Backend,
    kind: ChannelKind,
    sender: &str,
) -> Result<ChannelsView, String> {
    {
        let _guard = msg_channels::trust_lock();
        let mut trust = DmTrust::load_ensured(config_dir);
        if !trust.revoke(kind, sender) {
            return Err("That sender isn't paired.".into());
        }
        trust.save(config_dir)?;
    }
    crate::channel_asks::set_approver(config_dir, kind, sender, false)?;
    emit_pairing_changed(config_dir);
    Ok(view(
        config_dir,
        store,
        Some(format!("Unpaired {sender} on {}.", name(kind))),
    ))
}

/// A QR that pairs the phone which scans it. Shown only in the desktop app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartQr {
    /// The `t.me` link the QR holds, for a phone that can't scan.
    pub link: String,
    /// The QR as an SVG document.
    pub svg: String,
    pub expires_ms: u64,
}

/// The QR's smallest width in pixels.
const QR_PX: u32 = 240;

/// A fresh Telegram start link as a QR. The bot's name comes from `getMe`,
/// so the token must be saved and still work.
pub fn telegram_qr(config_dir: &Path, store: &dyn Backend) -> Result<StartQr, String> {
    let token = channels_net::load_token(store, ChannelKind::Telegram)?
        .ok_or_else(|| "Connect Telegram first, then show the QR code.".to_string())?;
    let bot = TelegramLink::new(&token)?.check(config_dir)?;
    start_qr(config_dir, &bot, nyx_core::now_ms())
}

/// The link for `bot` is saved before it is shown, so any QR the page shows
/// can pair. Each one replaces the last.
fn start_qr(config_dir: &Path, bot: &str, now_ms: u64) -> Result<StartQr, String> {
    let (link, svg) = {
        let _guard = msg_channels::trust_lock();
        let mut trust = DmTrust::load_ensured(config_dir);
        let secret = trust.issue_start_link(ChannelKind::Telegram, now_ms);
        let link = msg_telegram::start_link_url(bot, &secret)
            .ok_or_else(|| format!("Telegram's bot name {bot} can't make a link."))?;
        let svg = msg_channels::qr_svg(&link, QR_PX)?;
        trust.save(config_dir)?;
        (link, svg)
    };
    emit_pairing_changed(config_dir);
    Ok(StartQr {
        link,
        svg,
        expires_ms: now_ms + msg_channels::START_LINK_TTL_MS,
    })
}

/// The Signal link the page is showing: the account it must end up linked
/// to, and the `sgnl://linkdevice` address in the QR. One at a time.
static SIGNAL_LINKING: Mutex<Option<(msg_signal::Config, String)>> = Mutex::new(None);

/// A QR the Signal app scans to link signal-cli as one more device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkQr {
    /// The QR as an SVG document. The address itself isn't shown.
    pub svg: String,
    /// The number the phone must be signed in to.
    pub account: String,
}

/// Ask the local signal-cli daemon for a device link for `number`'s account
/// and show it as a QR. Desktop only.
pub fn signal_link_start(config_dir: &Path, number: &str) -> Result<LinkQr, String> {
    let config = msg_signal::parse_config(number)?;
    let uri = SignalLink::daemon(&config.daemon)?.start_link(config_dir)?;
    let svg = msg_channels::qr_svg(&uri, QR_PX)?;
    let account = config.account.clone();
    *SIGNAL_LINKING.lock().unwrap_or_else(|e| e.into_inner()) = Some((config, uri));
    Ok(LinkQr { svg, account })
}

/// Wait for the phone to scan the QR, then connect as [`connect`] does. A
/// phone signed in to another number is refused: the QR only links the
/// account the person typed.
pub fn signal_link_finish(config_dir: &Path, store: &dyn Backend) -> Result<ChannelsView, String> {
    let (config, uri) = SIGNAL_LINKING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .ok_or("Show the QR code first, then scan it.")?;
    let device = nyx_core::brand::product_name();
    let linked = SignalLink::daemon(&config.daemon)?.finish_link(config_dir, &uri, device)?;
    check_linked(&config, &linked)?;
    connect(config_dir, store, ChannelKind::Signal, &config.saved())
}

fn check_linked(config: &msg_signal::Config, linked: &str) -> Result<(), String> {
    if linked == config.account {
        Ok(())
    } else {
        Err(format!(
            "That phone is signed in to {linked}, not {}, so Signal wasn't connected. Unlink the new device in that phone's Signal settings.",
            config.account
        ))
    }
}

/// Turn approval asks on or off for one paired sender.
pub fn set_asks(
    config_dir: &Path,
    store: &dyn Backend,
    kind: ChannelKind,
    sender: &str,
    on: bool,
) -> Result<ChannelsView, String> {
    if on && !DmTrust::load(config_dir).is_paired(kind, sender) {
        return Err("That sender isn't paired.".into());
    }
    crate::channel_asks::set_approver(config_dir, kind, sender, on)?;
    let status = if !on {
        format!("{sender} on {} won't get approval asks.", name(kind))
    } else if crate::channel_asks::reachable(config_dir, kind, sender) {
        format!("Approval asks go to {sender} on {} now.", name(kind))
    } else {
        format!(
            "Approval asks for {sender} on {} start once they write to the bot.",
            name(kind)
        )
    };
    Ok(view(config_dir, store, Some(status)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn home_phone_summary_uses_latest_still_paired_message_and_omits_private_data() {
        let mut nonce = [0; 16];
        nyx_core::fill_random(&mut nonce);
        let dir = std::env::temp_dir().join(format!(
            "grokhub-home-phone-{:032x}",
            u128::from_le_bytes(nonce)
        ));
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(home_phone_summary(&dir), None);

        let mut trust = DmTrust::default();
        trust.pair(ChannelKind::Telegram, "paired-telegram");
        trust.save(&dir).unwrap();
        assert_eq!(
            home_phone_summary(&dir),
            Some(msg_channels::PairedMessageSummary {
                app: "Telegram",
                last_done_ms: None,
                problem: false,
            })
        );
        trust.pair(ChannelKind::Discord, "paired-discord");
        trust.save(&dir).unwrap();
        let done = crate::channel_inbox::done_dir(&dir);
        std::fs::create_dir_all(&done).unwrap();
        for (name, kind, sender, done_ms, problem) in [
            ("01", "telegram", "paired-telegram", 100, None),
            (
                "02",
                "discord",
                "paired-discord",
                200,
                Some("delivery error"),
            ),
            ("03", "telegram", "unpaired", 300, None),
            ("04", "webhook", "", 400, None),
        ] {
            let record = serde_json::json!({
                "channel": kind, "sender": sender, "doneMs": done_ms,
                "problem": problem, "text": "private message", "answer": "private answer"
            });
            std::fs::write(done.join(name), record.to_string()).unwrap();
        }
        let summary = home_phone_summary(&dir).unwrap();
        assert_eq!(
            serde_json::to_value(&summary).unwrap(),
            serde_json::json!({"app": "Discord", "lastDoneMs": 200, "problem": true})
        );
        trust.paired.remove(&ChannelKind::Discord);
        trust.save(&dir).unwrap();
        assert_eq!(
            home_phone_summary(&dir),
            Some(msg_channels::PairedMessageSummary {
                app: "Telegram",
                last_done_ms: Some(100),
                problem: false,
            })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stopped_worker_is_waited_out_before_its_replacement() {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicBool::new(false));
        let (s, e) = (stop_flag.clone(), ended.clone());
        let thread = std::thread::spawn(move || {
            while !s.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }
            // The reply to the last long poll still on its way.
            std::thread::sleep(Duration::from_millis(150));
            e.store(true, Ordering::SeqCst);
        });
        workers().insert(
            ChannelKind::Slack,
            Worker {
                stop: stop_flag,
                running: Arc::new(AtomicBool::new(true)),
                problem: Arc::new(Mutex::new(None)),
                thread,
            },
        );
        stop(ChannelKind::Slack);
        assert!(!workers().contains_key(&ChannelKind::Slack));
        assert!(!ended.load(Ordering::SeqCst), "stop alone doesn't wait");
        let before = stopping()
            .remove(&ChannelKind::Slack)
            .expect("kept to wait on");
        assert!(wait_out(before, Duration::from_secs(5)));
        assert!(ended.load(Ordering::SeqCst), "the old worker ended first");

        let stuck = std::thread::spawn(|| std::thread::sleep(Duration::from_millis(400)));
        assert!(
            !wait_out(stuck, Duration::from_millis(50)),
            "a stuck one is left"
        );
    }

    #[derive(Default)]
    struct MemoryStore(Mutex<BTreeMap<String, String>>);

    impl Backend for MemoryStore {
        fn get(&self, account: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(account).cloned())
        }
        fn set(&self, account: &str, value: &str) -> Result<(), String> {
            self.0.lock().unwrap().insert(account.into(), value.into());
            Ok(())
        }
        fn delete(&self, account: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(account);
            Ok(())
        }
    }

    #[test]
    fn a_qr_needs_a_bot_and_its_link_pairs_the_phone_that_opens_it() {
        let dir = std::env::temp_dir().join(format!("grokhub-shell-qr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = MemoryStore::default();
        assert_eq!(
            telegram_qr(&dir, &store).unwrap_err(),
            "Connect Telegram first, then show the QR code."
        );
        let now = 1_763_550_000_000;
        let qr = start_qr(&dir, "@example_bot", now).unwrap();
        assert!(qr.svg.contains("<svg"));
        assert_eq!(qr.expires_ms, now + msg_channels::START_LINK_TTL_MS);
        let secret = qr
            .link
            .strip_prefix("https://t.me/example_bot?start=")
            .unwrap()
            .to_string();
        let mut trust = DmTrust::load(&dir);
        assert!(trust.redeem_start_link(ChannelKind::Telegram, "777", &secret, now + 1));
        assert!(start_qr(&dir, "@no", now).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_code_is_approved_listed_and_unpaired() {
        let dir =
            std::env::temp_dir().join(format!("grokhub-shell-channels-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = MemoryStore::default();
        let now = nyx_core::now_ms();
        let mut trust = DmTrust::default();
        trust.inbound(ChannelKind::Telegram, "777", "@user", now);
        trust.save(&dir).unwrap();
        let code = trust.pending[0].code.clone();

        let before = view(&dir, &store, None);
        let listed: Vec<(&str, bool, bool)> = before
            .channels
            .iter()
            .map(|c| {
                (
                    c.name,
                    c.live,
                    c.connected || c.running || c.problem.is_some(),
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                ("Telegram", true, false),
                ("Discord", true, false),
                ("Slack", true, false),
                ("Signal", true, false),
                ("Email", true, false),
            ]
        );
        assert_eq!(before.channels[0].setup_label, "Telegram bot token");
        assert_eq!(
            before.pending,
            vec![PendingView {
                id: trust.pending[0].id.clone(),
                channel: ChannelKind::Telegram,
                label: "@user".into(),
                expires_ms: trust.pending[0].expires_ms,
            }]
        );
        let json = serde_json::to_value(&before.pending[0]).unwrap();
        assert!(json.get("code").is_none());
        assert!(json.get("id").is_some());

        assert_eq!(
            approve(&dir, &store, "WRONG-1").unwrap_err(),
            "That code doesn't match anyone waiting. Codes last an hour."
        );
        // The wrong try was saved, and a right one clears the count.
        assert_eq!(DmTrust::load(&dir).wrong, 1);
        let approved = approve(&dir, &store, &code).unwrap();
        assert_eq!(
            approved.status.as_deref(),
            Some("Paired @user on Telegram.")
        );
        assert_eq!(approved.pending, vec![]);
        assert_eq!(
            approved.paired,
            vec![PairedView {
                channel: ChannelKind::Telegram,
                sender: "777".into(),
                asks: false,
                reachable: false,
            }]
        );

        let on = set_asks(&dir, &store, ChannelKind::Telegram, "777", true).unwrap();
        assert!(on.paired[0].asks);
        assert_eq!(
            on.status.as_deref(),
            Some("Approval asks for 777 on Telegram start once they write to the bot.")
        );

        let unpaired = unpair(&dir, &store, ChannelKind::Telegram, "777").unwrap();
        assert_eq!(unpaired.paired, vec![]);
        assert!(!crate::channel_asks::is_approver(
            &dir,
            ChannelKind::Telegram,
            "777"
        ));
        assert_eq!(
            set_asks(&dir, &store, ChannelKind::Telegram, "777", true).unwrap_err(),
            "That sender isn't paired."
        );
        assert_eq!(
            unpaired.status.as_deref(),
            Some("Unpaired 777 on Telegram.")
        );
        assert_eq!(
            unpair(&dir, &store, ChannelKind::Telegram, "777").unwrap_err(),
            "That sender isn't paired."
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_signal_link_needs_a_number_first_and_only_links_that_number() {
        let dir = std::env::temp_dir().join(format!("grokhub-shell-signal-{}", std::process::id()));
        let store = MemoryStore::default();
        assert!(signal_link_start(&dir, "not a number")
            .unwrap_err()
            .starts_with("That isn't a phone number."));
        assert_eq!(
            signal_link_finish(&dir, &store).unwrap_err(),
            "Show the QR code first, then scan it."
        );
        let config = msg_signal::parse_config("+15551234567").unwrap();
        assert_eq!(check_linked(&config, "+15551234567"), Ok(()));
        assert!(check_linked(&config, "+15559876543")
            .unwrap_err()
            .starts_with("That phone is signed in to +15559876543, not +15551234567"));
        assert!(store.0.lock().unwrap().is_empty());
    }

    #[test]
    fn a_bad_token_is_refused_before_anything_is_saved() {
        let dir =
            std::env::temp_dir().join(format!("grokhub-shell-channels-bad-{}", std::process::id()));
        let store = MemoryStore::default();
        assert_eq!(
            connect(&dir, &store, ChannelKind::Telegram, "nope").unwrap_err(),
            "That isn't a Telegram bot token."
        );
        assert_eq!(
            connect(&dir, &store, ChannelKind::Discord, "nope").unwrap_err(),
            "That isn't a Discord bot token."
        );
        assert_eq!(
            connect(&dir, &store, ChannelKind::Slack, "nope").unwrap_err(),
            "Those aren't Slack's two tokens."
        );
        assert!(connect(&dir, &store, ChannelKind::Signal, "nope")
            .unwrap_err()
            .starts_with("That isn't a phone number."));
        assert!(connect(
            &dir,
            &store,
            ChannelKind::Signal,
            "+15551234567 http://10.0.0.2:8080"
        )
        .unwrap_err()
        .starts_with("The Signal daemon must run on this computer"));
        assert_eq!(
            connect(&dir, &store, ChannelKind::Email, "anything").unwrap_err(),
            "That isn't an email address."
        );
        assert_eq!(
            connect(&dir, &store, ChannelKind::Email, "me@example.org s3cr3t").unwrap_err(),
            "For this provider, type the address, its IMAP server, its SMTP server and the server name its Authentication-Results header starts with, separated by spaces."
        );
        assert!(store.0.lock().unwrap().is_empty());
        assert!(DmTrust::load(&dir).paired.is_empty());
        assert!(workers().is_empty());
    }

    #[test]
    fn an_email_sender_is_allowed_by_address_and_unpaired_like_any_other() {
        let dir = std::env::temp_dir().join(format!("grokhub-shell-email-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = MemoryStore::default();
        assert_eq!(
            allow_email_sender(&dir, &store, "jane at example.com").unwrap_err(),
            "That isn't an email address."
        );
        assert!(DmTrust::load(&dir).paired.is_empty());
        let shown = allow_email_sender(&dir, &store, " Jane@Example.com ").unwrap();
        assert!(DmTrust::load(&dir).is_paired(ChannelKind::Email, "jane@example.com"));
        assert!(shown
            .paired
            .iter()
            .any(|p| p.channel == ChannelKind::Email && p.sender == "jane@example.com"));
        unpair(&dir, &store, ChannelKind::Email, "jane@example.com").unwrap();
        assert!(!DmTrust::load(&dir).is_paired(ChannelKind::Email, "jane@example.com"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_webhook_secret_is_shown_once() {
        let dir = std::env::temp_dir().join(format!("grokhub-shell-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = MemoryStore::default();
        let added = add_webhook(&dir, &store, "deploys").unwrap();
        let secret = added.new_secret.clone().unwrap();
        assert_eq!(secret.len(), 64);
        assert_eq!(
            added.webhooks,
            vec![WebhookView {
                name: "deploys".into(),
                enabled: true,
                filters: 0,
                path: "/v1/hook/deploys".into(),
            }]
        );
        assert_eq!(
            added.status.as_deref(),
            Some("Added deploys. Copy the secret now: it isn't shown again.")
        );
        let later = view(&dir, &store, None);
        assert!(later.new_secret.is_none());
        assert!(!serde_json::to_string(&later).unwrap().contains(&secret));
        let removed = remove_webhook(&dir, &store, "deploys").unwrap();
        assert_eq!(removed.webhooks, vec![]);
        assert_eq!(
            remove_webhook(&dir, &store, "deploys").unwrap_err(),
            "There's no webhook named deploys."
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_answer_goes_only_to_a_still_paired_sender_with_a_saved_token() {
        let dir = std::env::temp_dir().join(format!("grokhub-shell-answer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = MemoryStore::default();
        let to = crate::channel_inbox::ReplyTo {
            channel: ChannelKind::Telegram,
            sender: "777".into(),
            to: "5001".into(),
        };
        assert_eq!(
            send_answer(&dir, &store, &to, "hi").unwrap_err(),
            "The sender was unpaired, so the answer wasn't sent."
        );
        let mut trust = DmTrust::default();
        trust
            .paired
            .entry(ChannelKind::Telegram)
            .or_default()
            .insert("777".into());
        trust.save(&dir).unwrap();
        assert_eq!(
            send_answer(&dir, &store, &to, "hi").unwrap_err(),
            "Telegram isn't connected any more."
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn answered_records_are_listed_newest_first() {
        let dir = std::env::temp_dir().join(format!("grokhub-shell-recent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let done = crate::channel_inbox::done_dir(&dir);
        std::fs::create_dir_all(&done).unwrap();
        std::fs::write(
            done.join("1-telegram-a.json"),
            serde_json::json!({ "channel": "telegram", "label": "@user", "text": "hi", "answer": " Hello. ", "problem": null, "doneMs": 5 }).to_string(),
        )
        .unwrap();
        std::fs::write(
            done.join("2-deploys-b.json"),
            serde_json::json!({ "channel": "webhook", "hook": "deploys", "answer": "", "problem": "No model is set up.", "doneMs": 6 }).to_string(),
        )
        .unwrap();
        let store = MemoryStore::default();
        assert_eq!(
            view(&dir, &store, None).recent,
            vec![
                RecentView {
                    source: "Webhook".into(),
                    from: "deploys".into(),
                    text: String::new(),
                    answer: String::new(),
                    problem: Some("No model is set up.".into()),
                    done_ms: 6,
                },
                RecentView {
                    source: "Telegram".into(),
                    from: "@user".into(),
                    text: "hi".into(),
                    answer: "Hello.".into(),
                    problem: None,
                    done_ms: 5,
                },
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    const TEST_TG_TOKEN: &str = "123456789:AAabcdefghijklmnopqrstuvwxyz0123456";

    fn read_req_line(stream: &mut std::net::TcpStream) -> String {
        use std::io::{BufRead, BufReader};
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header.trim().is_empty() {
                break;
            }
        }
        line.trim_end().to_string()
    }

    fn fake_tg_server(
        answers: Vec<(u16, serde_json::Value)>,
        stop_after_last: Option<Arc<AtomicBool>>,
    ) -> (String, JoinHandle<Vec<String>>) {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let last_idx = answers.len().saturating_sub(1);
            for (idx, (status, body)) in answers.into_iter().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                seen.push(read_req_line(&mut stream));
                let text = body.to_string();
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
                if idx == last_idx {
                    if let Some(flag) = &stop_after_last {
                        flag.store(true, Ordering::SeqCst);
                    }
                }
            }
            seen
        });
        (base, handle)
    }

    #[test]
    fn telegram_poll_429_waits_retry_after() {
        let dir = std::env::temp_dir().join(format!("grokhub-tg-poll-429-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let stop = Arc::new(AtomicBool::new(false));
        let (base, server) = fake_tg_server(
            vec![
                (
                    429,
                    serde_json::json!({ "ok": false, "error_code": 429, "parameters": { "retry_after": 7 } }),
                ),
                (
                    429,
                    serde_json::json!({ "ok": false, "error_code": 429, "parameters": { "retry_after": 1 } }),
                ),
                (200, serde_json::json!({ "ok": true, "result": [] })),
            ],
            Some(stop.clone()),
        );
        let clock = channels_net::TestClock::new();
        let link = TelegramLink::at_for_test(&base, TEST_TG_TOKEN, Some(clock.clone())).unwrap();
        let problem = Mutex::new(None);
        let mut recorded_waits = Vec::new();
        telegram_loop_with(&dir, link, 0, &stop, &problem, |_stop, wait| {
            recorded_waits.push(wait);
            clock.advance(wait);
        });
        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 3);
        assert!(seen.iter().all(|l| l.contains("/getUpdates?")));
        assert_eq!(
            recorded_waits,
            vec![Duration::from_secs(7), Duration::from_secs(2)]
        );
        assert!(clock.waits().is_empty(), "must not double-wait");
        assert_eq!(*problem.lock().unwrap(), None);

        // 401 stops immediately with TELEGRAM_TOKEN_REFUSED and no sleep.
        let stop = Arc::new(AtomicBool::new(false));
        let (base, server) = fake_tg_server(
            vec![(
                401,
                serde_json::json!({ "ok": false, "error_code": 401, "description": "Unauthorized" }),
            )],
            None,
        );
        let clock = channels_net::TestClock::new();
        let link = TelegramLink::at_for_test(&base, TEST_TG_TOKEN, Some(clock.clone())).unwrap();
        let problem = Mutex::new(None);
        let mut waits = Vec::new();
        telegram_loop_with(&dir, link, 0, &stop, &problem, |_stop, wait| {
            waits.push(wait);
        });
        server.join().unwrap();
        assert!(waits.is_empty());
        assert_eq!(
            problem.lock().unwrap().as_deref(),
            Some(TELEGRAM_TOKEN_REFUSED)
        );

        // 409 keeps the existing conflict message and uses generic backoff.
        let stop = Arc::new(AtomicBool::new(false));
        let (base, server) = fake_tg_server(
            vec![(
                409,
                serde_json::json!({ "ok": false, "error_code": 409, "description": "Conflict" }),
            )],
            Some(stop.clone()),
        );
        let clock = channels_net::TestClock::new();
        let link = TelegramLink::at_for_test(&base, TEST_TG_TOKEN, Some(clock.clone())).unwrap();
        let problem = Mutex::new(None);
        let mut waits = Vec::new();
        telegram_loop_with(&dir, link, 0, &stop, &problem, |_stop, wait| {
            waits.push(wait);
        });
        server.join().unwrap();
        assert!(problem
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|m| m.starts_with("Another program is reading")));
        assert_eq!(waits, vec![Duration::from_secs(1)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn telegram_poll_429_without_retry_after_uses_generic_backoff() {
        let dir =
            std::env::temp_dir().join(format!("grokhub-tg-poll-no-ra-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let stop = Arc::new(AtomicBool::new(false));
        let (base, server) = fake_tg_server(
            vec![
                (429, serde_json::json!({})),
                (200, serde_json::json!({ "ok": true, "result": [] })),
            ],
            Some(stop.clone()),
        );
        let clock = channels_net::TestClock::new();
        let link = TelegramLink::at_for_test(&base, TEST_TG_TOKEN, Some(clock.clone())).unwrap();
        let problem = Mutex::new(None);
        let mut recorded_waits = Vec::new();
        telegram_loop_with(&dir, link, 0, &stop, &problem, |_stop, wait| {
            recorded_waits.push(wait);
            clock.advance(wait);
        });
        assert_eq!(server.join().unwrap().len(), 2);
        assert_eq!(recorded_waits, vec![Duration::from_secs(1)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn telegram_loop_wait_stops_when_disconnected() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("grokhub-tg-loop-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let done = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let done_srv = done.clone();
        let server = std::thread::spawn(move || {
            let mut count = 0usize;
            while !done_srv.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let _ = read_req_line(&mut stream);
                        count += 1;
                        let body = serde_json::json!({
                            "ok": false,
                            "error_code": 429,
                            "parameters": { "retry_after": 5 }
                        })
                        .to_string();
                        write!(
                            stream,
                            "HTTP/1.1 429 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .unwrap();
                        let _ = tx.send(());
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            count
        });
        let stop_flip = stop.clone();
        let flipper = std::thread::spawn(move || {
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            stop_flip.store(true, Ordering::SeqCst);
        });
        let link = TelegramLink::at_for_test(&base, TEST_TG_TOKEN, None).unwrap();
        let problem = Mutex::new(None);
        let started = Instant::now();
        telegram_loop_with(&dir, link, 0, &stop, &problem, nap);
        let elapsed = started.elapsed();
        done.store(true, Ordering::SeqCst);
        flipper.join().unwrap();
        let count = server.join().unwrap();
        assert!(elapsed < Duration::from_secs(1), "elapsed {elapsed:?}");
        assert_eq!(count, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    const TEST_DC_TOKEN: &str = "MTIz.abc_DEF.ghi-jkl";

    fn read_http_json_request(stream: &mut std::net::TcpStream) -> (String, serde_json::Value) {
        use std::io::{BufRead, BufReader, Read};
        let mut reader = BufReader::new(stream);
        let mut req_line = String::new();
        reader.read_line(&mut req_line).unwrap();
        let mut content_len = 0usize;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            if header.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = header.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse().unwrap();
                }
            }
        }
        let mut body_bytes = vec![0u8; content_len];
        reader.read_exact(&mut body_bytes).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        (req_line.trim_end().to_string(), body)
    }

    fn fake_json_server<F>(
        done: Arc<AtomicBool>,
        mut respond: F,
    ) -> (String, JoinHandle<Vec<(String, serde_json::Value)>>)
    where
        F: FnMut(usize, &serde_json::Value) -> (u16, serde_json::Value) + Send + 'static,
    {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while !done.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let (req_line, body) = read_http_json_request(&mut stream);
                        let idx = seen.len();
                        let (status, reply) = respond(idx, &body);
                        seen.push((req_line, body));
                        let text = reply.to_string();
                        write!(
                            stream,
                            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                            text.len()
                        )
                        .unwrap();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            seen
        });
        (base, handle)
    }

    fn temp_channel_dir(tag: &str) -> PathBuf {
        let mut nonce = [0; 8];
        nyx_core::fill_random(&mut nonce);
        let dir = std::env::temp_dir().join(format!(
            "grokhub-split-{tag}-{:016x}",
            u64::from_le_bytes(nonce)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn setup_paired(
        dir: &Path,
        store: &MemoryStore,
        channel: ChannelKind,
        sender: &str,
        token: &str,
    ) {
        let _guard = msg_channels::trust_lock();
        let mut trust = DmTrust::load(dir);
        trust.pair(channel, sender);
        trust.save(dir).unwrap();
        channels_net::save_token(store, channel, token).unwrap();
    }

    fn make_exact_answer(target_chars: usize) -> String {
        let para = "This is a clear reply sentence with spaces and normal words. ";
        let mut out = String::new();
        while out.chars().count() < target_chars {
            out.push_str(para);
            if out.chars().count() % 240 < para.chars().count() {
                out.push_str("\n\n");
            }
        }
        out.chars().take(target_chars).collect()
    }

    fn join_numbered(parts: &[String]) -> String {
        let total = parts.len();
        parts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let prefix = format!("({}/{total}) ", i + 1);
                p.strip_prefix(&prefix)
                    .unwrap_or_else(|| panic!("expected prefix {prefix:?} on {p:?}"))
            })
            .collect()
    }

    #[test]
    fn telegram_9000_char_answer_arrives_as_three_ordered_parts() {
        let dir = temp_channel_dir("tg-9000");
        let store = MemoryStore::default();
        setup_paired(&dir, &store, ChannelKind::Telegram, "777", TEST_TG_TOKEN);
        let answer = make_exact_answer(9000);
        assert_eq!(answer.chars().count(), 9000);

        let done = Arc::new(AtomicBool::new(false));
        let (base, server) = fake_json_server(done.clone(), |idx, _| {
            (
                200,
                serde_json::json!({ "ok": true, "result": { "message_id": idx + 1 } }),
            )
        });
        let to = crate::channel_inbox::ReplyTo {
            channel: ChannelKind::Telegram,
            sender: "777".into(),
            to: "5001".into(),
        };
        let result = send_answer_with(
            &dir,
            &store,
            &to,
            &answer,
            |t| TelegramLink::at_for_test(&base, t, None),
            |t| DiscordLink::at_for_test(&base, t, None),
        );
        done.store(true, Ordering::SeqCst);
        let requests = server.join().unwrap();
        assert_eq!(result, Ok(()));
        assert_eq!(requests.len(), 3, "expected 3 Telegram requests");

        let mut received_texts = Vec::new();
        for (i, (req_line, body)) in requests.iter().enumerate() {
            assert!(
                req_line.starts_with("POST ") && req_line.contains("/sendMessage "),
                "unexpected request line: {req_line}"
            );
            assert_eq!(body["chat_id"], 5001);
            let text = body["text"].as_str().unwrap().to_string();
            assert!(
                text.chars().count() <= msg_telegram::MAX_TEXT,
                "part {} exceeds Telegram limit: {}",
                i + 1,
                text.chars().count()
            );
            assert!(
                text.starts_with(&format!("({}/3) ", i + 1)),
                "part {} missing prefix: {:?}",
                i + 1,
                &text[..text.len().min(20)]
            );
            received_texts.push(text);
        }
        assert_eq!(join_numbered(&received_texts), answer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discord_long_answer_is_split_at_2000() {
        let dir = temp_channel_dir("dc-long");
        let store = MemoryStore::default();
        setup_paired(
            &dir,
            &store,
            ChannelKind::Discord,
            "1300000000000000003",
            TEST_DC_TOKEN,
        );
        let answer = make_exact_answer(4500);
        assert_eq!(answer.chars().count(), 4500);

        let done = Arc::new(AtomicBool::new(false));
        let (base, server) = fake_json_server(done.clone(), |idx, _| {
            (200, serde_json::json!({ "id": format!("{}", idx + 1) }))
        });
        let to = crate::channel_inbox::ReplyTo {
            channel: ChannelKind::Discord,
            sender: "1300000000000000003".into(),
            to: "1200000000000000002".into(),
        };
        let result = send_answer_with(
            &dir,
            &store,
            &to,
            &answer,
            |t| TelegramLink::at_for_test(&base, t, None),
            |t| DiscordLink::at_for_test(&base, t, None),
        );
        done.store(true, Ordering::SeqCst);
        let requests = server.join().unwrap();
        assert_eq!(result, Ok(()));
        assert!(requests.len() >= 3, "expected at least 3 Discord requests");

        let total = requests.len();
        let mut received_parts = Vec::new();
        for (i, (req_line, body)) in requests.iter().enumerate() {
            assert!(
                req_line.starts_with("POST /channels/1200000000000000002/messages "),
                "unexpected request line: {req_line}"
            );
            assert_eq!(body["allowed_mentions"], serde_json::json!({ "parse": [] }));
            let content = body["content"].as_str().unwrap().to_string();
            assert!(
                content.chars().count() <= msg_discord::MAX_CONTENT,
                "part {} exceeds Discord limit: {}",
                i + 1,
                content.chars().count()
            );
            assert!(
                content.starts_with(&format!("({}/{total}) ", i + 1)),
                "part {} missing prefix",
                i + 1
            );
            received_parts.push(content);
        }
        assert_eq!(join_numbered(&received_parts), answer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn short_answer_is_one_message_without_part_number() {
        let dir = temp_channel_dir("short");
        let store = MemoryStore::default();
        setup_paired(&dir, &store, ChannelKind::Telegram, "777", TEST_TG_TOKEN);
        setup_paired(
            &dir,
            &store,
            ChannelKind::Discord,
            "1300000000000000003",
            TEST_DC_TOKEN,
        );

        let tg_done = Arc::new(AtomicBool::new(false));
        let (tg_base, tg_server) = fake_json_server(tg_done.clone(), |_, _| {
            (
                200,
                serde_json::json!({ "ok": true, "result": { "message_id": 1 } }),
            )
        });
        let tg_to = crate::channel_inbox::ReplyTo {
            channel: ChannelKind::Telegram,
            sender: "777".into(),
            to: "5001".into(),
        };
        let short_tg = "All checks passed.";
        let tg_res = send_answer_with(
            &dir,
            &store,
            &tg_to,
            short_tg,
            |t| TelegramLink::at_for_test(&tg_base, t, None),
            |t| DiscordLink::at_for_test(&tg_base, t, None),
        );
        tg_done.store(true, Ordering::SeqCst);
        let tg_reqs = tg_server.join().unwrap();
        assert_eq!(tg_res, Ok(()));
        assert_eq!(tg_reqs.len(), 1);
        assert_eq!(tg_reqs[0].1["text"], short_tg);

        let dc_done = Arc::new(AtomicBool::new(false));
        let (dc_base, dc_server) = fake_json_server(dc_done.clone(), |_, _| {
            (200, serde_json::json!({ "id": "1" }))
        });
        let dc_to = crate::channel_inbox::ReplyTo {
            channel: ChannelKind::Discord,
            sender: "1300000000000000003".into(),
            to: "1200000000000000002".into(),
        };
        let short_dc = "Short Discord reply.";
        let dc_res = send_answer_with(
            &dir,
            &store,
            &dc_to,
            short_dc,
            |t| TelegramLink::at_for_test(&dc_base, t, None),
            |t| DiscordLink::at_for_test(&dc_base, t, None),
        );
        dc_done.store(true, Ordering::SeqCst);
        let dc_reqs = dc_server.join().unwrap();
        assert_eq!(dc_res, Ok(()));
        assert_eq!(dc_reqs.len(), 1);
        assert_eq!(dc_reqs[0].1["content"], short_dc);
        assert_eq!(
            dc_reqs[0].1["allowed_mentions"],
            serde_json::json!({ "parse": [] })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_later_part_stops_and_reports() {
        let dir = temp_channel_dir("fail-part-2");
        let store = MemoryStore::default();
        setup_paired(&dir, &store, ChannelKind::Telegram, "777", TEST_TG_TOKEN);
        let answer = make_exact_answer(9000);

        let done = Arc::new(AtomicBool::new(false));
        let (base, server) = fake_json_server(done.clone(), |idx, _| {
            if idx == 1 {
                (
                    500,
                    serde_json::json!({ "ok": false, "error_code": 500, "description": "Internal" }),
                )
            } else {
                (
                    200,
                    serde_json::json!({ "ok": true, "result": { "message_id": idx + 1 } }),
                )
            }
        });
        let to = crate::channel_inbox::ReplyTo {
            channel: ChannelKind::Telegram,
            sender: "777".into(),
            to: "5001".into(),
        };
        let err = send_answer_with(
            &dir,
            &store,
            &to,
            &answer,
            |t| TelegramLink::at_for_test(&base, t, None),
            |t| DiscordLink::at_for_test(&base, t, None),
        )
        .unwrap_err();
        done.store(true, Ordering::SeqCst);
        let requests = server.join().unwrap();
        assert!(err.contains("500"), "expected 500 error, got: {err}");
        assert_eq!(
            requests.len(),
            2,
            "part 3 must not be sent after part 2 fails"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unpaired_between_parts_stops() {
        let dir = temp_channel_dir("unpaired-mid");
        let store = MemoryStore::default();
        setup_paired(&dir, &store, ChannelKind::Telegram, "777", TEST_TG_TOKEN);
        let answer = make_exact_answer(9000);

        let done = Arc::new(AtomicBool::new(false));
        let unpair_dir = dir.clone();
        let (base, server) = fake_json_server(done.clone(), move |idx, _| {
            if idx == 0 {
                let _guard = msg_channels::trust_lock();
                let mut trust = DmTrust::load_ensured(&unpair_dir);
                trust.revoke(ChannelKind::Telegram, "777");
                trust.save(&unpair_dir).unwrap();
            }
            (
                200,
                serde_json::json!({ "ok": true, "result": { "message_id": idx + 1 } }),
            )
        });
        let to = crate::channel_inbox::ReplyTo {
            channel: ChannelKind::Telegram,
            sender: "777".into(),
            to: "5001".into(),
        };
        let err = send_answer_with(
            &dir,
            &store,
            &to,
            &answer,
            |t| TelegramLink::at_for_test(&base, t, None),
            |t| DiscordLink::at_for_test(&base, t, None),
        )
        .unwrap_err();
        done.store(true, Ordering::SeqCst);
        let requests = server.join().unwrap();
        assert_eq!(err, "The sender was unpaired, so the answer wasn't sent.");
        assert_eq!(
            requests.len(),
            1,
            "later parts must not be sent after sender is unpaired"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
