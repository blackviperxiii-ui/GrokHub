//! Fleet compute host advertising, admission control, and gaming-safe proxy
//! to the local `llama-server` (`route::local_http`).
//!
//! Host protection rules:
//! - Auto-advertise only on `T2+`/`T3+` hardware when Fleet share and Local AI
//!   are active, and turn off when running on battery.
//! - Always reserve slot 0 for the host's own interactive chat; remote calls
//!   only use slots `>= 1`.
//! - Admit remote compute turns only at [`Level::Normal`] or [`Level::RampUp`].
//! - Preempt active remote turns immediately (within 1 sample tick) and return
//!   `503 host_busy` on fullscreen/game start, governor downgrade, or battery.

use std::any::Any;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nyx_core::fleet::{tier_shares_compute, ComputeStatus};
use nyx_core::http::StopSwitch;
use nyx_core::local_governor::Level;
use serde_json::{json, Value};

use super::local_http::{self, ProxyCompletion};

/// Bumped whenever the governor drops below [`Level::Normal`] or a game/fullscreen
/// sample arrives, so any in-flight remote proxy call aborts within one poll.
static PREEMPT_EPOCH: AtomicU64 = AtomicU64::new(0);
/// True on the very first sample tick where `Sampler::observe` sees a game or
/// non-allowlisted fullscreen app, even before multi-sample hysteresis settles.
static SAMPLE_PAUSED_FOR_GAME: AtomicBool = AtomicBool::new(false);

/// Abort any in-flight remote proxy turns immediately.
pub fn preempt_now(_reason: &str) {
    PREEMPT_EPOCH.fetch_add(1, Ordering::SeqCst);
}

/// Current global preemption generation.
pub fn preemption_epoch() -> u64 {
    PREEMPT_EPOCH.load(Ordering::SeqCst)
}

/// Called from [`super::local_gov::apply`] whenever the governor moves.
pub fn on_governor_change(level: Level, reason: &str) {
    if level < Level::Normal || super::local_scale::gaming_reason(reason) {
        preempt_now(reason);
    }
}

/// Called every sample tick from [`super::local_sampler::Sampler::observe`].
/// Transitions into game/fullscreen preemption immediately within 1 sample tick.
pub fn set_sample_paused_for_game(paused: bool) {
    let prev = SAMPLE_PAUSED_FOR_GAME.swap(paused, Ordering::SeqCst);
    if paused && !prev {
        preempt_now("fullscreen or game started");
    }
}

/// Whether the latest sampler tick observed a game or fullscreen app.
pub fn sample_paused_for_game() -> bool {
    SAMPLE_PAUSED_FOR_GAME.load(Ordering::SeqCst)
}

/// Error returned when a remote compute call cannot be admitted or is preempted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputeRejection {
    pub status: u16,
    pub error: &'static str,
    pub reason: String,
}

impl ComputeRejection {
    fn busy(reason: impl Into<String>) -> Self {
        Self {
            status: 503,
            error: "host_busy",
            reason: reason.into(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "ok": false,
            "error": self.error,
            "reason": self.reason,
        })
    }
}

/// Snapshot of local machine capabilities and load for compute decisions.
#[derive(Debug, Clone)]
pub struct HostSnapshot {
    pub sharing_on: bool,
    pub local_ai_on: bool,
    pub tier: String,
    pub on_battery: bool,
    pub governor_level: Level,
    pub paused_for_game: bool,
    /// Total server slots; slot 0 is reserved for host interactive chat.
    pub total_slots: u32,
    pub models: Vec<String>,
}

/// Loopback `llama-server` target and optional lifetime guard.
pub struct UpstreamServer {
    pub base_url: String,
    pub token: String,
    pub slots: u32,
    pub default_model: String,
    /// Keeps the underlying `Busy` guard alive across a request or SSE stream.
    pub guard: Option<Box<dyn Any + Send + Sync>>,
}

/// Hardware/governor/sidecar source used by [`HostGate`].
pub trait HostProvider: Send + Sync {
    fn snapshot(&self, sharing_on: bool) -> HostSnapshot;
    fn live_endpoint(&self) -> Option<UpstreamServer>;
    fn acquire_upstream(&self, requested_model: Option<&str>) -> Result<UpstreamServer, String>;
    fn preemption_epoch(&self) -> u64;
}

