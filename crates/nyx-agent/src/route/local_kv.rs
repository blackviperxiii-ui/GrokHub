//! The chat's prompt cache on the local engine: which slot holds it, and its
//! snapshot across restarts.
//!
//! Every chat tab runs in slot 0 while it is free, so a second tab with the
//! same model, system prompt and tools ([`prefix_key`]) reads only its own
//! message. The engine keeps idle slots alive (`--no-cache-idle-slots`) and
//! moves a different chat out to its RAM cache instead of dropping it.
//!
//! The engine starts with `--slot-save-path` (when the build has it). Before a
//! quiet unload or the app's exit the slot is saved to a file named for the
//! model, its chat template, the engine, the cache settings and the prefix.
//! The next load with the same ones restores it. A new model file, template
//! or engine deletes the old files; other cache settings just never match. A
//! restore the first reply didn't use is deleted and that model stops
//! restoring for the rest of the run.
//!
//! With no snapshot, a GPU load gets one tiny warm-up reply instead, so the
//! first real reply doesn't also pay for the engine's first GPU work.
//!
//! The files hold the cached conversation, so they stay on the device next
//! to the chat history and the folder is capped ([`CAP_BYTES`]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::local_autoconfig::LaunchArgs;
use super::local_health as health;

pub const FLAG: &str = "--slot-save-path";
const EXT: &str = "kv";
/// A save still being written; only a finished one gets [`EXT`].
const PART: &str = "part";
/// The folder's size cap; the oldest snapshots go first.
pub const CAP_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const SLOT_TIMEOUT: Duration = Duration::from_secs(15);
/// A router loads its chat model on its first call, which can be a restore.
const ROUTED_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest a save may hold up the app's exit.
const EXIT_TIMEOUT: Duration = Duration::from_secs(5);

/// Restored snapshot waiting on the first reply's verdict: its file and model.
static PENDING: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);
/// Models whose restore the first reply didn't use, this run.
static NO_RESTORE: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// The loaded chat server's slot 0. Held across a slot call, so a restore
/// never lands on top of a chat that already started.
static LIVE: Mutex<Option<Live>> = Mutex::new(None);

/// The server a snapshot belongs to.
#[derive(Debug, Clone)]
pub struct Server {
    pub base_url: String,
    pub token: String,
    pub binary: PathBuf,
    pub model: PathBuf,
    pub launch: LaunchArgs,
    /// Router mode: slot calls name the chat model.
    pub routed: bool,
}

struct Live {
    server: Server,
    /// The snapshot folder, when this engine can save.
    dir: Option<PathBuf>,
    /// The file name's part before the prefix, once read from the model.
    stem: Option<String>,
    /// The prefix of the chat slot 0 holds.
    holds: Option<String>,
    /// A chat ran on this server, so its slot is newer than any file.
    chatted: bool,
    /// A chat is running in slot 0.
    pinned: bool,
    /// Prefixes saved ahead of a background call this run (one slot only).
    saved: BTreeSet<String>,
}

fn live() -> MutexGuard<'static, Option<Live>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// [`live`] for a caller that can't wait out another one's slot call.
fn try_live() -> Option<MutexGuard<'static, Option<Live>>> {
    match LIVE.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

