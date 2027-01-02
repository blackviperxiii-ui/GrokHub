//! Devices → Start share: this computer's LAN hub, run in the app itself
//! with the same `grokhub-hub` server and `hub-state.json` the cabin uses, so
//! another computer pairs with either app the same way.
//!
//! Sharing is off at every launch and ends when the app quits. The pairing
//! code lives in memory only: it is never written to `hub-state.json`, never
//! logged and never part of an error text.
//!
//! A computer pairs inside the hub server, with no callback. So the file is
//! written when the paired list is seen to have changed: on the page's poll
//! (`view`) and when the app quits (`save`). Another app on this computer
//! writes the same file; what it saved meanwhile is kept.
//!
//! What a paired computer fetches (the `/sync` share and the `/inhabit`
//! hand-off) lives in memory for one launch and is never written to the
//! file, so no hub started later serves it. A copy an earlier launch left in
//! the file is dropped, and the hub answers nothing while sharing is off.
//!
//! The hub also serves the agent door (`/a2a/v1`), where a paired computer
//! messages the agents the Team page shares with it. Stopping share stops
//! their turns.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use nyx_core::{
    hub_pair_url, load_hub_state, now_ms, pair::pair_code_is_live, pair::start_hub_rotates_pair,
    save_hub_state, state::Peer, HubState, InhabitBundle, DEFAULT_PORT,
};
use nyx_hub::A2aDoor;
use serde::Serialize;

/// One computer paired with this hub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerView {
    /// The paired computer's device id: what tells two with one name apart.
    pub id: String,
    pub name: String,
    /// Unix ms; 0 when it has not called since pairing.
    pub last_seen: u64,
    /// True while sharing is on and a recent heartbeat/call landed within `DEAD_PEER_MS`.
    #[serde(default)]
    pub online: bool,
}

/// A VPN / overlay join address under Other networks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OtherNetworkView {
    pub label: String,
    pub address: String,
}

/// What Devices shows about sharing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareView {
    pub on: bool,
    pub port: u16,
    /// The live pairing code while sharing; empty when none is live.
    pub code: String,
    /// The address the other computer opens, without the code.
    pub address: String,
    /// Tailscale / VPN addresses; empty when none or while off.
    pub other_networks: Vec<OtherNetworkView>,
    /// True when the code is gone because a computer paired with it; false
    /// when it was burned by wrong guesses, or while a code is live.
    pub paired_since_code: bool,
    pub peers: Vec<PeerView>,
    /// User-configured Cloudflare Tunnel HTTPS URL while sharing and away-from-home are enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunnel_url: Option<String>,
}

/// Locally generated pairing QR code for the Share card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareQrView {
    pub uri: String,
    pub svg: String,
    pub code: String,
    pub address: String,
}

/// Incoming mutual-verification pairing handshake shown on the Share host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPairView {
    pub session_id: String,
    pub peer_id: String,
    pub peer_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_os: Option<String>,
    pub state: nyx_core::pair_verify::PairSessionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<nyx_core::pair_verify::VerificationSas>,
    pub local_confirmed: bool,
    pub remote_confirmed: bool,
    pub expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A paired computer as the file knows it: its id and its token. A computer
/// that pairs again keeps its id and gets a new token.
type PeerKey = (String, String);

fn peer_keys(st: &HubState) -> Vec<PeerKey> {
    st.peers
        .iter()
        .map(|p| (p.id.clone(), p.auth_key().to_string()))
        .collect()
}

/// The hand-off the file held at launch. This app never writes it, so a copy
/// in the file is another app's when it differs from this.
#[derive(Default)]
struct Ours {
    inhabit: Option<InhabitBundle>,
}

/// What another app saved to the file since this one read it stays: its
/// paired computers, its inbox where this app holds none, and its inhabit
/// bundle where it isn't the copy dropped at launch.
fn keep_theirs(
    mine: &mut HubState,
    theirs: HubState,
    ours: &Ours,
    saved_ids: &std::collections::HashSet<String>,
) {
    for peer in theirs.peers {
        if !saved_ids.contains(&peer.id) && !mine.peers.iter().any(|p| p.id == peer.id) {
            mine.peers.push(peer);
        }
    }
    if mine.inbox.is_empty() {
        mine.inbox = theirs.inbox;
    }
    if mine.inhabit.is_none() && theirs.inhabit != ours.inhabit {
        mine.inhabit = theirs.inhabit;
    }
    mine.sync_epoch = mine.sync_epoch.max(theirs.sync_epoch);
}

/// Who this hub is, whether it is sharing, and who is paired with it.
#[derive(Debug, Clone)]
pub struct HubPeers {
    pub sharing: bool,
    pub device_id: String,
    pub device_name: String,
    pub peers: Vec<Peer>,
}

pub struct HubShare {
    hub: Arc<Mutex<HubState>>,
    path: PathBuf,
    /// Serializes load-merge-save in `persist()` so concurrent writes never interleave.
    persist_lock: Mutex<()>,
    /// The paired computers as the file last had them from this app.
    saved: Mutex<Vec<PeerKey>>,
    /// The share and hand-off the file held at launch.
    ours: Ours,
    /// The paired computers when the current pairing code was made. A code
    /// that is gone was used if the list changed since, and burned otherwise.
    at_code: Mutex<Vec<PeerKey>>,
    /// The port the listener is bound to, once it is.
    bound: Mutex<Option<u16>>,
    /// Handle for a stoppable `nyx-hub` listener started with `persist_tls_in_dir`.
    server_handle: Mutex<Option<nyx_hub::ServerHandle>>,
    /// Starts the listener on a port (0 for any free one), with the agent
    /// door when there is one; the app uses the real hub, tests use loopback.
    bind: Bind,
    /// When true, `ensure_bound` uses `nyx_hub::serve_lan_with_dir` with `config_dir()`.
    persist_tls_in_dir: bool,
    /// This computer's LAN address.
    lan: fn() -> Option<IpAddr>,
    /// Where paired computers message shared agents. It must be in place
    /// before the listener starts.
    door: Option<Arc<A2aDoor>>,
    /// Keychain backend used to delete a revoked peer's E2EE sync root key.
    sync_keys: Option<nyx_hub::SyncKeyBackend>,
    /// Last startup legacy snapshot cleanup error, cleared once retry succeeds.
    snapshot_cleanup_error: Mutex<Option<String>>,
}

type Bind = fn(Arc<Mutex<HubState>>, u16, Option<Arc<A2aDoor>>) -> Result<u16, String>;

/// Preferred Fleet share LAN IP: real adapter with a gateway, not VPN overlays.
fn share_lan_ip() -> Option<IpAddr> {
    nyx_core::live_primary_ip()?.parse().ok()
}