/// Door wired into `nyx-hub` for `/v1/fleet` compute status and `/v1/compute/*`.
pub trait ComputeDoor: Send + Sync {
    fn compute_status(&self, sharing_on: bool) -> Option<ComputeStatus>;
    fn list_models(&self, sharing_on: bool) -> Result<Value, ComputeRejection>;
    fn proxy_chat(
        &self,
        sharing_on: bool,
        body: Value,
    ) -> Result<ProxyCompletion, ComputeRejection>;
}

/// Production [`HostProvider`] backed by `power`, `local_gov`, `local_sampler`, and `local_sidecar`.
#[derive(Debug, Clone)]
pub struct OsHostProvider {
    config_dir: PathBuf,
}

impl OsHostProvider {
    pub fn new(config_dir: impl AsRef<Path>) -> Self {
        Self {
            config_dir: config_dir.as_ref().to_path_buf(),
        }
    }

    fn host_tier() -> String {
        super::local_autoconfig::launch_profile()
            .map(|p| {
                let build = nyx_core::runtime_download::manifest_for_host()
                    .and_then(|m| nyx_core::local_picker::build_number(&m.version));
                nyx_core::local_picker::tier(&p.picker_profile(build)).to_string()
            })
            .unwrap_or_else(|| "T0".to_string())
    }

    fn installed_models(&self) -> Vec<String> {
        if !super::local::switched_on() || !super::local_sidecar::assets_present(&self.config_dir) {
            return Vec::new();
        }
        let mut out: Vec<String> = Vec::new();
        if let Some(loaded) = super::local_sidecar::loaded() {
            if let Some(stem) = loaded.model.file_stem().and_then(|s| s.to_str()) {
                let id = nyx_core::local_setup::local_models()
                    .iter()
                    .find(|m| {
                        loaded
                            .model
                            .file_name()
                            .and_then(|f| f.to_str())
                            .is_some_and(|f| m.file.ends_with(f))
                    })
                    .map(|m| m.id)
                    .unwrap_or(stem);
                out.push(id.to_string());
            }
        }
        for (model, _) in super::local_sidecar::reload_candidates(&self.config_dir) {
            if !out.iter().any(|existing| existing == model.id) {
                out.push(model.id.to_string());
            }
        }
        out
    }
}

impl HostProvider for OsHostProvider {
    fn snapshot(&self, sharing_on: bool) -> HostSnapshot {
        let local_ai_on = super::local::switched_on();
        let tier = Self::host_tier();
        let on_battery = crate::indexers::power::on_battery();
        let governor_level = super::local_gov::level();
        let paused_for_game = sample_paused_for_game()
            || super::local_gov::gpu_contended()
            || (super::local_gov::paused()
                && super::local_scale::gaming_reason(super::local_gov::reason()));
        let models = self.installed_models();
        let total_slots = if let Some(ep) = super::local_sidecar::global_endpoint() {
            ep.slots
        } else if local_ai_on && !models.is_empty() {
            match super::local_gov::gov_state(governor_level) {
                Some(state) => super::local_flags::slot_count(state, 32_768, false),
                None => 0,
            }
        } else {
            0
        };
        HostSnapshot {
            sharing_on,
            local_ai_on,
            tier,
            on_battery,
            governor_level,
            paused_for_game,
            total_slots,
            models,
        }
    }

    fn live_endpoint(&self) -> Option<UpstreamServer> {
        let ep = super::local_sidecar::global_endpoint()?;
        let default_model = self
            .installed_models()
            .into_iter()
            .next()
            .unwrap_or_else(|| "local".into());
        Some(UpstreamServer {
            base_url: ep.base_url,
            token: ep.token,
            slots: ep.slots,
            default_model,
            guard: None,
        })
    }

    fn acquire_upstream(&self, requested_model: Option<&str>) -> Result<UpstreamServer, String> {
        let busy = super::local_sidecar::acquire_for_request_model(
            &self.config_dir,
            requested_model,
            true,
        )?;
        let ep = busy
            .endpoint()
            .cloned()
            .or_else(super::local_sidecar::global_endpoint)
            .ok_or_else(|| "local model server endpoint unavailable".to_string())?;
        let default_model = requested_model
            .map(str::to_string)
            .or_else(|| self.installed_models().into_iter().next())
            .unwrap_or_else(|| "local".into());
        Ok(UpstreamServer {
            base_url: ep.base_url,
            token: ep.token,
            slots: ep.slots,
            default_model,
            guard: Some(Box::new(busy)),
        })
    }