fn hex(h: Sha256, bytes: usize) -> String {
    h.finalize()[..bytes]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What chats must share to reuse each other's cache on one model: the
/// system prompt and the tools, which open every rendered prompt.
pub fn prefix_key(messages: &Value, tools: &Value) -> String {
    let mut h = Sha256::new();
    if messages[0]["role"] == "system" {
        h.update(messages[0]["content"].to_string().as_bytes());
    }
    h.update([0]);
    if tools.as_array().is_some_and(|t| !t.is_empty()) {
        h.update(tools.to_string().as_bytes());
    }
    hex(h, 8)
}

/// The snapshot folder, next to the auto-tune data.
pub fn dir() -> Option<PathBuf> {
    super::local_autoconfig::tune_dir().map(|d| d.join("kv"))
}

/// The folder to pass as [`FLAG`] when `options` (the engine's) has it.
pub fn spawn_dir(options: &BTreeSet<String>) -> Option<PathBuf> {
    if !options.contains(FLAG) {
        return None;
    }
    let d = dir()?;
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

fn model_name(model: &Path) -> String {
    model
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// What a snapshot can never outlive: change one and the file is garbage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// Size and modified time of the model file.
    pub model: (u64, u128),
    /// Size and modified time of the engine.
    pub engine: (u64, u128),
    /// The chat template's text, or the vetted template file's hash.
    pub template: String,
}

impl Identity {
    fn read(binary: &Path, model: &Path) -> Option<Self> {
        let modified = |p: &Path| {
            let since = std::fs::metadata(p).ok()?.modified().ok()?;
            Some(since.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos())
        };
        let template = super::local_autoconfig::catalog_model_for(model)
            .filter(|row| row.template_file.is_some())
            .map(|row| format!("{:?}", row.template_sha256))
            .or_else(|| {
                let info = nyx_core::gguf::read_scan_info(model).ok()?;
                Some(info.chat_templates.join("\0"))
            })
            .unwrap_or_default();
        Some(Self {
            model: (nyx_core::gguf::model_bytes(model), modified(model)?),
            engine: (std::fs::metadata(binary).ok()?.len(), modified(binary)?),
            template,
        })
    }
}

/// A snapshot's name up to its prefix: `<model>-<identity>-<cache settings>`.
/// Layers on the GPU don't matter.
pub fn snapshot_stem(model: &Path, id: &Identity, a: &LaunchArgs) -> String {
    let short = |text: String| {
        let mut h = Sha256::new();
        h.update(text.as_bytes());
        hex(h, 8)
    };
    let draft = a.draft.as_ref().map(|d| (d.kind.spec_type(), &d.model));
    let projector = a.projector.as_ref().map(|v| &v.file);
    format!(
        "{}-{}-{}",
        short(model.to_string_lossy().into_owned()),
        short(format!("{id:?}")),
        short(format!(
            "{}|{:?}|{}|{}|{:?}|{draft:?}|{projector:?}",
            a.ctx,
            a.kv,
            a.flash_attn,
            a.run.seqs(),
            a.run.slots.kv_unified,
        )),
    )
}

/// Why a slot call gave nothing.
enum SlotError {
    /// The engine read the file and refused it.
    Refused,
    /// No answer in time, or a server that can't.
    Failed,
}

impl Live {
    fn slots(&self) -> u32 {
        self.server.launch.run.seqs()
    }

    /// Chats can name slot 0: there is another for background calls, and the
    /// engine leaves an idle slot's cache in place.
    fn pins(&self) -> bool {
        self.slots() > 1 && self.server.launch.run.slots.keep_idle
    }

    /// Read the model once, and drop snapshots its last version left.
    fn stem(&mut self) -> Option<String> {
        if self.stem.is_none() {
            let s = &self.server;
            let stem = snapshot_stem(&s.model, &Identity::read(&s.binary, &s.model)?, &s.launch);
            drop_stale(self.dir.as_deref()?, &stem);
            self.stem = Some(stem);
        }
        self.stem.clone()
    }

    /// The snapshot for `prefix`, or this launch's newest.
    fn snapshot(&mut self, prefix: Option<&str>) -> Option<PathBuf> {
        let stem = self.stem()?;
        let dir = self.dir.as_deref()?;
        if let Some(p) = prefix {
            return Some(dir.join(format!("{stem}-{p}.{EXT}"))).filter(|f| f.is_file());
        }
        snapshots(dir)
            .into_iter()
            .rev()
            .map(|(_, _, path)| path)
            .find(|path| prefix_of(path, &stem).is_some())
    }

    fn slot_call(&self, action: &str, file: &str, within: Duration) -> Result<Value, SlotError> {
        let s = &self.server;
        let mut body = json!({ "filename": file });
        if s.routed {
            body["model"] = json!(super::local_preset::SLOT_CHAT);
        }
        let agent = nyx_core::http::agent(nyx_core::http::Opts {
            connect: Duration::from_secs(2),
            overall: Some(within),
            redirects: 0,
            resolve: Some(nyx_core::http::loopback_only_resolve),
            ..Default::default()
        });
        agent
            .post(&format!("{}/slots/0?action={action}", s.base_url))
            .header("Authorization", &format!("Bearer {}", s.token))
            .send_json(body)
            .map_err(|e| match e {
                nyx_core::http::Error::Status { code: 400, .. } => SlotError::Refused,
                _ => SlotError::Failed,
            })
            .and_then(|r| super::local_http::reject_redirect(r).map_err(|_| SlotError::Failed))?
            .into_json()
            .map_err(|_| SlotError::Failed)
    }

    fn restore(&mut self, prefix: Option<&str>) -> bool {
        let model = model_name(&self.server.model);
        let skipped = NO_RESTORE
            .lock()
            .map(|s| s.contains(&model))
            .unwrap_or(true);
        if skipped {
            return false;
        }
        let Some(file) = self.snapshot(prefix) else {
            return false;
        };
        let name = model_name(&file);
        let within = if self.server.routed {
            ROUTED_TIMEOUT
        } else {
            SLOT_TIMEOUT
        };
        match self.slot_call("restore", &name, within) {
            Ok(v) if v["n_restored"].as_u64().unwrap_or(0) > 0 => {
                let ms = v["timings"]["restore_ms"]
                    .as_f64()
                    .map(|m| m.round() as u64);
                let detail = format!("{model}, {} tokens", v["n_restored"]);
                health::log_ms("kv_restored", Some(&detail), ms);
                self.holds = self.stem.as_deref().and_then(|s| prefix_of(&file, s));
                *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some((file, model));
                true
            }
            // Restored nothing, or the engine can't read it.
            Ok(_) | Err(SlotError::Refused) => {
                let _ = std::fs::remove_file(&file);
                false
            }
            // A busy slot, a slow server or Stop: what the slot holds is
            // unknown, and the file is still good.
            Err(SlotError::Failed) => {
                self.holds = None;
                false
            }
        }
    }

    /// Write slot 0 beside its last snapshot, then swap it in, so an exit
    /// halfway through a save leaves the last good one.
    fn save(&mut self, within: Duration) {
        if !self.chatted || self.pinned {
            return;
        }
        let Some(prefix) = self.holds.clone() else {
            return;
        };
        let (Some(stem), Some(dir)) = (self.stem(), self.dir.clone()) else {
            return;
        };
        let part = format!("{stem}-{prefix}.{PART}");
        let saved = self
            .slot_call("save", &part, within)
            .ok()
            .filter(|v| v["n_saved"].as_u64().unwrap_or(0) > 0)
            .filter(|_| {
                std::fs::rename(dir.join(&part), dir.join(format!("{stem}-{prefix}.{EXT}"))).is_ok()
            });
        let Some(v) = saved else {
            let _ = std::fs::remove_file(dir.join(&part));
            return;
        };
        let ms = v["timings"]["save_ms"].as_f64().map(|m| m.round() as u64);
        let detail = format!(
            "{}, {} tokens",
            model_name(&self.server.model),
            v["n_saved"]
        );
        health::log_ms("kv_saved", Some(&detail), ms);
        self.saved.insert(prefix);
        prune(&dir, CAP_BYTES);
    }
}

/// Before a quiet unload: save the chat slot's cache, then trim the folder.
pub fn save(token: &str) {
    save_within(live(), token, SLOT_TIMEOUT);
}

/// [`save`] as the app exits, which must not wait long.
pub fn save_at_exit(token: &str) {
    if let Some(live) = try_live() {
        save_within(live, token, EXIT_TIMEOUT);
    }
}

fn save_within(mut live: MutexGuard<Option<Live>>, token: &str, within: Duration) {
    if let Some(l) = live.as_mut().filter(|l| l.server.token == token) {
        l.save(within);
    }
}

/// Right after a load, in the background: restore this launch's newest
/// snapshot, or warm a GPU load with one tiny reply.
pub fn after_load(server: Server) {
    // Before the device profile is read there is nowhere to keep snapshots,
    // and nothing measured to warm for.
    let Some(dir) = dir() else {
        forget();
        return;
    };
    let dir = super::local_flags::engine_options(&server.binary)
        .contains(FLAG)
        .then_some(dir);
    let warm = !server.launch.cpu_only && server.launch.ngl > 0;
    let (base_url, token) = (server.base_url.clone(), server.token.clone());
    register(server, dir);
    let _ = std::thread::Builder::new()
        .name("model-warmup".into())
        .spawn(move || {
            if !restore_newest(&token) && warm {
                warm_up(&base_url, &token);
            }
        });
}

/// Drop what is known of the last server, and any unjudged restore, so the
/// next model's reply cannot misattribute a cache miss to it.
fn forget() {
    let mut l = live();
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *l = None;
}

fn register(server: Server, dir: Option<PathBuf>) {
    let mut l = live();
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *l = Some(Live {
        server,
        dir,
        stem: None,
        holds: None,
        chatted: false,
        pinned: false,
        saved: BTreeSet::new(),
    });
}

/// Restores unless a chat got there first. Returns whether slot 0 is in use.
fn restore_newest(token: &str) -> bool {
    match live().as_mut().filter(|l| l.server.token == token) {
        Some(l) => l.chatted || l.restore(None),
        None => false,
    }
}

/// One chat request's claim on slot 0, released when it ends.
pub struct ChatSlot {
    token: Option<String>,
}

impl ChatSlot {
    /// The `id_slot` to send; `None` lets the engine pick.
    pub fn id(&self) -> Option<u32> {
        self.token.is_some().then_some(0)
    }
}

impl Drop for ChatSlot {
    fn drop(&mut self) {
        if let Some(token) = &self.token
            && let Some(l) = live().as_mut().filter(|l| l.server.token == *token)
        {
            l.pinned = false;
        }
    }
}

/// Before a chat request whose prompt opens with `prefix`: take slot 0 when it
/// is free. The first chat after a load restores its own prefix's snapshot
/// when the load brought back another's; call it under the turn's
/// `http::with_stop`, so Stop ends that restore too.
pub fn begin_chat(token: &str, prefix: &str, cancelled: &dyn Fn() -> bool) -> ChatSlot {
    let none = ChatSlot { token: None };
    // A restore still running holds the lock; Stop must not wait for it.
    let mut guard = loop {
        match try_live() {
            Some(g) => break g,
            None if cancelled() => return none,
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    let Some(l) = guard.as_mut().filter(|l| l.server.token == token) else {
        return none;
    };
    if l.pinned {
        return none;
    }
    if !l.chatted && l.holds.as_deref() != Some(prefix) && !l.restore(Some(prefix)) {
        // Another prefix's restore says nothing about this chat.
        *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    if cancelled() {
        return none;
    }
    l.chatted = true;
    l.holds = Some(prefix.to_string());
    if !l.pins() {
        return none;
    }
    l.pinned = true;
    ChatSlot {
        token: Some(token.to_string()),
    }
}

/// Before a background request: the slot to send it to, away from the chat's.
/// With one slot it takes the chat's place, so the chat is saved first, once
/// per prefix each run, unless the request is on a deadline (`hurried`).
pub fn side_slot(token: &str, hurried: bool) -> Option<u32> {
    let mut guard = if hurried { try_live()? } else { live() };
    let l = guard.as_mut().filter(|l| l.server.token == token)?;
    if l.slots() > 1 {
        return Some(l.slots() - 1);
    }
    if !hurried && l.holds.as_ref().is_some_and(|p| !l.saved.contains(p)) {
        l.save(SLOT_TIMEOUT);
    }
    l.holds = None;
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = None;
    None
}

/// One reply of one token: the engine does its first GPU work now.
fn warm_up(base_url: &str, token: &str) {
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(2),
        read: Some(Duration::from_secs(60)),
        redirects: 0,
        resolve: Some(nyx_core::http::loopback_only_resolve),
        ..Default::default()
    });
    let started = std::time::Instant::now();
    let mut body = json!({
        "messages": [{"role": "user", "content": "Hi"}],
        "max_tokens": 1,
        "stream": false,
    });
    super::local_pool::aim(token, &mut body, false);
    let ok = agent
        .post(&format!("{base_url}/v1/chat/completions"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(body)
        .is_ok_and(|r| r.status() == 200);
    if ok {
        let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        health::log_ms("warmup", None, Some(ms));
    }
}

/// The first reply after a restore: a restore it reused nothing from (the
/// prompt changed, or the model's cache can't be restored) is deleted, and
/// that model stops restoring this run. Returns whether it missed.
pub fn judge_restore(prompt_n: u64, cache_n: u64) -> bool {
    let Some((file, model)) = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return false;
    };
    let missed = missed(prompt_n, cache_n);
    if missed {
        let _ = std::fs::remove_file(&file);
        if let Ok(mut s) = NO_RESTORE.lock() {
            s.insert(model.clone());
        }
        health::log("kv_restore_missed", Some(&model));
    }
    missed
}

/// A reply that read a prompt and took none of it from the cache.
pub fn missed(prompt_n: u64, cache_n: u64) -> bool {
    prompt_n > 0 && cache_n == 0
}

/// The prefix in a snapshot's name, when it is one of `stem`'s.
fn prefix_of(file: &Path, stem: &str) -> Option<String> {
    let name = file.file_stem()?.to_str()?;
    let prefix = name.strip_prefix(stem)?.strip_prefix('-')?;
    Some(prefix.to_string())
}

/// Every snapshot in `dir`, oldest first.
fn snapshots(dir: &Path) -> Vec<(std::time::SystemTime, u64, PathBuf)> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == EXT))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    files.sort();
    files
}

/// Delete what no launch can use again: snapshots of `stem`'s model from
/// another version of it (or its template or engine), names from before
/// snapshots carried one, and saves cut off halfway.
fn drop_stale(dir: &Path, stem: &str) {
    let mut parts = stem.split('-');
    let (model, identity) = (parts.next(), parts.next());
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let ext = path.extension().and_then(|x| x.to_str());
        let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("");
        let fields: Vec<&str> = name.split('-').collect();
        let stale = fields.len() != 4
            || (fields.first().copied() == model && fields.get(1).copied() != identity);
        if ext == Some(PART) || (ext == Some(EXT) && stale) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Delete the oldest snapshots in `dir` until it holds at most `cap` bytes.
pub fn prune(dir: &Path, cap: u64) {
    let files = snapshots(dir);
    let mut total: u64 = files.iter().map(|(_, l, _)| l).sum();
    for (_, len, path) in files {
        if total <= cap {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
#[path = "local_kv_tests.rs"]
mod tests;