fn peer_views(st: &HubState) -> Vec<PeerView> {
    let now = now_ms();
    st.peers
        .iter()
        .map(|p| {
            let online = st.sharing
                && p.last_heartbeat_ms > 0
                && nyx_core::fleet::peer_online(None, p.last_heartbeat_ms, now);
            PeerView {
                id: p.id.clone(),
                name: p.name.clone(),
                last_seen: p.last_seen,
                online,
            }
        })
        .collect()
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl HubShare {
    /// The hub as the config folder has it: its paired computers stay, and its
    /// identity public key is loaded from the OS keychain (private key stays
    /// in the keychain). Call [`Self::resume`] after `open` to restore paired
    /// peer listening across restarts/crashes/reboots.
    pub fn open(config_dir: &Path, door: Arc<A2aDoor>) -> Self {
        let mut share = Self {
            door: Some(door),
            persist_tls_in_dir: true,
            sync_keys: Some(Arc::new(nyx_agent::fleet_keys::os_backend())),
            ..Self::with(config_dir, nyx_hub::serve_lan_with, share_lan_ip)
        };
        share.load_identity_public_key();
        share
    }

    /// Headless hub for `--fleet-service` (no `A2aDoor`).
    pub fn open_headless(config_dir: &Path) -> Self {
        let mut share = Self {
            persist_tls_in_dir: true,
            sync_keys: Some(Arc::new(nyx_agent::fleet_keys::os_backend())),
            ..Self::with(config_dir, nyx_hub::serve_lan_with, share_lan_ip)
        };
        share.load_identity_public_key();
        share
    }

    fn load_identity_public_key(&mut self) {
        if cfg!(test) {
            return;
        }
        let backend = nyx_agent::fleet_keys::os_backend();
        if let Ok(id) = nyx_agent::fleet_keys::ensure_identity(&backend) {
            lock(&self.hub).identity_public_key = Some(id.public_key_hex);
        }
    }

    /// The hub on loopback, on any free port, for tests elsewhere in the app.
    #[cfg(test)]
    pub(crate) fn on_loopback(config_dir: &Path) -> Self {
        fn bind(
            state: Arc<Mutex<HubState>>,
            _port: u16,
            door: Option<Arc<A2aDoor>>,
        ) -> Result<u16, String> {
            nyx_hub::serve_background_with(state, 0, door)
        }
        fn none() -> Option<IpAddr> {
            None
        }
        Self::with(config_dir, bind, none)
    }

    fn with(config_dir: &Path, bind: Bind, lan: fn() -> Option<IpAddr>) -> Self {
        let path = config_dir.join("hub-state.json");
        let purge = nyx_core::state::purge_legacy_hub_snapshots(&path);
        let cleanup_err = purge.failed.into_iter().next();
        if let Some(ref err) = cleanup_err {
            eprintln!("hub: {err}");
        }
        let mut state = load_hub_state(&path).unwrap_or_else(|| {
            let mut fresh = HubState::empty();
            // A computer that only joined keeps the id it paired under.
            if let Some(id) = nyx_core::mesh_collections::local_hub_device_id(config_dir) {
                fresh.device_id = id;
            }
            fresh
        });
        state.sharing = false;
        state.pair = None;
        // A hand-off from an earlier launch is old news and nobody asked to
        // send it again.
        let ours = Ours {
            inhabit: state.inhabit.take(),
        };
        let peers = peer_keys(&state);
        Self {
            hub: Arc::new(Mutex::new(state)),
            path,
            persist_lock: Mutex::new(()),
            saved: Mutex::new(peers.clone()),
            ours,
            at_code: Mutex::new(peers),
            bound: Mutex::new(None),
            server_handle: Mutex::new(None),
            bind,
            persist_tls_in_dir: false,
            lan,
            door: None,
            sync_keys: None,
            snapshot_cleanup_error: Mutex::new(cleanup_err),
        }
    }

    fn config_dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    /// Start share: listens on the LAN and mints a pairing code when none is live.
    pub fn start(&self) -> Result<ShareView, String> {
        let port = self.ensure_bound()?;
        let (name, device_id, key_fp) = {
            let mut st = lock(&self.hub);
            st.sharing = true;
            st.port = port;
            if start_hub_rotates_pair(st.pair.as_ref().map(|p| p.expires_at), now_ms()) {
                self.rotate(&mut st);
            }
            let key_fp = st
                .identity_public_key
                .as_deref()
                .map(nyx_core::fleet_reconnect::key_fingerprint);
            (st.device_name.clone(), st.device_id.clone(), key_fp)
        };
        self.persist();
        self.publish_mdns(&name, port, Some(&device_id), key_fp.as_deref());
        Ok(self.view())
    }

    /// Resume listening for already-paired peers at startup (after app restart,
    /// crash, update, or reboot) WITHOUT opening a pairing code. No-op when no
    /// peers are paired.
    pub fn resume(&self) -> Result<bool, String> {
        if lock(&self.hub).peers.is_empty() {
            return Ok(false);
        }
        let port = self.ensure_bound()?;
        let (name, device_id, key_fp) = {
            let mut st = lock(&self.hub);
            st.sharing = true;
            st.pair = None;
            st.port = port;
            let key_fp = st
                .identity_public_key
                .as_deref()
                .map(nyx_core::fleet_reconnect::key_fingerprint);
            (st.device_name.clone(), st.device_id.clone(), key_fp)
        };
        self.publish_mdns(&name, port, Some(&device_id), key_fp.as_deref());
        Ok(true)
    }

    /// Resume listening as a stoppable server for `--fleet-service` so it can
    /// cleanly release port 18766 when the GUI shell starts.
    pub fn resume_stoppable(&self) -> Result<Option<nyx_hub::ServerHandle>, String> {
        if lock(&self.hub).peers.is_empty() {
            return Ok(None);
        }
        let want = lock(&self.hub).port;
        let want = if want == 0 { DEFAULT_PORT } else { want };
        let handle = nyx_hub::serve_lan_stoppable_with_dir(
            self.hub.clone(),
            want,
            self.door.clone(),
            self.config_dir(),
        )?;
        let port = handle.port();
        *lock(&self.bound) = Some(port);
        let (name, device_id, key_fp) = {
            let mut st = lock(&self.hub);
            st.sharing = true;
            st.pair = None;
            st.port = port;
            let key_fp = st
                .identity_public_key
                .as_deref()
                .map(nyx_core::fleet_reconnect::key_fingerprint);
            (st.device_name.clone(), st.device_id.clone(), key_fp)
        };
        self.publish_mdns(&name, port, Some(&device_id), key_fp.as_deref());
        Ok(Some(handle))
    }

    fn ensure_bound(&self) -> Result<u16, String> {
        let mut bound = lock(&self.bound);
        if let Some(port) = *bound {
            return Ok(port);
        }
        let want = lock(&self.hub).port;
        let want = if want == 0 { DEFAULT_PORT } else { want };
        let res = if self.persist_tls_in_dir {
            self.listen(want)
        } else {
            (self.bind)(self.hub.clone(), want, self.door.clone())
        };
        let port = res.map_err(|e| {
            if nyx_core::pair::lan_bind_in_use(&e) {
                format!(
                    "Port {want} is already in use. Stop the other hub on this computer, then try again."
                )
            } else {
                "Sharing could not start on this computer's network.".to_string()
            }
        })?;
        *bound = Some(port);
        Ok(port)
    }

    fn listen(&self, port: u16) -> Result<u16, String> {
        let handle = nyx_hub::serve_lan_stoppable_with_dir(
            self.hub.clone(),
            port,
            self.door.clone(),
            self.config_dir(),
        )?;
        let port = handle.port();
        *lock(&self.server_handle) = Some(handle);
        Ok(port)
    }

    /// Move the listener to the address the LAN setting now asks for, on the
    /// same port. Sharing, the pairing code and the paired computers stay. A
    /// listener left over from stopped sharing is closed, so the next start
    /// opens it on the right address.
    pub fn rebind(&self) -> Result<(), String> {
        let want = nyx_core::fleet_lan::bind_ip_for(self.config_dir());
        {
            let mut bound = lock(&self.bound);
            let (sharing, port) = {
                let st = lock(&self.hub);
                (st.sharing, st.port)
            };
            let mut handle = lock(&self.server_handle);
            match handle.take() {
                Some(current) if current.bind_ip() == want => {
                    *handle = Some(current);
                    return Ok(());
                }
                Some(old) => {
                    old.stop();
                    *bound = None;
                }
                // Sharing with no listener means an earlier rebind failed.
                None if self.persist_tls_in_dir && bound.is_none() => {}
                None => return Ok(()),
            }
            drop(handle);
            if !sharing {
                return Ok(());
            }
            *bound = Some(self.listen(port).map_err(|e| {
                eprintln!("hub: {e}");
                format!("Sharing could not open port {port} on this computer's network.")
            })?);
        }
        self.refresh_mdns_on_network_change();
        Ok(())
    }

    /// Re-advertise mDNS when sharing is active and the host's IP/network changed.
    pub fn refresh_mdns_on_network_change(&self) {
        let Some(port) = *lock(&self.bound) else {
            return;
        };
        let (sharing, name, device_id, key_fp) = {
            let st = lock(&self.hub);
            let key_fp = st
                .identity_public_key
                .as_deref()
                .map(nyx_core::fleet_reconnect::key_fingerprint);
            (
                st.sharing,
                st.device_name.clone(),
                st.device_id.clone(),
                key_fp,
            )
        };
        if sharing {
            self.publish_mdns(&name, port, Some(&device_id), key_fp.as_deref());
        }
    }

    /// This hub's port and TLS certificate fingerprint while it shares on the
    /// network, for a mesh-link advert. `None` while sharing is off or the hub
    /// only listens on this computer.
    pub fn mesh_endpoint(&self) -> Option<(u16, String)> {
        if !self.persist_tls_in_dir
            || !lock(&self.hub).sharing
            || !nyx_core::fleet_lan::lan_bind_allowed(self.config_dir())
        {
            return None;
        }
        let port = (*lock(&self.bound))?;
        let fp = lock(&self.server_handle)
            .as_ref()?
            .cert_fingerprint()
            .to_string();
        Some((port, fp))
    }

    /// This computer's LAN address, as Start share shows it.
    pub fn lan_ip(&self) -> Option<IpAddr> {
        (self.lan)()
    }

    /// Open this hub to a computer this one joined, under the token both
    /// derive from the pairing (a mesh link, sync only). Returns whether the
    /// peer list changed.
    pub fn ensure_mesh_peer(&self, id: &str, name: &str, token: &str) -> bool {
        let changed = lock(&self.hub).ensure_link_peer(id, name, token, nyx_core::now_ms());
        if changed {
            self.recheck();
            self.persist();
        }
        changed
    }

    /// Whether `id` is a mesh-link peer this hub opened (not a code pairing).
    pub fn is_mesh_peer(&self, id: &str) -> bool {
        lock(&self.hub).is_link_peer(id)
    }

    /// Whether `id` is a paired computer on this hub.
    pub fn has_peer(&self, id: &str) -> bool {
        lock(&self.hub).peers.iter().any(|p| p.id == id)
    }

    /// Forget a paired peer on explicit unpair, revoke its bearer token and
    /// E2EE sync key, and rotate `sync_epoch`.
    pub fn unpair_peer(&self, peer_id: &str) -> Result<ShareView, String> {
        let removed = lock(&self.hub).unpair_peer(peer_id);
        if !removed {
            return Err("That computer is not paired.".into());
        }
        let key_err = self.sync_keys.as_ref().and_then(|backend| {
            nyx_agent::fleet_keys::store_sync_root_key(&**backend, peer_id, None).err()
        });
        self.recheck();
        self.persist();
        if let Some(err) = key_err {
            return Err(err);
        }
        Ok(self.view())
    }

    /// Stop sharing: the pairing code goes, so no new computer can pair,
    /// and the paired computers' turns with shared agents stop.
    pub fn stop(&self) -> ShareView {
        nyx_core::stop_advertise();
        {
            let mut st = lock(&self.hub);
            st.sharing = false;
            st.pair = None;
        }
        self.recheck();
        self.persist();
        self.view()
    }

    /// Stops sharing AND tears down any stoppable `nyx-hub` listener handle.
    pub fn stop_listener(&self) -> ShareView {
        let _ = self.stop();
        if let Some(handle) = lock(&self.server_handle).take() {
            handle.stop();
        }
        *lock(&self.bound) = None;
        self.view()
    }

    fn publish_mdns(&self, name: &str, port: u16, device_id: Option<&str>, key_fp: Option<&str>) {
        if self.persist_tls_in_dir && !nyx_core::fleet_lan::lan_bind_allowed(self.config_dir()) {
            return;
        }
        let Some(ip) = (self.lan)().map(|ip| ip.to_string()) else {
            return;
        };
        if let Err(e) = nyx_core::advertise_share_with_identity(name, &ip, port, device_id, key_fp)
        {
            eprintln!("fleet share mDNS: {e}");
        }
    }

    /// The agent door looks again at who may reach which agent and stops
    /// the turns of computers that no longer may: after sharing stops and
    /// after the Team page saves or removes an agent. It takes the hub
    /// lock, so never call it while holding that.
    pub fn recheck(&self) {
        if let Some(door) = &self.door {
            door.recheck(&self.hub);
        }
    }

    /// A new pairing code, once the old one is used or expired.
    pub fn new_code(&self) -> ShareView {
        {
            let mut st = lock(&self.hub);
            if st.sharing {
                self.rotate(&mut st);
            }
        }
        self.view()
    }

    /// A new code, and the paired list it starts from.
    fn rotate(&self, st: &mut HubState) {
        st.rotate_pair();
        *lock(&self.at_code) = peer_keys(st);
    }

    /// What Devices shows. Saves a pairing made since the last look, so it
    /// writes a file then: call it off the main thread.
    pub fn view(&self) -> ShareView {
        let view = self.read();
        self.save();
        view
    }

    fn read(&self) -> ShareView {
        let port = lock(&self.bound).unwrap_or(DEFAULT_PORT);
        let mut st = lock(&self.hub);
        // An unused code that ran out is replaced, as the cabin's Devices
        // page does: a share nobody touched always has a code to pair with.
        let ran_out = st
            .pair
            .as_ref()
            .is_some_and(|p| !pair_code_is_live(p.expires_at, now_ms()));
        if st.sharing && ran_out {
            self.rotate(&mut st);
        }
        let code = st
            .pair
            .as_ref()
            .filter(|p| st.sharing && pair_code_is_live(p.expires_at, now_ms()))
            .map(|p| p.code.clone())
            .unwrap_or_default();
        let paired_since_code =
            st.sharing && code.is_empty() && peer_keys(&st) != *lock(&self.at_code);
        let allow_lan =
            !self.persist_tls_in_dir || nyx_core::fleet_lan::lan_bind_allowed(self.config_dir());
        let lan = if allow_lan {
            (self.lan)().map(|ip| ip.to_string())
        } else {
            None
        };
        let (address, other_networks) = if st.sharing {
            let primary = hub_pair_url(port, lan.as_deref());
            let others = if lan.is_some() {
                nyx_core::share_addresses(port)
                    .1
                    .into_iter()
                    .map(|n| OtherNetworkView {
                        label: n.label,
                        address: n.address,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            (primary, others)
        } else {
            (String::new(), Vec::new())
        };
        let remote = nyx_core::fleet_remote::load_remote_settings(
            self.path.parent().unwrap_or(Path::new("")),
        );
        let tunnel_url = (st.sharing && remote.away_from_home && remote.tunnel_enabled)
            .then_some(remote.tunnel_hostname)
            .flatten();
        ShareView {
            on: st.sharing,
            port,
            code,
            address,
            other_networks,
            paired_since_code,
            peers: peer_views(&st),
            tunnel_url,
        }
    }

    /// Locally generated pairing QR SVG and `nyx-pair://v1?...` URI (zero external calls).
    pub fn share_qr(&self) -> Result<ShareQrView, String> {
        let view = self.read();
        if !view.on || view.code.is_empty() || view.address.is_empty() {
            return Err("Start sharing to generate a pairing QR code.".into());
        }
        let hub_id = lock(&self.hub).device_id.clone();
        let cert_fp = self.mesh_endpoint().map(|(_, fp)| fp);
        let uri = nyx_core::pair_verify::encode_pair_qr_payload(
            &view.address,
            &view.code,
            Some(&hub_id),
            cert_fp.as_deref(),
        )?;
        let svg = nyx_core::pair_verify::render_pair_qr_svg(&uri)?;
        Ok(ShareQrView {
            uri,
            svg,
            code: view.code,
            address: view.address,
        })
    }

    /// Current incoming mutual-verification pairing session, if any.
    pub fn pending_pair_view(&self) -> Option<PendingPairView> {
        let st = lock(&self.hub);
        let p = st.pending_pair.as_ref()?;
        let state = if nyx_core::now_ms() >= p.expires_at {
            nyx_core::pair_verify::PairSessionState::Expired
        } else if p.local_confirmed && p.remote_confirmed {
            nyx_core::pair_verify::PairSessionState::Paired
        } else {
            p.state
        };
        Some(PendingPairView {
            session_id: p.session_id.clone(),
            peer_id: p.peer_id.clone(),
            peer_name: p.peer_name.clone(),
            peer_os: p.peer_os.clone(),
            state,
            verification: Some(p.sas.clone()),
            local_confirmed: p.local_confirmed,
            remote_confirmed: p.remote_confirmed,
            expires_at: p.expires_at,
            error: None,
        })
    }

    /// Confirm (`accept = true`) or reject/cancel (`accept = false`) an incoming
    /// mutual-verification pairing handshake. Leaving `pending_pair` in place on
    /// accept allows the joining peer's `/v1/pair/verify` call to finalize and
    /// receive its bearer token.
    pub fn confirm_pending_pair(
        &self,
        session_id: &str,
        accept: bool,
    ) -> Result<Option<PendingPairView>, String> {
        let out = {
            let mut st = lock(&self.hub);
            if accept {
                if !st.confirm_pending_pair_local(session_id) {
                    return Err("Pairing verification session is missing or expired.".into());
                }
                st.pending_pair.as_ref().map(|p| PendingPairView {
                    session_id: p.session_id.clone(),
                    peer_id: p.peer_id.clone(),
                    peer_name: p.peer_name.clone(),
                    peer_os: p.peer_os.clone(),
                    state: if p.local_confirmed && p.remote_confirmed {
                        nyx_core::pair_verify::PairSessionState::Paired
                    } else {
                        p.state
                    },
                    verification: Some(p.sas.clone()),
                    local_confirmed: p.local_confirmed,
                    remote_confirmed: p.remote_confirmed,
                    expires_at: p.expires_at,
                    error: None,
                })
            } else {
                st.reject_pending_pair_local(session_id);
                None
            }
        };
        self.save();
        crate::hub_join::emit_sync_status(self.config_dir(), true);
        Ok(out)
    }

    /// The paired computers, as the Team page's share list shows them.
    /// Memory only.
    pub fn computers(&self) -> Vec<PeerView> {
        peer_views(&lock(&self.hub))
    }

    /// Whether sharing is on, and the newest frame a paired computer sent,
    /// with the time it came. Memory only: writes no file.
    pub fn glance(&self) -> (bool, Option<(String, u64)>) {
        // Only the Arc is cloned under the lock, as the hub's own GET frame
        // does: a 400 KB copy would hold up the LAN server meanwhile.
        let (sharing, frame) = {
            let st = lock(&self.hub);
            (st.sharing, st.last_frame.clone())
        };
        (sharing, frame.map(|f| (f.data_url.clone(), f.at)))
    }

    /// Who is paired, and whether sharing is on. Memory only.
    pub fn peers(&self) -> HubPeers {
        let st = lock(&self.hub);
        HubPeers {
            sharing: st.sharing,
            device_id: st.device_id.clone(),
            device_name: st.device_name.clone(),
            peers: st.peers.clone(),
        }
    }

    /// Live host compute status for `MachineCard` / `/v1/fleet` (present when
    /// Fleet share is active on a `T2+`/`T3+` AC host). Memory only.
    pub fn compute_status(&self) -> Option<nyx_core::fleet::ComputeStatus> {
        let sharing = lock(&self.hub).sharing;
        nyx_agent::route::fleet_compute::os_door(self.config_dir()).compute_status(sharing)
    }

    /// This hub's id and name, and the last machine card from each paired
    /// computer. Memory only.
    pub fn fleet(&self) -> (String, String, Vec<nyx_core::fleet::MachineCard>) {
        let st = lock(&self.hub);
        (
            st.device_id.clone(),
            st.device_name.clone(),
            st.fleet.clone(),
        )
    }

    /// Like [`Self::fleet`], plus each peer's latest heartbeat timestamp.
    pub fn fleet_with_liveness(
        &self,
    ) -> (
        String,
        String,
        Vec<nyx_core::fleet::MachineCard>,
        Vec<(String, u64)>,
    ) {
        let st = lock(&self.hub);
        let heartbeats = st
            .peers
            .iter()
            .map(|p| (p.id.clone(), p.last_heartbeat_ms))
            .collect();
        (
            st.device_id.clone(),
            st.device_name.clone(),
            st.fleet.clone(),
            heartbeats,
        )
    }

    /// Last startup legacy snapshot cleanup error, if any.
    pub fn snapshot_cleanup_error(&self) -> Option<String> {
        lock(&self.snapshot_cleanup_error).clone()
    }

    /// Retry purging legacy plaintext snapshots from `hub-state.json` and
    /// app-managed backup/temp copies.
    pub fn retry_snapshot_cleanup(&self) -> Result<(), String> {
        let purge = nyx_core::state::purge_legacy_hub_snapshots(&self.path);
        let err = purge.failed.into_iter().next();
        *lock(&self.snapshot_cleanup_error) = err.clone();
        match err {
            Some(why) => Err(why),
            None => Ok(()),
        }
    }

    /// `/inhabit`: the hand-off one paired computer claims once. Memory only.
    pub fn stage(&self, bundle: InhabitBundle) {
        lock(&self.hub).inhabit = Some(bundle);
    }

    /// Drop any staged `/inhabit` hand-off from this launch. Sharing and
    /// pairing stay as they are.
    pub fn drop_published(&self) {
        lock(&self.hub).inhabit = None;
    }

    /// Writes the file when a computer paired since the last write, and
    /// nothing otherwise. The page's poll and the app quitting both call it.
    pub fn save(&self) {
        let now = peer_keys(&lock(&self.hub));
        let changed = now != *lock(&self.saved);
        if changed {
            self.persist();
        }
    }

    /// Writes the hub's file without the pairing code, the sharing flag, or
    /// the `/inhabit` hand-off.
    fn persist(&self) {
        let _persist = lock(&self.persist_lock);
        if lock(&self.snapshot_cleanup_error).is_some() {
            let purge = nyx_core::state::purge_legacy_hub_snapshots(&self.path);
            if purge.failed.is_empty() {
                *lock(&self.snapshot_cleanup_error) = None;
            }
        }
        let mut disk = lock(&self.hub).clone();
        disk.pair = None;
        disk.sharing = false;
        disk.inhabit = None;
        let mine = peer_keys(&disk);
        let saved_ids: std::collections::HashSet<String> =
            lock(&self.saved).iter().map(|(id, _)| id.clone()).collect();
        if let Some(theirs) = load_hub_state(&self.path) {
            keep_theirs(&mut disk, theirs, &self.ours, &saved_ids);
        }
        if save_hub_state(&self.path, &disk).is_ok() {
            *lock(&self.saved) = mine;
        }
    }
}

/// The chat's device glance, as the cabin's: "Sharing" while this
/// computer's hub is on, or the newest screenshot otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceGlance {
    pub sharing: bool,
    /// The newest frame as a `data:image/...;base64,` URL, checked by
    /// [`nyx_core::store_frame`]; `None` when there is none.
    pub frame: Option<String>,
}

/// None when sharing is off and no frame is held: the glance stays hidden.
/// Of `frames`, the newest one that is a whole image under the frame cap wins.
pub fn device_glance(
    sharing: bool,
    frames: impl IntoIterator<Item = (String, u64)>,
) -> Option<DeviceGlance> {
    let mut frames: Vec<(String, u64)> = frames.into_iter().collect();
    frames.sort_by_key(|f| std::cmp::Reverse(f.1));
    let frame = frames
        .into_iter()
        .find_map(|(url, at)| nyx_core::store_frame(&url, at))
        .map(|f| f.data_url);
    if !sharing && frame.is_none() {
        return None;
    }
    Some(DeviceGlance { sharing, frame })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::a2a::Outcome;
    use nyx_core::agent_team::{Kind, Profile, TeamFile, VERSION};
    use serde_json::Value;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    use std::time::{Duration, Instant};

    #[test]
    fn startup_purges_persisted_legacy_snapshot_and_preserves_peers() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-hub-share-purge-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hub-state.json");
        let mut st = HubState::empty();
        st.peers
            .push(nyx_core::state::Peer::new("desk-2", "Desk", "t-desk", 5));
        let mut raw = serde_json::to_value(nyx_core::state::state_for_disk(&st)).unwrap();
        raw["snapshot"] = serde_json::json!({ "threads": [{ "id": "old-secret-thread" }] });
        std::fs::write(&path, serde_json::to_string_pretty(&raw).unwrap()).unwrap();

        let share = HubShare::on_loopback(&dir);
        assert!(share.snapshot_cleanup_error().is_none());
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(!after.contains("old-secret-thread"));
        assert!(!after.contains("\"snapshot\""));
        let peers = share.view().peers;
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].id, "desk-2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn loopback(
        state: Arc<Mutex<HubState>>,
        _port: u16,
        door: Option<Arc<A2aDoor>>,
    ) -> Result<u16, String> {
        nyx_hub::serve_background_with(state, 0, door)
    }

    fn no_lan() -> Option<IpAddr> {
        None
    }

    fn lan() -> Option<IpAddr> {
        Some("192.168.1.20".parse().unwrap())
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hub-share-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const PNG: &str = "data:image/png;base64,iVBORw0KGgo=";
    const JPG: &str = "data:image/jpeg;base64,/9j/4AA=";

    #[test]
    fn the_device_glance_hides_until_sharing_or_a_frame() {
        assert_eq!(device_glance(false, []), None);
        // Not an image, or past the cap: as if no frame came.
        let huge = format!("data:image/png;base64,{}", "A".repeat(nyx_core::FRAME_CAP));
        assert_eq!(
            device_glance(
                false,
                [
                    ("https://example.com/a.png".to_string(), 9),
                    ("data:text/html;base64,PGI+".to_string(), 8),
                    (huge, 7),
                ]
            ),
            None
        );
        assert_eq!(
            device_glance(true, []),
            Some(DeviceGlance {
                sharing: true,
                frame: None
            })
        );
    }

    #[test]
    fn the_device_glance_shows_the_newest_whole_frame() {
        let got = device_glance(
            false,
            [
                (PNG.to_string(), 100),
                (JPG.to_string(), 300),
                ("data:image/png;base64,***".to_string(), 500),
            ],
        );
        assert_eq!(
            got,
            Some(DeviceGlance {
                sharing: false,
                frame: Some(JPG.to_string())
            })
        );
        let json = serde_json::to_value(got.unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({ "sharing": false, "frame": JPG }));
    }

    #[test]
    fn the_glance_reads_sharing_and_a_paired_computers_frame() {
        let dir = temp("glance");
        let share = HubShare::with(&dir, loopback, no_lan);
        assert_eq!(share.glance(), (false, None));
        lock(&share.hub).store_frame(PNG);
        let (on, frame) = share.glance();
        assert!(!on);
        assert_eq!(frame.map(|(url, _)| url), Some(PNG.to_string()));
        share.start().unwrap();
        assert!(share.glance().0);
        share.stop();
        assert!(!share.glance().0);
    }

    #[derive(Debug)]
    struct TestAcceptAnyCert;

    impl rustls::client::danger::ServerCertVerifier for TestAcceptAnyCert {
        fn verify_server_cert(
            &self,
            _: &rustls::pki_types::CertificateDer<'_>,
            _: &[rustls::pki_types::CertificateDer<'_>],
            _: &rustls::pki_types::ServerName<'_>,
            _: &[u8],
            _: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &rustls::pki_types::CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(
            &self,
            _: &[u8],
            _: &rustls::pki_types::CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            #[allow(deprecated)]
            rustls::crypto::ring::default_provider()
                .signature_verification_algorithms
                .supported_schemes()
        }
    }

    fn tls_raw(port: u16, req: &str) -> String {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = Arc::new(
            rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(TestAcceptAnyCert))
                .with_no_client_auth(),
        );
        let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
        let conn = rustls::ClientConnection::new(cfg, name).unwrap();
        let sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut tls = rustls::StreamOwned::new(conn, sock);
        tls.write_all(req.as_bytes()).unwrap();
        tls.flush().unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match tls.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => panic!("tls read failed: {e}"),
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn pair(port: u16, code: &str, name: &str) -> (u16, String) {
        let body = format!(r#"{{"code":"{code}","deviceId":"laptop-1","deviceName":"{name}"}}"#);
        let out = tls_raw(
            port,
            &format!(
                "POST /v1/pair HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        let status = out.split(' ').nth(1).unwrap().parse().unwrap();
        (status, out)
    }

    #[test]
    fn sharing_is_off_until_started_and_start_makes_a_code() {
        let dir = temp("start");
        let share = HubShare::with(&dir, loopback, lan);
        let off = share.view();
        assert!(!off.on);
        assert_eq!(off.code, "");
        assert_eq!(off.address, "");
        let on = share.start().unwrap();
        assert!(on.on);
        assert_eq!(on.code.len(), 7);
        assert_eq!(on.address, format!("https://192.168.1.20:{}", on.port));
        assert_ne!(on.port, 0);
    }

    #[test]
    fn a_pairing_round_trip_adds_the_peer_and_a_wrong_code_is_refused() {
        let dir = temp("pair");
        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        assert_eq!(on.address, format!("https://127.0.0.1:{}", on.port));

        let (status, body) = pair(on.port, "AAAAAA", "Laptop");
        assert_eq!(status, 403, "{body}");
        assert!(body.contains("Pairing code does not match."));
        assert!(share.view().peers.is_empty());

        let (status, body) = pair(on.port, &on.code, "Laptop");
        assert_eq!(status, 200, "{body}");
        assert!(body.contains(r#""ok":true"#));
        assert!(body.contains("certFingerprint"));
        let peers = share.view().peers;
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].name, "Laptop");
        assert_eq!(peers[0].id, "laptop-1");
    }

    #[test]
    fn a_computer_paired_while_sharing_is_still_paired_after_a_new_launch_without_stop() {
        let dir = temp("nostop");
        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        assert_eq!(pair(on.port, &on.code, "Laptop").0, 200);
        // The page's next 15 second poll.
        assert_eq!(share.view().peers.len(), 1);
        drop(share);

        let next = HubShare::with(&dir, loopback, no_lan);
        let peers = next.view().peers;
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].name, "Laptop");
    }

    #[test]
    fn quitting_right_after_a_pairing_saves_it() {
        let dir = temp("quit");
        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        assert_eq!(pair(on.port, &on.code, "Laptop").0, 200);
        share.save();
        drop(share);

        let raw = std::fs::read_to_string(dir.join("hub-state.json")).unwrap();
        assert!(
            !raw.contains(&on.code),
            "the pairing code was written to disk"
        );
        assert!(raw.contains(r#""sharing": false"#));
        let next = HubShare::with(&dir, loopback, no_lan);
        assert_eq!(next.view().peers.len(), 1);
    }

    #[test]
    fn quitting_without_a_new_pairing_writes_nothing() {
        let dir = temp("quiet");
        let share = HubShare::with(&dir, loopback, no_lan);
        assert!(share.view().peers.is_empty());
        share.save();
        assert!(!dir.join("hub-state.json").exists());
    }

    #[test]
    fn a_peer_another_app_saved_meanwhile_is_kept() {
        let dir = temp("meanwhile");
        let path = dir.join("hub-state.json");
        let share = HubShare::with(&dir, loopback, no_lan);
        // Another process pairs a computer after this app launched.
        let mut theirs = HubState::empty();
        theirs
            .peers
            .push(nyx_core::state::Peer::new("desk-2", "Desk", "t-desk", 5));
        save_hub_state(&path, &theirs).unwrap();

        let on = share.start().unwrap();
        let disk = load_hub_state(&path).unwrap();
        assert_eq!(disk.peers.len(), 1);
        assert_eq!(disk.peers[0].id, "desk-2");
        assert!(disk.peers[0].token.is_empty());
        assert!(disk.peers[0].matches_token("t-desk"));

        assert_eq!(pair(on.port, &on.code, "Laptop").0, 200);
        share.view();
        let disk = load_hub_state(&path).unwrap();
        let ids: Vec<&str> = disk.peers.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["laptop-1", "desk-2"]);
    }

    fn get_status(port: u16, path: &str, token: &str) -> (u16, serde_json::Value) {
        let out = tls_raw(
            port,
            &format!(
                "GET {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        );
        let status = out.split(' ').nth(1).unwrap().parse().unwrap();
        let body = serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        (status, body)
    }

    fn get(port: u16, path: &str, token: &str) -> serde_json::Value {
        get_status(port, path, token).1
    }

    fn bundle(soul: &str) -> InhabitBundle {
        InhabitBundle {
            soul: soul.into(),
            to_id: Some("desk-2".into()),
            ..Default::default()
        }
    }

    #[test]
    fn a_share_or_hand_off_from_an_earlier_launch_is_never_served_again() {
        let dir = temp("stale");
        let path = dir.join("hub-state.json");
        let mut before = HubState::empty();
        before
            .peers
            .push(nyx_core::state::Peer::new("desk-2", "Desk", "t-desk", 5));
        before.inhabit = Some(bundle("old soul"));
        let mut raw = serde_json::to_value(nyx_core::state::state_for_disk(&before)).unwrap();
        raw["snapshot"] = serde_json::json!({ "threads": ["old chat"] });
        std::fs::write(&path, serde_json::to_string_pretty(&raw).unwrap()).unwrap();

        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        assert_eq!(get_status(on.port, "/v1/snapshot", "t-desk").0, 410);
        assert_eq!(
            get(on.port, "/v1/inhabit", "t-desk"),
            serde_json::json!({ "ok": true, "bundle": null })
        );
        let disk_raw = std::fs::read_to_string(&path).unwrap();
        assert!(!disk_raw.contains("old chat"));
        assert!(!disk_raw.contains("\"snapshot\""));
        let disk = load_hub_state(&path).unwrap();
        assert!(disk.inhabit.is_none());
        assert_eq!(disk.peers[0].id, "desk-2");
    }

    fn desk_saved(path: &Path) {
        let mut before = HubState::empty();
        before
            .peers
            .push(nyx_core::state::Peer::new("desk-2", "Desk", "t-desk", 5));
        save_hub_state(path, &before).unwrap();
    }

    #[test]
    fn a_hand_off_never_reaches_the_file() {
        let dir = temp("memory-only");
        let path = dir.join("hub-state.json");
        desk_saved(&path);
        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        share.stage(bundle("stay kind"));
        // Claimed once, then one left unclaimed.
        assert_eq!(
            get(on.port, "/v1/inhabit", "t-desk")["bundle"]["soul"],
            "stay kind"
        );
        share.stage(bundle("left for later"));
        // Every write: a new pairing seen on the poll, Stop share, quitting.
        assert_eq!(pair(on.port, &on.code, "Laptop").0, 200);
        share.view();
        share.stop();
        share.save();
        let raw = std::fs::read_to_string(&path).unwrap();
        for sent in ["stay kind", "left for later"] {
            assert!(!raw.contains(sent), "{sent} is in the file: {raw}");
        }
        let disk = load_hub_state(&path).unwrap();
        assert!(disk.inhabit.is_none());
        let ids: Vec<&str> = disk.peers.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["desk-2", "laptop-1"]);
        // So a hub started from the file later has nothing to serve.
        let next = HubShare::with(&dir, loopback, no_lan);
        let on = next.start().unwrap();
        assert_eq!(get_status(on.port, "/v1/snapshot", "t-desk").0, 410);
        assert_eq!(
            get(on.port, "/v1/inhabit", "t-desk")["bundle"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn legacy_snapshot_put_is_gone() {
        let dir = temp("merge");
        desk_saved(&dir.join("hub-state.json"));
        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        let body = serde_json::json!({ "snapshot": { "threads": [] } }).to_string();
        let out = tls_raw(
            on.port,
            &format!(
                "PUT /v1/snapshot HTTP/1.0\r\nHost: 127.0.0.1\r\nAuthorization: Bearer t-desk\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(out.split(' ').nth(1), Some("410"), "{out}");
    }

    #[test]
    fn an_expired_code_is_replaced_while_sharing() {
        let dir = temp("expired");
        let share = HubShare::with(&dir, loopback, no_lan);
        let first = share.start().unwrap().code;
        lock(&share.hub).pair.as_mut().unwrap().expires_at = 1;
        let view = share.view();
        assert!(view.on);
        assert_eq!(view.code.len(), 7);
        assert_ne!(view.code, first);
        assert!(!view.paired_since_code);
        // Not while sharing is off.
        share.stop();
        assert_eq!(share.view().code, "");
    }

    #[test]
    fn a_used_code_says_paired_and_a_burned_one_does_not() {
        let dir = temp("gone");
        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        assert!(!on.paired_since_code);
        for _ in 0..nyx_core::pair::PAIR_MAX_TRIES {
            assert_eq!(pair(on.port, "AAAAAA", "Laptop").0, 403);
        }
        let burned = share.view();
        assert_eq!(burned.code, "");
        assert!(!burned.paired_since_code);

        let fresh = share.new_code();
        assert_eq!(fresh.code.len(), 7);
        assert_eq!(pair(on.port, &fresh.code, "Laptop").0, 200);
        let used = share.view();
        assert_eq!(used.code, "");
        assert!(used.paired_since_code);

        // The same computer pairing again is a pairing too.
        let again = share.new_code();
        assert!(!again.paired_since_code);
        assert_eq!(pair(on.port, &again.code, "Laptop").0, 200);
        assert!(share.view().paired_since_code);
        assert!(!share.stop().paired_since_code);
    }

    #[test]
    fn drop_published_clears_the_hand_off_while_sharing_stays_on() {
        let dir = temp("drop-published");
        let path = dir.join("hub-state.json");
        desk_saved(&path);
        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        share.stage(bundle("stay kind"));
        assert_eq!(
            get(on.port, "/v1/inhabit", "t-desk")["bundle"]["soul"],
            "stay kind"
        );
        share.stage(bundle("left for later"));
        share.drop_published();
        let view = share.view();
        assert!(view.on, "sharing stays on after a drop");
        assert_eq!(view.peers.len(), 1);
        assert_eq!(get_status(on.port, "/v1/snapshot", "t-desk").0, 410);
        assert_eq!(
            get(on.port, "/v1/inhabit", "t-desk"),
            serde_json::json!({ "ok": true, "bundle": null })
        );
    }

    #[test]
    fn stopping_closes_pairing_and_starting_again_reuses_the_listener() {
        let dir = temp("stop");
        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        let off = share.stop();
        assert!(!off.on);
        assert_eq!(off.code, "");
        let (status, body) = pair(on.port, &on.code, "Laptop");
        assert_eq!(status, 400, "{body}");
        assert!(body.contains("No active pairing code"));

        let again = share.start().unwrap();
        assert_eq!(again.port, on.port);
        assert_eq!(again.code.len(), 7);
        assert_ne!(again.code, on.code);
    }

    #[test]
    fn new_code_replaces_the_code_only_while_sharing() {
        let dir = temp("newcode");
        let share = HubShare::with(&dir, loopback, no_lan);
        assert_eq!(share.new_code().code, "");
        let first = share.start().unwrap().code;
        let second = share.new_code().code;
        assert_eq!(second.len(), 7);
        assert_ne!(first, second);
    }

    #[test]
    fn the_file_keeps_peers_but_never_the_code_or_the_sharing_flag() {
        let dir = temp("file");
        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        let (status, _) = pair(on.port, &on.code, "Laptop");
        assert_eq!(status, 200);
        share.persist();
        let raw = std::fs::read_to_string(dir.join("hub-state.json")).unwrap();
        assert!(
            !raw.contains(&on.code),
            "the pairing code was written to disk"
        );
        assert!(raw.contains(r#""sharing": false"#));
        assert!(raw.contains("Laptop"));

        // A new launch: the peer is still paired, sharing is off, no code.
        let next = HubShare::with(&dir, loopback, no_lan);
        let view = next.view();
        assert!(!view.on);
        assert_eq!(view.code, "");
        assert_eq!(view.peers.len(), 1);
    }

    #[test]
    fn a_port_in_use_says_so_without_the_os_text() {
        fn busy(_: Arc<Mutex<HubState>>, _: u16, _: Option<Arc<A2aDoor>>) -> Result<u16, String> {
            Err("Address already in use (os error 98)".into())
        }
        let dir = temp("busy");
        let share = HubShare::with(&dir, busy, no_lan);
        let err = share.start().unwrap_err();
        assert_eq!(
            err,
            format!(
                "Port {DEFAULT_PORT} is already in use. Stop the other hub on this computer, then try again."
            )
        );
        assert!(!share.view().on);
    }

    #[test]
    fn tunnel_url_only_appears_when_sharing_and_away_from_home_are_on() {
        let dir = temp("tunnel-url");
        let share = HubShare::with(&dir, loopback, no_lan);
        assert!(share.view().tunnel_url.is_none());

        nyx_core::fleet_remote::save_remote_settings(
            &dir,
            &nyx_core::fleet_remote::RemoteFleetSettings {
                away_from_home: true,
                tunnel_enabled: true,
                tunnel_hostname: Some("https://hub.example.com".into()),
            },
        )
        .unwrap();
        // Still off while sharing is off.
        assert!(share.view().tunnel_url.is_none());
        let _ = share.start().unwrap();
        assert_eq!(
            share.view().tunnel_url.as_deref(),
            Some("https://hub.example.com")
        );
    }

    /// Answers with who asked what, or holds while `hold` is on until its
    /// turn is canceled.
    struct Desk {
        hold: AtomicBool,
        started: AtomicUsize,
        canceled: AtomicUsize,
    }

    impl nyx_hub::PeerTurns for Desk {
        fn run(&self, ask: nyx_hub::PeerAsk) -> Outcome {
            self.started.fetch_add(1, SeqCst);
            while self.hold.load(SeqCst) {
                if ask.cancel.is_cancelled() {
                    self.canceled.fetch_add(1, SeqCst);
                    return Outcome::Failed("canceled".into());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Outcome::Completed(format!("{} asked {}: {}", ask.peer, ask.agent, ask.text))
        }
    }

    /// `front-desk`, shared with the computers in `with`.
    fn share_desk(dir: &Path, with: &[&str]) {
        let mut desk = Profile::new(Kind::Customer, "front-desk", "Front desk");
        desk.share = true;
        desk.share_with = with.iter().map(|c| c.to_string()).collect();
        TeamFile {
            version: VERSION,
            agents: vec![desk],
            teams: Vec::new(),
        }
        .save(dir)
        .unwrap();
    }

    /// The share with an agent door, sharing on, and `laptop-1` paired:
    /// the share, the turns, the port and the laptop's token.
    fn shared(name: &str, hold: bool) -> (PathBuf, HubShare, Arc<Desk>, u16, String) {
        let dir = temp(name);
        share_desk(&dir, &["laptop-1"]);
        let desk = Arc::new(Desk {
            hold: AtomicBool::new(hold),
            started: AtomicUsize::new(0),
            canceled: AtomicUsize::new(0),
        });
        let door = Arc::new(A2aDoor::new(dir.clone(), desk.clone(), no_lan, "3.6.0"));
        let share = HubShare {
            door: Some(door),
            ..HubShare::with(&dir, loopback, no_lan)
        };
        let on = share.start().unwrap();
        let (status, out) = pair(on.port, &on.code, "Laptop");
        assert_eq!(status, 200, "{out}");
        let reply: Value = serde_json::from_str(out.split_once("\r\n\r\n").unwrap().1).unwrap();
        let token = reply["token"].as_str().unwrap().to_string();
        (dir, share, desk, on.port, token)
    }

    fn a2a(port: u16, token: &str, method: &str, path: &str, body: &str) -> (u16, String) {
        let out = tls_raw(
            port,
            &format!(
                "{method} {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        let status = out.split(' ').nth(1).unwrap().parse().unwrap();
        let body = out.split_once("\r\n\r\n").map(|(_, b)| b.to_string());
        (status, body.unwrap_or_default())
    }

    /// Asks `front-desk` when it is open; `now` answers before the turn ends.
    fn ask(port: u16, token: &str, now: bool) -> Value {
        let body = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "SendMessage",
            "params": {
                "message": { "messageId": "m-1", "role": "ROLE_USER", "parts": [{ "text": "When are you open?" }] },
                "configuration": { "returnImmediately": now },
            },
        });
        let (status, out) = a2a(port, token, "POST", "/a2a/v1/front-desk", &body.to_string());
        assert_eq!(status, 200, "{out}");
        serde_json::from_str(&out).unwrap()
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < until, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_paired_computer_messages_a_shared_agent_through_the_apps_hub() {
        let (dir, _share, desk, port, token) = shared("door", false);
        let (status, list) = a2a(port, &token, "GET", "/a2a/v1", "");
        assert_eq!(status, 200, "{list}");
        assert_eq!(
            serde_json::from_str::<Value>(&list).unwrap(),
            serde_json::json!({
                "ok": true,
                "agents": [{
                    "id": "front-desk",
                    "name": "Front desk",
                    "url": format!("https://127.0.0.1:{port}/a2a/v1/front-desk"),
                }],
            })
        );
        let task = &ask(port, &token, false)["result"]["task"];
        assert_eq!(task["status"]["state"], "TASK_STATE_COMPLETED", "{task}");
        assert_eq!(
            task["artifacts"][0]["parts"][0]["text"],
            "laptop-1 asked front-desk: When are you open?"
        );
        assert_eq!(desk.started.load(SeqCst), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopping_share_stops_a_paired_computers_turn() {
        let (dir, share, desk, port, token) = shared("door-stop", true);
        let working = ask(port, &token, true);
        assert_eq!(working["result"]["task"]["id"], "task-1", "{working}");
        wait_for("the turn to start", || desk.started.load(SeqCst) == 1);
        // Nothing else reaches the hub: stop share alone ends the turn.
        share.stop();
        wait_for("the turn to stop", || desk.canceled.load(SeqCst) == 1);
        let (status, _) = a2a(port, &token, "GET", "/a2a/v1", "");
        assert_ne!(status, 200);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsharing_an_agent_stops_its_turn_once_the_share_rechecks() {
        let (dir, share, desk, port, token) = shared("door-unshare", true);
        ask(port, &token, true);
        wait_for("the turn to start", || desk.started.load(SeqCst) == 1);
        // The Team page saves the agent without the laptop.
        share_desk(&dir, &[]);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(desk.canceled.load(SeqCst), 0, "nothing told the door yet");
        share.recheck();
        wait_for("the turn to stop", || desk.canceled.load(SeqCst) == 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_restores_paired_peer_listener_without_code_and_unpair_revokes() {
        let dir = temp("resume-unpair");
        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        let (status, out) = pair(on.port, &on.code, "Laptop");
        assert_eq!(status, 200, "{out}");
        let reply: Value = serde_json::from_str(out.split_once("\r\n\r\n").unwrap().1).unwrap();
        let token = reply["token"].as_str().unwrap().to_string();
        share.save();
        drop(share);

        let restarted = HubShare::with(&dir, loopback, no_lan);
        assert!(restarted.resume().unwrap());
        let view = restarted.view();
        assert!(view.on);
        assert_eq!(
            view.code, "",
            "resume never mints an unsolicited pairing code"
        );
        assert_eq!(view.peers.len(), 1);
        assert_ne!(restarted.view().port, 0);

        let port = view.port;
        assert_eq!(
            get(port, "/v1/status", &token)["ok"],
            serde_json::json!(true)
        );
        let after_unpair = restarted.unpair_peer("laptop-1").unwrap();
        assert!(after_unpair.peers.is_empty());
        assert_eq!(
            get(port, "/v1/status", &token)["ok"],
            serde_json::json!(false)
        );
        assert_eq!(lock(&restarted.hub).sync_epoch, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plaintext_http_to_hub_share_listener_is_rejected() {
        let dir = temp("plain-reject");
        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        let mut plain = TcpStream::connect(("127.0.0.1", on.port)).unwrap();
        plain
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let _ = write!(plain, "GET /v1/health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n");
        let mut got = Vec::new();
        let _ = plain.read_to_end(&mut got);
        assert!(!String::from_utf8_lossy(&got).contains("200 OK"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_starts_nothing_at_launch_and_binds_loopback_until_lan_opt_in() {
        let dir = temp("open-loopback");
        let share = HubShare::open_headless(&dir);
        assert!(!share.resume().unwrap());
        assert!(!share.view().on);
        assert!(lock(&share.bound).is_none());

        let on = share.start().unwrap();
        assert!(on.on);
        assert!(
            on.address.starts_with("https://127.0.0.1:"),
            "default loopback share should point to https://127.0.0.1, got {}",
            on.address
        );
        assert!(on.other_networks.is_empty());

        let stopped = share.stop_listener();
        assert!(!stopped.on);
        assert!(lock(&share.bound).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unpair_never_resurrects_peer_from_disk() {
        let dir = temp("no-resurrect");
        let share = HubShare::with(&dir, loopback, no_lan);
        let on = share.start().unwrap();
        let (status, out) = pair(on.port, &on.code, "Laptop");
        assert_eq!(status, 200, "{out}");
        share.save();
        let peer_id = share.view().peers[0].id.clone();
        assert_eq!(load_hub_state(&share.path).unwrap().peers.len(), 1);
        share.unpair_peer(&peer_id).unwrap();
        assert!(share.view().peers.is_empty());
        assert!(load_hub_state(&share.path).unwrap().peers.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real listener, following the LAN setting, on `port` and without mDNS.
    fn following_lan_setting(config_dir: &Path, port: u16) -> HubShare {
        let share = HubShare {
            persist_tls_in_dir: true,
            ..HubShare::with(config_dir, nyx_hub::serve_lan_with, no_lan)
        };
        lock(&share.hub).port = port;
        share
    }

    const LOCAL: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

    fn lan_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fleet-lan-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind((LOCAL, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn reachable(ip: IpAddr, port: u16) -> bool {
        TcpStream::connect_timeout(&std::net::SocketAddr::new(ip, port), Duration::from_secs(5))
            .is_ok()
    }

    fn pair_companion(ip: IpAddr, port: u16, code: &str) -> String {
        let body = format!(r#"{{"code":"{code}","id":"desk","name":"Desk","platform":"linux"}}"#);
        let mut s = TcpStream::connect((ip, port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(
            s,
            "POST /node/v1/pair HTTP/1.0\r\nHost: {ip}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn turning_lan_on_opens_running_listeners_and_keeps_their_codes() {
        // A computer with no network has no other address to try.
        let Some(lan) = crate::remote::lan_ip() else {
            return;
        };
        let dir = lan_dir("on");
        let share = following_lan_setting(&dir, free_port());
        let companions = crate::companions::Companions::following_lan_setting(&dir, free_port());
        let shared = share.start().unwrap();
        let hosted = companions.start().unwrap();
        assert!(!shared.code.is_empty() && !hosted.code.is_empty());
        assert!(reachable(LOCAL, shared.port) && reachable(LOCAL, hosted.port));
        assert!(!reachable(lan, shared.port) && !reachable(lan, hosted.port));

        assert!(
            crate::set_lan_listeners_in(&dir, true, None, Some(&share), Some(&companions)).unwrap()
        );

        assert!(reachable(lan, shared.port), "sharing stayed on loopback");
        assert!(reachable(lan, hosted.port), "companions stayed on loopback");
        let now = share.view();
        assert_eq!(
            (now.on, now.port, &now.code),
            (true, shared.port, &shared.code)
        );
        assert_eq!(
            share.mesh_endpoint().map(|(port, _)| port),
            Some(shared.port)
        );
        let now = companions.view();
        assert_eq!(
            (now.on, now.port, &now.code),
            (true, hosted.port, &hosted.code)
        );

        // Asking again changes nothing.
        assert!(
            crate::set_lan_listeners_in(&dir, true, None, Some(&share), Some(&companions)).unwrap()
        );
        let out = pair_companion(lan, hosted.port, &hosted.code);
        assert!(out.contains(" 200 "), "{out}");
        let (status, out) = pair(shared.port, &shared.code, "Peer");
        assert_eq!(status, 200, "{out}");
        assert_eq!(share.view().peers[0].name, "Peer");

        crate::set_lan_listeners_in(&dir, false, None, Some(&share), Some(&companions)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn turning_lan_on_leaves_stopped_listeners_off() {
        let dir = lan_dir("off");
        let (share_port, host_port) = (free_port(), free_port());
        let share = following_lan_setting(&dir, share_port);
        let companions = crate::companions::Companions::following_lan_setting(&dir, host_port);
        let lan = crate::remote::lan_ip().unwrap_or(LOCAL);

        crate::set_lan_listeners_in(&dir, true, None, Some(&share), Some(&companions)).unwrap();
        assert!(!share.view().on && !companions.view().on);
        assert!(!reachable(lan, share_port) && !reachable(lan, host_port));

        crate::set_lan_listeners_in(&dir, false, None, Some(&share), Some(&companions)).unwrap();
        share.start().unwrap();
        companions.start().unwrap();
        share.stop();
        companions.stop().unwrap();

        crate::set_lan_listeners_in(&dir, true, None, Some(&share), Some(&companions)).unwrap();
        assert!(!share.view().on && !companions.view().on);
        assert!(!reachable(lan, share_port) && !reachable(lan, host_port));

        assert_eq!(share.start().unwrap().port, share_port);
        assert!(
            reachable(lan, share_port),
            "the next start listens on the network"
        );
        share.stop_listener();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Linux refuses `0.0.0.0` while another socket holds the port on one address.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_taken_port_leaves_lan_off_and_both_listeners_running() {
        let Some(lan) = crate::remote::lan_ip() else {
            return;
        };
        let dir = lan_dir("taken");
        let share = following_lan_setting(&dir, free_port());
        let companions = crate::companions::Companions::following_lan_setting(&dir, free_port());
        let shared = share.start().unwrap();
        let hosted = companions.start().unwrap();
        let taken = std::net::TcpListener::bind((lan, hosted.port)).unwrap();

        assert_eq!(
            crate::set_lan_listeners_in(&dir, true, None, Some(&share), Some(&companions)),
            Err(format!(
                "Companions could not open port {} on this computer's network.",
                hosted.port
            ))
        );
        assert!(!nyx_core::fleet_lan::lan_bind_allowed(&dir));
        assert!(reachable(LOCAL, shared.port) && reachable(LOCAL, hosted.port));
        assert!(!reachable(lan, shared.port));
        assert_eq!(share.view().code, shared.code);
        assert_eq!(companions.view().code, hosted.code);

        drop(taken);
        assert!(
            crate::set_lan_listeners_in(&dir, true, None, Some(&share), Some(&companions)).unwrap()
        );
        assert!(reachable(lan, shared.port) && reachable(lan, hosted.port));
        crate::set_lan_listeners_in(&dir, false, None, Some(&share), Some(&companions)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