    fn preemption_epoch(&self) -> u64 {
        preemption_epoch()
    }
}

/// Construct the production [`ComputeDoor`] for `config_dir`.
pub fn os_door(config_dir: impl AsRef<Path>) -> Arc<dyn ComputeDoor> {
    Arc::new(HostGate::new(Arc::new(OsHostProvider::new(config_dir))))
}

/// Cooldown applied after a paired Fleet host GPU fails, times out, or returns `503`.
pub const FLEET_GPU_FAIL_COOLDOWN_MS: u64 = 30_000;

/// Paired online `T2+` Fleet host offering compute over pinned TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetGpuPeer {
    pub hub_id: String,
    pub hub_name: String,
    pub base_url: String,
    pub token: String,
    /// Pinned SHA-256 leaf cert fingerprint (required for LAN/Tailscale paths).
    pub cert_fingerprint: Option<String>,
    /// Optional Cloudflare Access credentials (`client_id`, `client_secret`).
    pub cf_access: Option<(String, String)>,
    pub status: ComputeStatus,
    pub seen_at_ms: u64,
}

/// Quiet UI badge summary when a weak client borrows a paired host's GPU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetGpuBadge {
    pub hub_id: String,
    pub hub_name: String,
    pub tier: String,
    pub model: String,
}

#[derive(Default)]
struct FleetGpuRegistry {
    peers: Vec<FleetGpuPeer>,
    cooldown_until: HashMap<String, u64>,
}

fn fleet_gpu_registry() -> &'static Mutex<FleetGpuRegistry> {
    static REG: OnceLock<Mutex<FleetGpuRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(FleetGpuRegistry::default()))
}

pub(super) fn unix_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(super) fn is_cloudflare_url(base_url: &str) -> bool {
    let trimmed = base_url.trim();
    let Ok(url) = url::Url::parse(trimmed) else {
        return false;
    };
    let Some((_, rest)) = trimmed.split_once("://") else {
        return false;
    };
    // URL parsing normalizes empty userinfo away, so check the original
    // authority too. A URL containing credentials is not a Fleet tunnel.
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    if url.scheme() != "https"
        || authority.is_empty()
        || authority.contains('@')
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    match url.host() {
        Some(url::Host::Domain(host)) => {
            let host = host.trim_end_matches('.');
            !host.is_empty()
                && host != "localhost"
                && host != "ts.net"
                && !host.ends_with(".ts.net")
        }
        _ => false,
    }
}

fn peer_eligible(peer: &FleetGpuPeer, cooldown_until: Option<u64>, now_ms: u64) -> bool {
    if !tier_shares_compute(&peer.status.tier)
        || peer.status.busy
        || peer.status.paused_for_game
        || peer.status.available_slots == 0
        || peer.status.models.is_empty()
    {
        return false;
    }
    if now_ms.saturating_sub(peer.seen_at_ms) >= nyx_core::fleet::STALE_MS {
        return false;
    }
    if cooldown_until.is_some_and(|until| now_ms < until) {
        return false;
    }
    if !is_cloudflare_url(&peer.base_url) && peer.cert_fingerprint.is_none() {
        return false;
    }
    peer.base_url.starts_with("https://") && !peer.token.is_empty()
}

fn tier_rank(tier: &str) -> u8 {
    match tier.trim() {
        "T5" => 5,
        "T4" => 4,
        "T3" => 3,
        "T2" => 2,
        "T1" => 1,
        _ => 0,
    }
}

/// Replace all tracked paired Fleet GPU peers.
pub fn set_fleet_gpu_peers(peers: Vec<FleetGpuPeer>) {
    let mut reg = fleet_gpu_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for p in &peers {
        if tier_shares_compute(&p.status.tier)
            && !p.status.busy
            && !p.status.paused_for_game
            && p.status.available_slots > 0
        {
            reg.cooldown_until.remove(&p.hub_id);
        }
    }
    reg.peers = peers;
}

/// Insert or refresh one paired Fleet GPU peer after a heartbeat / `/v1/fleet` poll.
pub fn upsert_fleet_gpu_peer(peer: FleetGpuPeer) {
    let mut reg = fleet_gpu_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if tier_shares_compute(&peer.status.tier)
        && !peer.status.busy
        && !peer.status.paused_for_game
        && peer.status.available_slots > 0
    {
        reg.cooldown_until.remove(&peer.hub_id);
    }
    if let Some(slot) = reg.peers.iter_mut().find(|p| p.hub_id == peer.hub_id) {
        *slot = peer;
    } else {
        reg.peers.push(peer);
    }
}

/// Drop a paired Fleet GPU peer on disconnect, sleep, unpair, or leave.
pub fn remove_fleet_gpu_peer(hub_id: &str) {
    let mut reg = fleet_gpu_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    reg.peers.retain(|p| p.hub_id != hub_id);
    reg.cooldown_until.remove(hub_id);
}

/// Clear all tracked Fleet GPU peers (used in test isolation).
pub fn clear_fleet_gpu_peers() {
    let mut reg = fleet_gpu_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    reg.peers.clear();
    reg.cooldown_until.clear();
}

/// Place `hub_id` on short failover cooldown after disconnect, timeout, or `503 host_busy`.
pub fn mark_fleet_gpu_failed(hub_id: &str, now_ms: u64) {
    let mut reg = fleet_gpu_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    reg.cooldown_until.insert(
        hub_id.to_string(),
        now_ms.saturating_add(FLEET_GPU_FAIL_COOLDOWN_MS),
    );
}

/// True when this client PC is weak (`T0`/`T1` or `DeviceProfile::low_end()`).
pub fn is_weak_client() -> bool {
    if super::local::low_end() {
        return true;
    }
    if let Some(d) = crate::device::current() {
        return d.low_end()
            || matches!(
                d.tier(),
                nyx_core::autotune::Tier::T0 | nyx_core::autotune::Tier::T1
            );
    }
    matches!(OsHostProvider::host_tier().as_str(), "T0" | "T1")
}

/// Best currently eligible paired online `T2+` Fleet host GPU at `now_ms`.
pub fn best_fleet_gpu_at(now_ms: u64) -> Option<FleetGpuPeer> {
    let reg = fleet_gpu_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    reg.peers
        .iter()
        .filter(|p| peer_eligible(p, reg.cooldown_until.get(&p.hub_id).copied(), now_ms))
        .max_by(|a, b| {
            tier_rank(&a.status.tier)
                .cmp(&tier_rank(&b.status.tier))
                .then_with(|| a.status.available_slots.cmp(&b.status.available_slots))
                .then_with(|| a.seen_at_ms.cmp(&b.seen_at_ms))
        })
        .cloned()
}

/// True when this weak client should auto-route to a paired `T2+` Fleet host GPU.
pub fn client_should_use_fleet_gpu() -> bool {
    best_fleet_gpu_at(unix_ms_now()).is_some() && is_weak_client()
}

/// Quiet status badge info for `Devices` & `LocalAi` UI when using a host GPU.
pub fn active_fleet_gpu_badge() -> Option<FleetGpuBadge> {
    let peer = best_fleet_gpu_at(unix_ms_now())?;
    if !is_weak_client() {
        return None;
    }
    let model = peer.status.models.first().cloned().unwrap_or_default();
    Some(FleetGpuBadge {
        hub_id: peer.hub_id,
        hub_name: peer.hub_name,
        tier: peer.status.tier,
        model,
    })
}

/// Stateful admission & slot-reservation controller over a [`HostProvider`].
pub struct HostGate {
    provider: Arc<dyn HostProvider>,
    remote_in_flight: Arc<AtomicU32>,
    next_slot: AtomicU32,
}

impl HostGate {
    pub fn new(provider: Arc<dyn HostProvider>) -> Self {
        Self {
            provider,
            remote_in_flight: Arc::new(AtomicU32::new(0)),
            next_slot: AtomicU32::new(0),
        }
    }

    fn check_ready(snap: &HostSnapshot) -> Result<(), ComputeRejection> {
        if !snap.sharing_on {
            return Err(ComputeRejection::busy("sharing is off"));
        }
        if !tier_shares_compute(&snap.tier) {
            return Err(ComputeRejection::busy("host hardware tier below T2"));
        }
        if !snap.local_ai_on || snap.models.is_empty() {
            return Err(ComputeRejection::busy("local compute unavailable"));
        }
        if snap.on_battery {
            return Err(ComputeRejection::busy("host is on battery"));
        }
        if snap.paused_for_game || snap.governor_level == Level::Unload {
            return Err(ComputeRejection::busy("paused for game or unload"));
        }
        if snap.governor_level < Level::Normal {
            return Err(ComputeRejection::busy("host governor is not Normal"));
        }
        if snap.total_slots < 2 {
            return Err(ComputeRejection::busy("slot 0 reserved for host chat"));
        }
        Ok(())
    }

    fn try_lease(&self, snap: &HostSnapshot) -> Result<RemoteLease, ComputeRejection> {
        let remote_cap = snap.total_slots.saturating_sub(1);
        if remote_cap == 0 {
            return Err(ComputeRejection::busy("slot 0 reserved for host chat"));
        }
        let mut cur = self.remote_in_flight.load(Ordering::SeqCst);
        loop {
            if cur >= remote_cap {
                return Err(ComputeRejection::busy("no remote compute slots free"));
            }
            match self.remote_in_flight.compare_exchange(
                cur,
                cur + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    let slot = 1 + (self.next_slot.fetch_add(1, Ordering::Relaxed) % remote_cap);
                    return Ok(RemoteLease {
                        counter: Arc::clone(&self.remote_in_flight),
                        slot,
                    });
                }
                Err(seen) => cur = seen,
            }
        }
    }

    fn preempted_since(&self, sharing_on: bool, start_epoch: u64) -> bool {
        if self.provider.preemption_epoch() != start_epoch {
            return true;
        }
        let snap = self.provider.snapshot(sharing_on);
        Self::check_ready(&snap).is_err()
    }

    fn stop_switch(&self, sharing_on: bool, start_epoch: u64) -> StopSwitch {
        let provider = Arc::clone(&self.provider);
        StopSwitch::new(move || {
            if provider.preemption_epoch() != start_epoch {
                return true;
            }
            let snap = provider.snapshot(sharing_on);
            Self::check_ready(&snap).is_err()
        })
    }
}

struct RemoteLease {
    counter: Arc<AtomicU32>,
    slot: u32,
}

impl Drop for RemoteLease {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Wraps an upstream SSE reader so both the remote slot lease and the sidecar
/// `Busy` guard stay held until the stream closes or aborts.
struct LeasedReader {
    inner: Box<dyn Read + Send>,
    _lease: RemoteLease,
    _guard: Option<Box<dyn Any + Send + Sync>>,
}

impl Read for LeasedReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl ComputeDoor for HostGate {
    fn compute_status(&self, sharing_on: bool) -> Option<ComputeStatus> {
        let snap = self.provider.snapshot(sharing_on);
        if !snap.sharing_on
            || !snap.local_ai_on
            || !tier_shares_compute(&snap.tier)
            || snap.on_battery
            || snap.models.is_empty()
        {
            return None;
        }
        let paused_for_game = snap.paused_for_game || snap.governor_level == Level::Unload;
        let ready = !paused_for_game && snap.governor_level >= Level::Normal;
        let remote_cap = snap.total_slots.saturating_sub(1);
        let in_flight = self.remote_in_flight.load(Ordering::SeqCst);
        let available_slots = if ready {
            remote_cap.saturating_sub(in_flight)
        } else {
            0
        };
        let busy = !ready || available_slots == 0;
        Some(ComputeStatus {
            tier: snap.tier,
            models: snap.models,
            available_slots,
            busy,
            paused_for_game,
        })
    }

    fn list_models(&self, sharing_on: bool) -> Result<Value, ComputeRejection> {
        let snap = self.provider.snapshot(sharing_on);
        Self::check_ready(&snap)?;
        let start_epoch = self.provider.preemption_epoch();
        if let Some(ep) = self.provider.live_endpoint() {
            let stop = self.stop_switch(sharing_on, start_epoch);
            if let Ok((status, mut v)) = local_http::proxy_models(&ep.base_url, &ep.token, &stop) {
                if self.preempted_since(sharing_on, start_epoch) {
                    return Err(ComputeRejection::busy("preempted"));
                }
                if status < 400 && v.is_object() {
                    v["ok"] = json!(true);
                    return Ok(v);
                }
            }
        }
        if self.preempted_since(sharing_on, start_epoch) {
            return Err(ComputeRejection::busy("preempted"));
        }
        let data: Vec<Value> = snap
            .models
            .iter()
            .map(|id| json!({ "id": id, "object": "model", "owned_by": "local" }))
            .collect();
        Ok(json!({
            "ok": true,
            "object": "list",
            "data": data,
            "models": snap.models,
        }))
    }

    fn proxy_chat(
        &self,
        sharing_on: bool,
        mut body: Value,
    ) -> Result<ProxyCompletion, ComputeRejection> {
        let snap = self.provider.snapshot(sharing_on);
        Self::check_ready(&snap)?;
        let lease = self.try_lease(&snap)?;
        let start_epoch = self.provider.preemption_epoch();

        let requested = body
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string);
        if local_http::structured(&body) {
            super::local_spec::note_tools();
            // The restart without the drafter waits for the host's own reply.
            if super::local_sidecar::drafting_a_reply() {
                super::local_gov::request_restart();
                return Err(ComputeRejection::busy(super::local_sidecar::DROPPING_DRAFT));
            }
        }
        let upstream = self
            .provider
            .acquire_upstream(requested.as_deref())
            .map_err(ComputeRejection::busy)?;
        if self.preempted_since(sharing_on, start_epoch) {
            return Err(ComputeRejection::busy("preempted"));
        }
        if upstream.slots < 2 {
            return Err(ComputeRejection::busy("slot 0 reserved for host chat"));
        }
        if let Some(obj) = body.as_object_mut() {
            if requested.is_none() {
                obj.insert("model".into(), json!(upstream.default_model));
            }
        }
        let slot = 1 + ((lease.slot - 1) % upstream.slots.saturating_sub(1).max(1));
        let stop = self.stop_switch(sharing_on, start_epoch);
        let completion = local_http::proxy_chat_completions(
            &upstream.base_url,
            &upstream.token,
            body,
            slot,
            &stop,
        )
        .map_err(|err| {
            if self.preempted_since(sharing_on, start_epoch) {
                ComputeRejection::busy("preempted")
            } else {
                ComputeRejection::busy(err)
            }
        })?;

        if self.preempted_since(sharing_on, start_epoch) {
            return Err(ComputeRejection::busy("preempted"));
        }
        match completion {
            ProxyCompletion::Json { status, body } => Ok(ProxyCompletion::Json { status, body }),
            ProxyCompletion::Stream { status, reader } => Ok(ProxyCompletion::Stream {
                status,
                reader: Box::new(LeasedReader {
                    inner: reader,
                    _lease: lease,
                    _guard: upstream.guard,
                }),
            }),
        }
    }
}

/// Test lock guarding the global [`FleetGpuRegistry`] across parallel unit tests.
pub fn client_registry_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::Mutex;

    #[test]
    fn only_https_domain_authorities_without_userinfo_are_tunnels() {
        for good in [
            "https://tunnel.example/v1",
            "HTTPS://TUNNEL.EXAMPLE.:443?x#y",
            "https://tunnel.example/path@segment",
        ] {
            assert!(is_cloudflare_url(good), "{good}");
        }
        for bad in [
            "http://tunnel.example",
            "https://127.0.0.1?x",
            "https://localhost#x",
            "https://LOCALHOST.:443/",
            "https://peer.ts.net?x",
            "https://PEER.TS.NET.:443/",
            "https://user@[::1]",
            "https://user:pass@tunnel.example",
            "https://@tunnel.example",
            "https://[::1]:443",
            "https://127.1",
            "https://127.0.0.1\\tunnel.example",
            "https://",
            "https://tunnel.example:bad",
            "not a URL",
        ] {
            assert!(!is_cloudflare_url(bad), "{bad}");
        }
    }

    #[derive(Default)]
    struct FakeState {
        tier: String,
        local_ai_on: bool,
        on_battery: bool,
        governor_level: Level,
        paused_for_game: bool,
        total_slots: u32,
        models: Vec<String>,
        base_url: String,
        token: String,
    }

    struct FakeProvider {
        st: Arc<Mutex<FakeState>>,
        epoch: Arc<AtomicU64>,
    }

    impl HostProvider for FakeProvider {
        fn snapshot(&self, sharing_on: bool) -> HostSnapshot {
            let st = self.st.lock().unwrap();
            HostSnapshot {
                sharing_on,
                local_ai_on: st.local_ai_on,
                tier: st.tier.clone(),
                on_battery: st.on_battery,
                governor_level: st.governor_level,
                paused_for_game: st.paused_for_game,
                total_slots: st.total_slots,
                models: st.models.clone(),
            }
        }

        fn live_endpoint(&self) -> Option<UpstreamServer> {
            let st = self.st.lock().unwrap();
            (!st.base_url.is_empty()).then(|| UpstreamServer {
                base_url: st.base_url.clone(),
                token: st.token.clone(),
                slots: st.total_slots,
                default_model: st.models.first().cloned().unwrap_or_else(|| "local".into()),
                guard: None,
            })
        }

        fn acquire_upstream(&self, _: Option<&str>) -> Result<UpstreamServer, String> {
            self.live_endpoint()
                .ok_or_else(|| "no test server".to_string())
        }

        fn preemption_epoch(&self) -> u64 {
            self.epoch.load(Ordering::SeqCst)
        }
    }

    fn base_state() -> Arc<Mutex<FakeState>> {
        Arc::new(Mutex::new(FakeState {
            tier: "T3".into(),
            local_ai_on: true,
            on_battery: false,
            governor_level: Level::Normal,
            paused_for_game: false,
            total_slots: 2,
            models: vec!["gemma-4-26b".into()],
            base_url: String::new(),
            token: "tok-local".into(),
        }))
    }

    #[test]
    fn advertises_only_t2_plus_when_sharing_and_off_on_battery() {
        let st = base_state();
        let epoch = Arc::new(AtomicU64::new(0));
        let gate = HostGate::new(Arc::new(FakeProvider {
            st: st.clone(),
            epoch,
        }));

        // Fleet sharing off -> not advertised.
        assert_eq!(gate.compute_status(false), None);
        // Fleet sharing on at T3 + AC + Normal -> advertised with slot 0 reserved (2 - 1 = 1).
        let status = gate.compute_status(true).unwrap();
        assert_eq!(
            status,
            ComputeStatus {
                tier: "T3".into(),
                models: vec!["gemma-4-26b".into()],
                available_slots: 1,
                busy: false,
                paused_for_game: false,
            }
        );

        // Battery disables advertising AND admission.
        st.lock().unwrap().on_battery = true;
        assert_eq!(gate.compute_status(true), None);
        let err = gate.list_models(true).unwrap_err();
        assert_eq!(err.status, 503);
        assert_eq!(err.error, "host_busy");

        // T1 below T2+ never auto-advertises or admits.
        {
            let mut g = st.lock().unwrap();
            g.on_battery = false;
            g.tier = "T1".into();
        }
        assert_eq!(gate.compute_status(true), None);
        assert_eq!(gate.list_models(true).unwrap_err().status, 503);
    }

    #[test]
    fn governor_non_normal_rejects_and_slot_0_stays_reserved() {
        let st = base_state();
        let epoch = Arc::new(AtomicU64::new(0));
        let gate = HostGate::new(Arc::new(FakeProvider {
            st: st.clone(),
            epoch,
        }));

        // An idle host is the best time to share.
        st.lock().unwrap().governor_level = Level::RampUp;
        let status = gate.compute_status(true).unwrap();
        assert_eq!((status.available_slots, status.busy), (1, false));
        assert!(gate.list_models(true).is_ok());

        for lvl in [Level::Throttle, Level::Unload] {
            st.lock().unwrap().governor_level = lvl;
            let status = gate.compute_status(true).unwrap();
            assert_eq!(status.available_slots, 0);
            assert!(status.busy);
            assert_eq!(status.paused_for_game, lvl == Level::Unload);
            assert_eq!(gate.list_models(true).unwrap_err().status, 503);
        }

        // Only 1 slot -> slot 0 reserved for host chat, 0 remote slots available.
        {
            let mut g = st.lock().unwrap();
            g.governor_level = Level::Normal;
            g.total_slots = 1;
        }
        assert_eq!(gate.compute_status(true).unwrap().available_slots, 0);
        assert_eq!(gate.list_models(true).unwrap_err().status, 503);
    }

    #[test]
    fn active_proxy_request_uses_slot_1_and_aborts_immediately_on_unload() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let st = base_state();
        st.lock().unwrap().base_url = format!("http://127.0.0.1:{port}");
        let epoch = Arc::new(AtomicU64::new(0));
        let gate = Arc::new(HostGate::new(Arc::new(FakeProvider {
            st: st.clone(),
            epoch: epoch.clone(),
        })));

        // First: fast happy-path request verifies `id_slot == 1` (slot 0 never used).
        let (tx_req, rx_req) = std::sync::mpsc::channel::<String>();
        let server_once = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut req_bytes = Vec::new();
            let mut buf = [0u8; 4096];
            while let Ok(n) = sock.read(&mut buf) {
                if n == 0 {
                    break;
                }
                req_bytes.extend_from_slice(&buf[..n]);
                if req_bytes.windows(4).any(|w| w == b"\r\n\r\n") && req_bytes.ends_with(b"}") {
                    break;
                }
            }
            tx_req
                .send(String::from_utf8_lossy(&req_bytes).to_string())
                .unwrap();
            let resp_body =
                r#"{"id":"c1","choices":[{"message":{"role":"assistant","content":"ok"}}]}"#;
            let _ = write!(
                sock,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            let _ = sock.flush();

            // Second connection stalls as a slow inference until aborted by game launch.
            let (mut sock2, _) = listener.accept().unwrap();
            let _ = sock2.read(&mut buf);
            std::thread::sleep(std::time::Duration::from_secs(3));
        });

        let ok = gate
            .proxy_chat(
                true,
                json!({ "messages": [{ "role": "user", "content": "hi" }] }),
            )
            .unwrap();
        let raw_req = rx_req.recv().unwrap();
        assert!(raw_req.contains("\"id_slot\":1"), "{raw_req}");
        match ok {
            ProxyCompletion::Json { status, body } => {
                assert_eq!(status, 200);
                assert_eq!(body["id"], "c1");
            }
            ProxyCompletion::Stream { .. } => panic!("expected json"),
        }

        // Now start a slow proxy request and immediately trigger game launch (Level::Unload).
        let gate2 = Arc::clone(&gate);
        let handle = std::thread::spawn(move || {
            gate2.proxy_chat(
                true,
                json!({ "messages": [{ "role": "user", "content": "slow" }] }),
            )
        });
        std::thread::sleep(std::time::Duration::from_millis(80));
        {
            let mut g = st.lock().unwrap();
            g.governor_level = Level::Unload;
            g.paused_for_game = true;
        }
        epoch.fetch_add(1, Ordering::SeqCst);

        let err = match handle.join().unwrap() {
            Ok(_) => panic!("expected preempted rejection"),
            Err(e) => e,
        };
        assert_eq!(err.status, 503);
        assert_eq!(err.error, "host_busy");
        server_once.join().unwrap();
    }

    #[test]
    fn sampler_observe_preempts_within_one_sample_tick_on_game_or_fullscreen() {
        let _lock = super::super::local_gov::test_lock();
        super::super::local_gov::reset_for_test();
        set_sample_paused_for_game(false);

        let mut sampler = super::super::local_sampler::Sampler::new();
        let e0 = preemption_epoch();
        sampler.observe(
            &nyx_core::local_governor::Signals {
                fullscreen: Some(true),
                ..Default::default()
            },
            1_000,
        );
        assert!(sample_paused_for_game());
        assert!(
            preemption_epoch() > e0,
            "fullscreen start must preempt within 1 sample tick"
        );

        sampler.observe(&nyx_core::local_governor::Signals::default(), 2_000);
        assert!(!sample_paused_for_game());

        let e1 = preemption_epoch();
        sampler.observe(
            &nyx_core::local_governor::Signals {
                game: Some(true),
                ..Default::default()
            },
            3_000,
        );
        assert!(sample_paused_for_game());
        assert_eq!(super::super::local_gov::level(), Level::Unload);
        assert!(
            preemption_epoch() > e1,
            "game start must unload and preempt within 1 sample tick"
        );

        set_sample_paused_for_game(false);
        super::super::local_gov::reset_for_test();
    }
}
