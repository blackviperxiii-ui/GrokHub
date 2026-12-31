use crate::frame::{store_frame, PresenceFrame};
use crate::inhabit::InhabitBundle;
use crate::pair::{ct_eq, make_pair_code, normalize_code, PAIR_TTL_MS};
use crate::task::{HubTask, Receipt};
use crate::{new_token, now_ms, uid};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::sync::Arc;

const HUB_STATE_CAP: u64 = 8 * 1024 * 1024;

pub use nyx_proto::HUB_KIND;
pub const DEFAULT_PORT: u16 = 18766;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairCode {
    pub code: String,
    pub expires_at: u64,
    /// Wrong guesses so far. The code burns at `PAIR_MAX_TRIES` so a 30-bit code cannot be
    /// ground down by a client that is free to guess thousands of times a second.
    #[serde(default)]
    pub tries: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    pub id: String,
    pub name: String,
    /// Ephemeral plaintext token returned once at `/v1/pair`; never persisted
    /// to disk (`hub-state.json` stores [`Self::token_sha256`] only).
    #[serde(default, skip_serializing)]
    pub token: String,
    /// SHA-256 hex digest of the bearer token (empty only on in-memory test
    /// fixtures constructed without calling `Peer::new`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_sha256: String,
    /// Optional Ed25519 identity public key (hex) exchanged at pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    /// Short non-secret SHA-256 fingerprint of the peer's E2EE sync root key
    /// (the key itself lives only in the OS keychain).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_key_id: Option<String>,
    /// Sync epoch when this peer last paired or rotated.
    #[serde(default = "default_sync_epoch")]
    pub sync_epoch: u64,
    #[serde(default)]
    pub last_seen: u64,
    /// Unix ms of the last heartbeat/status/fleet ping received from this peer.
    #[serde(default)]
    pub last_heartbeat_ms: u64,
    /// Opened by this hub for a computer it joined (a mesh link): the peer
    /// may only sync, never use compute, snapshots, frames, the fleet list or
    /// shared agents. Pairing by code clears it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mesh_link: bool,
}

fn default_sync_epoch() -> u64 {
    1
}

impl Peer {
    /// Construct a peer storing only the SHA-256 digest of `token` for disk
    /// persistence while keeping `token` in memory for the pairing reply.
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        token: impl Into<String>,
        last_seen: u64,
    ) -> Self {
        let token = token.into();
        let token_sha256 = if token.is_empty() {
            String::new()
        } else {
            crate::companion_nodes::token_hash(&token)
        };
        Self {
            id: id.into(),
            name: name.into(),
            token,
            token_sha256,
            public_key: None,
            sync_key_id: None,
            sync_epoch: 1,
            last_seen,
            last_heartbeat_ms: last_seen,
            mesh_link: false,
        }
    }

    /// Stable key identifying this peer + credential epoch without exposing
    /// the raw bearer token.
    pub fn auth_key(&self) -> &str {
        if !self.token_sha256.is_empty() {
            &self.token_sha256
        } else {
            &self.token
        }
    }

    /// Constant-time check against a presented bearer token.
    pub fn matches_token(&self, candidate: &str) -> bool {
        if candidate.is_empty() {
            return false;
        }
        if !self.token_sha256.is_empty() {
            let digest = crate::companion_nodes::token_hash(candidate);
            return ct_eq(self.token_sha256.as_bytes(), digest.as_bytes());
        }
        !self.token.is_empty() && ct_eq(self.token.as_bytes(), candidate.as_bytes())
    }

    /// Disk-safe copy: guarantees `token_sha256` is populated and drops any
    /// plaintext `token` so secrets never hit `hub-state.json`.
    pub fn redacted_for_disk(&self) -> Self {
        let token_sha256 = if !self.token_sha256.is_empty() {
            self.token_sha256.clone()
        } else if !self.token.is_empty() {
            crate::companion_nodes::token_hash(&self.token)
        } else {
            String::new()
        };
        Self {
            id: self.id.clone(),
            name: self.name.clone(),
            token: String::new(),
            token_sha256,
            public_key: self.public_key.clone(),
            sync_key_id: self.sync_key_id.clone(),
            sync_epoch: self.sync_epoch,
            last_seen: self.last_seen,
            last_heartbeat_ms: self.last_heartbeat_ms,
            mesh_link: self.mesh_link,
        }
    }
}

/// In-memory-only pending mutual-verification pairing handshake. Never written
/// to `hub-state.json` and cleared/zeroized on cancel, mismatch, expiry, or completion.
#[derive(Clone)]
pub struct PendingHubPair {
    pub session_id: String,
    pub peer_id: String,
    pub peer_name: String,
    pub peer_os: Option<String>,
    pub peer_public_key: Option<String>,
    pub server_sync_pk_hex: String,
    pub root_key: Arc<crate::fleet_sync_crypto::SyncRootKey>,
    pub sas: crate::pair_verify::VerificationSas,
    pub expires_at: u64,
    pub attempts: u32,
    pub local_confirmed: bool,
    pub remote_confirmed: bool,
    pub state: crate::pair_verify::PairSessionState,
    pub issued_token: Option<zeroize::Zeroizing<String>>,
}

impl std::fmt::Debug for PendingHubPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingHubPair")
            .field("session_id", &self.session_id)
            .field("peer_id", &self.peer_id)
            .field("peer_name", &self.peer_name)
            .field("state", &self.state)
            .field("local_confirmed", &self.local_confirmed)
            .field("remote_confirmed", &self.remote_confirmed)
            .field("root_key", &"[REDACTED]")
            .field(
                "issued_token",
                &self.issued_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubState {
    pub device_id: String,
    pub device_name: String,
    pub sharing: bool,
    pub port: u16,
    pub pair: Option<PairCode>,
    pub peers: Vec<Peer>,
    pub inbox: Vec<HubTask>,
    pub last_incoming_at: u64,
    pub inhabit: Option<InhabitBundle>,
    #[serde(skip)]
    pub last_frame: Option<Arc<PresenceFrame>>,
    /// The last machine card from each paired computer, for the Fleet page.
    /// Kept while the hub runs; a computer re-sends its card each minute.
    #[serde(skip)]
    pub fleet: Vec<crate::fleet::MachineCard>,
    /// This hub's Ed25519 identity public key (hex), loaded from the OS
    /// keychain at startup and never stored in `hub-state.json`.
    #[serde(skip)]
    pub identity_public_key: Option<String>,
    /// Monotonic E2EE sync epoch counter; incremented whenever a peer is revoked.
    #[serde(default = "default_sync_epoch")]
    pub sync_epoch: u64,
    /// In-memory pending verified pairing handshake (never persisted).
    #[serde(skip)]
    pub pending_pair: Option<PendingHubPair>,
}

impl HubState {
    pub fn empty() -> Self {
        Self {
            device_id: uid("d"),
            device_name: hostname(),
            sharing: false,
            port: DEFAULT_PORT,
            pair: None,
            peers: vec![],
            inbox: vec![],
            last_incoming_at: 0,
            inhabit: None,
            last_frame: None,
            fleet: vec![],
            identity_public_key: None,
            sync_epoch: 1,
            pending_pair: None,
        }
    }

    pub fn rotate_pair(&mut self) -> PairCode {
        let p = PairCode {
            code: make_pair_code(),
            expires_at: now_ms() + PAIR_TTL_MS,
            tries: 0,
        };
        self.pair = Some(p.clone());
        p
    }

    pub fn pair_with(
        &mut self,
        code: &str,
        device_id: &str,
        device_name: &str,
    ) -> Result<Peer, PairError> {
        let want = self
            .pair
            .as_ref()
            .filter(|p| p.expires_at >= now_ms())
            .map(|p| normalize_code(&p.code))
            .unwrap_or_default();
        if want.is_empty() {
            return Err(PairError::NoCode);
        }
        if !ct_eq(normalize_code(code).as_bytes(), want.as_bytes()) {
            // Burn the code once guessing looks like grinding. Leaving it live let a
            // caller try the whole keyspace inside the 15 minute TTL.
            if let Some(p) = self.pair.as_mut() {
                p.tries = p.tries.saturating_add(1);
                if p.tries >= crate::pair::PAIR_MAX_TRIES {
                    self.pair = None;
                }
            }
            return Err(PairError::Mismatch);
        }
        let id = if device_id.trim().is_empty() {
            uid("d")
        } else {
            device_id.trim().to_string()
        };
        // Every authorization check downstream keys off these ids, and the hub's own id is
        // handed out by `/v1/pair` and `/v1/status`. A peer allowed to claim it could read
        // tasks addressed to the hub and forge their completion.
        if id == self.device_id {
            return Err(PairError::ReservedId);
        }
        // Phone pairing is gone (#533). Checked live too, not only when hub-state.json
        // loads: a phone paired since the last restart could claim inhabit bundles.
        if is_phone_name(device_name) {
            return Err(PairError::Phone);
        }
        let name: String = {
            let n = device_name.trim();
            let n = if n.is_empty() { "Computer" } else { n };
            n.chars().take(48).collect()
        };
        let token = new_token();
        let token_sha256 = crate::companion_nodes::token_hash(&token);
        let now = now_ms();
        let sync_epoch = self.sync_epoch.max(1);
        if let Some(p) = self.peers.iter_mut().find(|p| p.id == id) {
            p.name = name;
            p.token = token;
            p.token_sha256 = token_sha256;
            p.sync_key_id = None;
            p.sync_epoch = sync_epoch;
            p.last_seen = now;
            p.last_heartbeat_ms = now;
            p.mesh_link = false;
            let out = p.clone();
            self.pair = None;
            return Ok(out);
        }
        let peer = Peer {
            id,
            name,
            token,
            token_sha256,
            public_key: None,
            sync_key_id: None,
            sync_epoch: self.sync_epoch.max(1),
            last_seen: now,
            last_heartbeat_ms: now,
            mesh_link: false,
        };
        self.peers.push(peer.clone());
        self.pair = None;
        Ok(peer)
    }

    /// Pair with an optional pinned identity public key from the joining peer.
    pub fn pair_with_key(
        &mut self,
        code: &str,
        device_id: &str,
        device_name: &str,
        public_key: Option<&str>,
    ) -> Result<Peer, PairError> {
        let mut peer = self.pair_with(code, device_id, device_name)?;
        let pk = public_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(stored) = self.peers.iter_mut().find(|p| p.id == peer.id) {
            if pk.is_some() {
                stored.public_key = pk.clone();
            }
            peer.public_key = stored.public_key.clone();
        }
        Ok(peer)
    }

    /// Validate a pairing code and device identity for verified pairing without
    /// inserting into `self.peers` or clearing `self.pair` yet.
    pub fn validate_pair_for_verify(
        &mut self,
        code: &str,
        device_id: &str,
        device_name: &str,
    ) -> Result<(String, String), PairError> {
        let want = self
            .pair
            .as_ref()
            .filter(|p| p.expires_at >= now_ms())
            .map(|p| normalize_code(&p.code))
            .unwrap_or_default();
        if want.is_empty() {
            return Err(PairError::NoCode);
        }
        if !ct_eq(normalize_code(code).as_bytes(), want.as_bytes()) {
            if let Some(p) = self.pair.as_mut() {
                p.tries = p.tries.saturating_add(1);
                if p.tries >= crate::pair::PAIR_MAX_TRIES {
                    self.pair = None;
                }
            }
            return Err(PairError::Mismatch);
        }
        let id = if device_id.trim().is_empty() {
            uid("d")
        } else {
            device_id.trim().to_string()
        };
        if id == self.device_id {
            return Err(PairError::ReservedId);
        }
        if is_phone_name(device_name) {
            return Err(PairError::Phone);
        }
        let name: String = {
            let n = device_name.trim();
            let n = if n.is_empty() { "Computer" } else { n };
            n.chars().take(48).collect()
        };
        Ok((id, name))
    }

    /// Clear and zeroize any pending mutual-verification pairing session.
    pub fn clear_pending_pair(&mut self) {
        if let Some(mut pending) = self.pending_pair.take() {
            pending.issued_token = None;
            pending.state = crate::pair_verify::PairSessionState::Cancelled;
        }
    }

    /// Record local user confirmation on the pending verified pairing session.
    pub fn confirm_pending_pair_local(&mut self, session_id: &str) -> bool {
        let now = now_ms();
        let Some(p) = self.pending_pair.as_mut() else {
            return false;
        };
        if p.session_id != session_id || now >= p.expires_at {
            if now >= p.expires_at {
                p.state = crate::pair_verify::PairSessionState::Expired;
            }
            return false;
        }
        if p.state != crate::pair_verify::PairSessionState::Verifying {
            return false;
        }
        p.local_confirmed = true;
        true
    }

    /// Reject/cancel a pending verified pairing session locally and drop secrets.
    pub fn reject_pending_pair_local(&mut self, session_id: &str) -> bool {
        let matches = self
            .pending_pair
            .as_ref()
            .is_some_and(|p| p.session_id == session_id);
        if matches {
            self.clear_pending_pair();
        }
        matches
    }

    /// Promote a mutually confirmed `PendingHubPair` into `self.peers` and
    /// return the issued `Peer` (with plaintext token in memory for the reply).
    /// Does not disturb already-paired peers.
    pub fn finalize_pending_pair_peer(
        &mut self,
        session_id: &str,
    ) -> Option<(Peer, Arc<crate::fleet_sync_crypto::SyncRootKey>)> {
        let pending = self.pending_pair.as_ref()?;
        if pending.session_id != session_id
            || !pending.local_confirmed
            || !pending.remote_confirmed
            || now_ms() >= pending.expires_at
        {
            return None;
        }
        let pending = self.pending_pair.take()?;
        let token = pending
            .issued_token
            .as_ref()
            .map(|t| t.to_string())
            .unwrap_or_else(new_token);
        let token_sha256 = crate::companion_nodes::token_hash(&token);
        let now = now_ms();
        let sync_epoch = self.sync_epoch.max(1);
        let key_id = pending.root_key.key_id();
        let out_peer =
            if let Some(existing) = self.peers.iter_mut().find(|p| p.id == pending.peer_id) {
                existing.name = pending.peer_name;
                existing.token = token;
                existing.token_sha256 = token_sha256;
                if pending.peer_public_key.is_some() {
                    existing.public_key = pending.peer_public_key;
                }
                existing.sync_key_id = Some(key_id);
                existing.sync_epoch = sync_epoch;
                existing.last_seen = now;
                existing.last_heartbeat_ms = now;
                existing.mesh_link = false;
                existing.clone()
            } else {
                let peer = Peer {
                    id: pending.peer_id,
                    name: pending.peer_name,
                    token,
                    token_sha256,
                    public_key: pending.peer_public_key,
                    sync_key_id: Some(key_id),
                    sync_epoch,
                    last_seen: now,
                    last_heartbeat_ms: now,
                    mesh_link: false,
                };
                self.peers.push(peer.clone());
                peer
            };
        self.pair = None;
        Some((out_peer, pending.root_key))
    }

    /// Open this hub to a computer it joined (a mesh link), so that computer
    /// can start sync too. `token` is derived from the pairing's sync root key.
    /// A computer paired here by code keeps its own token and full access; a
    /// stale token on a mesh-link peer is replaced. Returns whether the peer
    /// list changed.
    pub fn ensure_link_peer(&mut self, id: &str, name: &str, token: &str, now: u64) -> bool {
        let id = id.trim();
        if id.is_empty() || token.is_empty() || id == self.device_id {
            return false;
        }
        if let Some(peer) = self.peers.iter_mut().find(|p| p.id == id) {
            if !peer.mesh_link || peer.matches_token(token) {
                return false;
            }
            let fresh = Peer::new(id, name, token, now);
            peer.token = fresh.token;
            peer.token_sha256 = fresh.token_sha256;
            return true;
        }
        let mut peer = Peer::new(id, name, token, now);
        peer.mesh_link = true;
        self.peers.push(peer);
        true
    }

    /// Whether `id` is a mesh-link peer this hub opened (not a code pairing).
    pub fn is_link_peer(&self, id: &str) -> bool {
        self.peers.iter().any(|p| p.id == id && p.mesh_link)
    }

    /// Forget a paired peer on explicit unpair and rotate `sync_epoch` to lock
    /// out the revoked device. Returns true if removed.
    pub fn unpair_peer(&mut self, peer_id: &str) -> bool {
        let removed = self.remove_peer_without_rotating(peer_id);
        if removed {
            self.sync_epoch = self.sync_epoch.max(1).saturating_add(1);
        }
        removed
    }

    /// Roll back an incomplete pairing before keys are persisted, without
    /// rotating `sync_epoch` for already-paired peers.
    pub fn remove_peer_without_rotating(&mut self, peer_id: &str) -> bool {
        let before = self.peers.len();
        self.peers.retain(|p| p.id != peer_id);
        self.fleet.retain(|c| c.id != peer_id);
        self.peers.len() != before
    }

    /// Phone pairing is gone (#533), so a phone peer from an older
    /// `hub-state.json` loses its token: it could still read and write the
    /// snapshot, read the frame and claim inhabit bundles. Its queued tasks
    /// go too; nobody is left to read their results. Same name test the old
    /// inhabit guard used.
    pub fn drop_phone_peers(&mut self) {
        let phones: Vec<String> = self
            .peers
            .iter()
            .filter(|p| is_phone_name(&p.name))
            .map(|p| p.id.clone())
            .collect();
        if phones.is_empty() {
            return;
        }
        self.peers.retain(|p| !phones.contains(&p.id));
        self.inbox
            .retain(|t| t.status != "queued" || !phones.contains(&t.from_id));
    }

    pub fn peer_for_token(&self, token: &str) -> Option<&Peer> {
        // Same constant-time compare as the pairing code: no early exit on a matching prefix.
        self.peers.iter().find(|p| p.matches_token(token))
    }

    pub fn peer_for_token_mut(&mut self, token: &str) -> Option<&mut Peer> {
        self.peers.iter_mut().find(|p| p.matches_token(token))
    }

    pub fn complete_task(
        &mut self,
        peer_id: &str,
        id: &str,
        result: &str,
        receipts: Vec<Receipt>,
        status: Option<&str>,
    ) -> Result<HubTask, CompleteError> {
        if !self.inbox.iter().any(|t| t.id == id) {
            return Err(CompleteError::NotFound);
        }
        let t = self
            .inbox
            .iter_mut()
            .find(|t| t.id == id && t.target_device_id == peer_id)
            .ok_or(CompleteError::Forbidden)?;
        t.complete(result, receipts, status);
        Ok(t.clone())
    }

    pub fn take_next_queued(&mut self, peer_id: &str) -> Option<HubTask> {
        let t = self
            .inbox
            .iter_mut()
            .find(|t| t.status == "queued" && t.target_device_id == peer_id)?;
        t.status = "claimed".into();
        Some(t.clone())
    }

    /// After a crash, claimed rows have no live worker. Put them back in line.
    pub fn requeue_claimed_for(&mut self, peer_id: &str) -> u32 {
        let mut n = 0;
        for t in &mut self.inbox {
            if t.status == "claimed" && t.target_device_id == peer_id {
                t.status = "queued".into();
                n += 1;
            }
        }
        n
    }

    /// Queues a task on this computer's inbox. Kept for tests and local-hub
    /// helpers; desktop `/send` does not call this — it starts a read-only
    /// background run (`src-tauri/src/bg_runs.rs`).
    pub fn enqueue_local(&mut self, title: &str, prompt: &str) -> Result<HubTask, String> {
        let prompt = prompt.trim();
        if prompt.is_empty() {
            return Err("Task prompt is empty.".into());
        }
        let id = self.device_id.clone();
        let task = HubTask::enqueue(&id, &self.device_name, &id, title, prompt, now_ms());
        self.inbox.insert(0, task.clone());
        self.inbox.truncate(80);
        Ok(task)
    }

    pub fn store_inhabit(&mut self, mut bundle: InhabitBundle, from: &Peer) {
        bundle.from_id = Some(from.id.clone());
        bundle.from_name = Some(from.name.clone());
        bundle.at = Some(now_ms());
        self.inhabit = Some(bundle);
    }

    /// The staged bundle, for the peer it names by id only. A name is chosen by the
    /// peer itself, so a second peer paired under the target's name must not match,
    /// and a bundle with no destination goes to nobody.
    pub fn claim_inhabit(&mut self, peer: &Peer) -> Option<InhabitBundle> {
        if is_phone_name(&peer.name) {
            return None;
        }
        let hit = self.inhabit.as_ref()?;
        if hit
            .to_id
            .as_deref()
            .is_some_and(|id| !id.is_empty() && id == peer.id)
        {
            self.inhabit.take()
        } else {
            None
        }
    }

    pub fn store_frame(&mut self, data_url: &str) {
        if let Some(f) = store_frame(data_url, now_ms()) {
            self.last_frame = Some(Arc::new(f));
        }
    }

    /// JPEG already parsed off the hub lock — just the Arc bump.
    pub fn install_frame(&mut self, frame: PresenceFrame) {
        self.last_frame = Some(Arc::new(frame));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairError {
    NoCode,
    Mismatch,
    /// The request asked to be paired under an id the hub reserves for itself.
    ReservedId,
    /// A phone, Android or iPhone name: phone pairing is gone (#533).
    Phone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompleteError {
    NotFound,
    Forbidden,
}

/// Drop `pending_hub_task` only when the inbox row is gone or completed.
pub fn clear_pending_after_complete(err: Option<CompleteError>) -> bool {
    match err {
        None => true,
        Some(CompleteError::NotFound) => true,
        Some(CompleteError::Forbidden) => false,
    }
}

pub fn state_for_disk(st: &HubState) -> HubState {
    HubState {
        device_id: st.device_id.clone(),
        device_name: st.device_name.clone(),
        sharing: st.sharing,
        port: st.port,
        pair: st.pair.clone(),
        peers: st.peers.iter().map(Peer::redacted_for_disk).collect(),
        inbox: st.inbox.clone(),
        last_incoming_at: st.last_incoming_at,
        inhabit: st.inhabit.clone(),
        last_frame: None,
        fleet: vec![],
        identity_public_key: None,
        sync_epoch: st.sync_epoch.max(1),
        pending_pair: None,
    }
}

fn write_hub_state_bytes_atomic(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // The cabin and the standalone `grokhub-hub` daemon both persist this path. A temp
    // name derived only from the destination means they interleave writes into one file
    // and rename a torn result into place, so keep the pid in the name.
    let tmp = path.with_file_name(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("hub-state.json"),
        std::process::id()
    ));
    // Every peer's hashed bearer token is in `bytes`, so the temp must be private before
    // the bytes land, not after the rename.
    write_private_synced(&tmp, bytes).inspect_err(|_| {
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
    {
        // Rename keeps the destination inode's DACL on Windows; force user-only
        // so a leftover world-readable hub-state.json cannot keep Everyone read.
        crate::win_acl::restrict_user_only(path);
    }
    Ok(())
}

pub fn save_hub_state(path: &std::path::Path, st: &HubState) -> Result<(), String> {
    let disk = state_for_disk(st);
    let s = serde_json::to_string_pretty(&disk).map_err(|e| e.to_string())?;
    write_hub_state_bytes_atomic(path, s.as_bytes())
}

pub fn write_private_synced(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    #[cfg(windows)]
    {
        // Pair bearer tokens are in these bytes: create the temp with a user-only
        // DACL before any write (same rail as secrets.json).
        let mut f = crate::win_acl::create_user_only(path).map_err(|e| e.to_string())?;
        f.write_all(bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = std::fs::remove_file(path);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(path).map_err(|e| e.to_string())?;
        f.write_all(bytes).map_err(|e| e.to_string())?;
        // Without the fsync a power loss can leave a zero-length file that the rename already
        // published, which reads back as "no peers" and unpairs every device.
        f.sync_all().map_err(|e| e.to_string())?;
        Ok(())
    }
}

pub fn load_hub_state(path: &std::path::Path) -> Option<HubState> {
    let file = std::fs::File::open(path).ok()?;
    let mut raw = String::new();
    let read = file
        .take(HUB_STATE_CAP.saturating_add(1))
        .read_to_string(&mut raw)
        .ok()
        .filter(|n| (*n as u64) <= HUB_STATE_CAP);
    // Callers fall back to an empty state, which the next persist tick writes back over
    // this file. Move a state we cannot parse aside so the pairings stay recoverable.
    let Some(_) = read else {
        quarantine_hub_state(path);
        return None;
    };
    match serde_json::from_str::<HubState>(&raw) {
        Ok(mut st) => {
            st.last_frame = None;
            st.drop_phone_peers();
            // Migrate any legacy plaintext tokens in memory to hashed form.
            for p in &mut st.peers {
                if p.token_sha256.is_empty() && !p.token.is_empty() {
                    p.token_sha256 = crate::companion_nodes::token_hash(&p.token);
                }
                p.token.clear();
            }
            Some(st)
        }
        Err(_) if raw.trim().is_empty() => None,
        Err(_) => {
            quarantine_hub_state(path);
            None
        }
    }
}

/// A peer name that says phone, Android or iPhone as a whole word.
pub fn is_phone_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| matches!(part, "phone" | "android" | "iphone"))
}

fn quarantine_hub_state(path: &std::path::Path) {
    let _ = crate::recovered::quarantine(path, crate::recovered::RESTORED_DEFAULTS);
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "This computer".into())
}

/// Summary of cleaning legacy plaintext `snapshot` fields from `hub-state.json`
/// and app-managed copies or temp files. Error strings never include contents.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HubSnapshotPurgeReport {
    pub files_cleaned: usize,
    pub temps_removed: usize,
    pub failed: Vec<String>,
}

const GENERIC_PURGE_ERR: &str = "Could not clean legacy snapshot from hub-state.json.";

fn is_hub_state_temp_name(name: &str) -> bool {
    name.starts_with(".hub-state.json.") && name.ends_with(".tmp")
}

fn is_hub_state_copy_name(name: &str) -> bool {
    if name == "hub-state.json" {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    (lower.starts_with("hub-state") || lower.contains("hub-state.json"))
        && (lower.ends_with(".json")
            || lower.ends_with(".bak")
            || lower.ends_with(".prev")
            || lower.ends_with(".old"))
}

fn strip_snapshot_from_file(path: &std::path::Path) -> Result<bool, ()> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(()),
    };
    let mut raw = String::new();
    let read = file
        .take(HUB_STATE_CAP.saturating_add(1))
        .read_to_string(&mut raw)
        .map_err(|_| ())?;
    if (read as u64) > HUB_STATE_CAP {
        return Err(());
    }
    if raw.trim().is_empty() {
        return Ok(false);
    }
    let mut value: Value = serde_json::from_str(&raw).map_err(|_| ())?;
    let Some(obj) = value.as_object_mut() else {
        return Ok(false);
    };
    if obj.remove("snapshot").is_none() {
        return Ok(false);
    }
    let bytes = serde_json::to_vec_pretty(&value).map_err(|_| ())?;
    write_hub_state_bytes_atomic(path, &bytes).map_err(|_| ())?;
    Ok(true)
}

/// Idempotently remove only the legacy plaintext `snapshot` key from
/// `hub-state.json` and app-managed backup/recovered copies, and delete any
/// leftover `.hub-state.json.*.tmp` files. Preserves paired peers, hashed
/// tokens, and every other `HubState` field verbatim. Never creates a new
/// quarantine copy and never logs file contents or secrets.
pub fn purge_legacy_hub_snapshots(hub_state_path: &std::path::Path) -> HubSnapshotPurgeReport {
    let mut report = HubSnapshotPurgeReport::default();
    let mut seen = std::collections::BTreeSet::new();
    let mut candidates = Vec::new();
    let mut temps = Vec::new();

    if hub_state_path.is_file() && seen.insert(hub_state_path.to_path_buf()) {
        candidates.push(hub_state_path.to_path_buf());
    }
    if let Some(dir) = hub_state_path.parent() {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if is_hub_state_temp_name(name) {
                    temps.push(p);
                } else if is_hub_state_copy_name(name) && seen.insert(p.clone()) {
                    candidates.push(p);
                }
            }
        }
        let recovered = dir.join("recovered");
        if let Ok(entries) = std::fs::read_dir(&recovered) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if is_hub_state_temp_name(name) {
                    temps.push(p);
                } else if is_hub_state_copy_name(name) && seen.insert(p.clone()) {
                    candidates.push(p);
                }
            }
        }
    }

    for tmp in temps {
        match std::fs::remove_file(&tmp) {
            Ok(()) => report.temps_removed += 1,
            Err(_) => report.failed.push(GENERIC_PURGE_ERR.to_string()),
        }
    }
    for path in candidates {
        match strip_snapshot_from_file(&path) {
            Ok(true) => report.files_cleaned += 1,
            Ok(false) => {}
            Err(()) => report.failed.push(GENERIC_PURGE_ERR.to_string()),
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_migration_removes_plaintext_snapshot_preserves_hub_state() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-purge-snapshot-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("recovered")).unwrap();
        let path = dir.join("hub-state.json");
        let bak = dir.join("hub-state.json.bak");
        let rec = dir.join("recovered").join("hub-state-old.json");
        let tmp = dir.join(".hub-state.json.99999.tmp");

        let fake_mesh_token = "mesh_0123456789abcdef0123456789abcdef";
        let fake_api_key = "sk-testsecretvalue123456789";
        let peer_token_hash = crate::companion_nodes::token_hash("pair-secret-keep");
        let fixture = serde_json::json!({
            "deviceId": "d-hub-keep",
            "deviceName": "Workstation",
            "sharing": true,
            "port": 18766,
            "pair": null,
            "peers": [{
                "id": "d-peer-1",
                "name": "Laptop",
                "tokenSha256": peer_token_hash,
                "publicKey": "pk-abc",
                "syncEpoch": 4,
                "lastSeen": 1234,
                "lastHeartbeatMs": 1235
            }],
            "inbox": [],
            "snapshot": {
                "kind": HUB_KIND,
                "threads": [{
                    "id": "shell-old",
                    "messages": [{
                        "role": "user",
                        "content": format!("path /home/user/secret C:\\Users\\user\\key {fake_mesh_token} {fake_api_key}")
                    }]
                }],
                "automations": [{ "id": "auto-1", "cmd": "curl -H secret https://example.invalid" }]
            },
            "lastIncomingAt": 777,
            "inhabit": null,
            "syncEpoch": 4,
            "extraUnknownField": "kept"
        });
        let raw_fixture = serde_json::to_string_pretty(&fixture).unwrap();
        std::fs::write(&path, &raw_fixture).unwrap();
        std::fs::write(&bak, &raw_fixture).unwrap();
        std::fs::write(&rec, &raw_fixture).unwrap();
        std::fs::write(&tmp, &raw_fixture).unwrap();

        let report = purge_legacy_hub_snapshots(&path);
        assert_eq!(report.files_cleaned, 3);
        assert_eq!(report.temps_removed, 1);
        assert!(report.failed.is_empty(), "{report:?}");
        assert!(
            !tmp.exists(),
            "temp file with legacy snapshot must be removed"
        );

        for p in [&path, &bak, &rec] {
            let text = std::fs::read_to_string(p).unwrap();
            assert!(!text.contains("\"snapshot\""), "snapshot key left in {p:?}");
            assert!(!text.contains(fake_mesh_token), "mesh token left in {p:?}");
            assert!(!text.contains(fake_api_key), "api key left in {p:?}");
            assert!(!text.contains("/home/user/secret"), "path left in {p:?}");
            assert!(!text.contains("auto-1"), "automation left in {p:?}");
            let v: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(v["deviceId"], "d-hub-keep");
            assert_eq!(v["syncEpoch"], 4);
            assert_eq!(v["lastIncomingAt"], 777);
            assert_eq!(v["extraUnknownField"], "kept");
            assert_eq!(v["peers"][0]["id"], "d-peer-1");
            assert_eq!(v["peers"][0]["tokenSha256"], peer_token_hash);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "{p:?} must stay private");
            }
        }
        let loaded = load_hub_state(&path).expect("migrated state loads");
        assert_eq!(loaded.device_id, "d-hub-keep");
        assert!(loaded.peer_for_token("pair-secret-keep").is_some());

        // Second run is strictly idempotent and does not rewrite files.
        let before = std::fs::read(&path).unwrap();
        let second = purge_legacy_hub_snapshots(&path);
        assert_eq!(second.files_cleaned, 0);
        assert_eq!(second.temps_removed, 0);
        assert!(second.failed.is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), before);

        // Simulate a failed write by making the destination temp path a directory.
        let fail_dir = dir.join("fail-case");
        std::fs::create_dir_all(&fail_dir).unwrap();
        let fail_path = fail_dir.join("hub-state.json");
        std::fs::write(&fail_path, &raw_fixture).unwrap();
        let blocker = fail_dir.join(format!(".hub-state.json.{}.tmp", std::process::id()));
        std::fs::create_dir_all(&blocker).unwrap();
        let failed = purge_legacy_hub_snapshots(&fail_path);
        assert!(!failed.failed.is_empty(), "expected write failure");
        for err in &failed.failed {
            assert!(!err.contains(fake_mesh_token));
            assert!(!err.contains(fake_api_key));
            assert!(!err.contains("/home/user/secret"));
            assert_eq!(err, GENERIC_PURGE_ERR);
        }
        assert_eq!(std::fs::read_to_string(&fail_path).unwrap(), raw_fixture);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pair_then_local_task() {
        let mut st = HubState::empty();
        let code = st.rotate_pair().code;
        let peer = st.pair_with(&code, "d-laptop", "Laptop").unwrap();
        assert!(!peer.token.is_empty());
        assert!(st.pair.is_none());
        let hub_id = st.device_id.clone();
        let task = st.enqueue_local("Flash", "flash the pi").unwrap();
        assert_eq!(task.from_id, hub_id);
        assert_eq!(task.target_device_id, hub_id);
        assert_eq!(task.prompt, "flash the pi");
        assert_eq!(
            st.complete_task(&peer.id, &task.id, "nope", vec![], Some("done"))
                .unwrap_err(),
            CompleteError::Forbidden,
            "a paired computer must not complete this computer's task"
        );
        assert_eq!(st.inbox[0].status, "queued");
        let done = st
            .complete_task(&hub_id, &task.id, "blocked", vec![], Some("failed"))
            .expect("this computer completes its own task");
        assert_eq!(done.status, "failed");
        assert_eq!(
            st.complete_task(&hub_id, "missing-id", "x", vec![], None)
                .unwrap_err(),
            CompleteError::NotFound
        );
    }

    #[test]
    fn persist_omits_frame() {
        let dir = std::env::temp_dir().join(format!("grokhub-hub-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("hub-state.json");
        let mut st = HubState::empty();
        st.last_frame = Some(Arc::new(crate::PresenceFrame {
            data_url: "data:image/jpeg;base64,SECRETFRAME".into(),
            at: 9,
        }));
        save_hub_state(&path, &st).expect("save");
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("SECRETFRAME"));
        let loaded = load_hub_state(&path).expect("load");
        assert_eq!(loaded.device_id, st.device_id);
        assert!(loaded.last_frame.is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "hub-state.json holds pair tokens");
        }
        #[cfg(windows)]
        {
            let sddl = crate::win_acl::file_sddl(&path).expect("hub-state sddl");
            assert!(
                !crate::win_acl::sddl_allows_world(&sddl),
                "hub-state.json holds pair tokens; must be user-only DACL: {sddl}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hub_state_write_creates_private_before_bytes_land() {
        let src = include_str!("state.rs");
        let write = src
            .split("fn write_private_synced(")
            .nth(1)
            .and_then(|s| s.split("pub fn load_hub_state(").next())
            .expect("write_private_synced");
        assert!(
            write.contains("create_user_only") || write.contains("mode(0o600)"),
            "hub-state temp must be private before bytes land: {write}"
        );
        let save = src
            .split("pub fn save_hub_state(")
            .nth(1)
            .and_then(|s| s.split("pub fn write_private_synced(").next())
            .expect("save_hub_state");
        assert!(
            save.contains("write_hub_state_bytes_atomic("),
            "save_hub_state must write through write_hub_state_bytes_atomic: {save}"
        );
        let atomic = src
            .split("fn write_hub_state_bytes_atomic(")
            .nth(1)
            .and_then(|s| s.split("pub fn save_hub_state(").next())
            .expect("write_hub_state_bytes_atomic");
        assert!(
            atomic.contains("restrict_user_only") || atomic.contains("set_permissions"),
            "hub-state rename must re-assert private perms: {atomic}"
        );
    }

    #[test]
    fn state_for_disk_skips_the_live_frame_clone() {
        let src = include_str!("state.rs");
        let disk = src
            .split("pub fn state_for_disk(")
            .nth(1)
            .and_then(|s| s.split("pub fn save_hub_state(").next())
            .expect("state_for_disk");
        assert!(
            !disk.contains("st.clone()") && disk.contains("last_frame: None"),
            "persist must not clone a 400KB cabin frame then throw it away: {disk}"
        );
    }

    #[test]
    fn hub_frame_is_arc_and_snapshot_field_is_retired() {
        let src = include_str!("state.rs");
        let hub = src
            .split("pub struct HubState")
            .nth(1)
            .and_then(|s| s.split("impl HubState").next())
            .expect("HubState");
        assert!(
            !hub.contains("pub snapshot:"),
            "legacy plaintext snapshot field must be retired from HubState: {hub}"
        );
        assert!(
            hub.contains("last_frame: Option<Arc<PresenceFrame>>"),
            "GET /v1/frame must clone an Arc, not a 400KB JPEG under hub.lock(): {hub}"
        );
        let install = src
            .split("pub fn install_frame")
            .nth(1)
            .and_then(|s| s.split("pub enum PairError").next())
            .expect("install_frame");
        assert!(
            install.contains("Arc::new") && !install.contains("store_frame("),
            "install_frame must not re-decode the JPEG under hub.lock(): {install}"
        );
    }

    #[test]
    fn inhabit_claim_matches_named_peer() {
        let mut st = HubState::empty();
        let a_code = st.rotate_pair().code;
        let a = st.pair_with(&a_code, "a", "cabin-a").unwrap();
        let b_code = st.rotate_pair().code;
        let b = st.pair_with(&b_code, "b", "cabin-b").unwrap();
        st.store_inhabit(
            InhabitBundle {
                soul: "stay".into(),
                to_id: Some(b.id.clone()),
                to_name: Some(b.name.clone()),
                ..Default::default()
            },
            &a,
        );
        assert!(
            st.claim_inhabit(&a).is_none(),
            "the source cabin must not consume a bundle aimed at someone else"
        );
        assert!(st.inhabit.is_some());
        let got = st.claim_inhabit(&b).expect("dest");
        assert_eq!(got.to_id.as_deref(), Some(b.id.as_str()));
        assert!(st.inhabit.is_none());
    }

    #[test]
    fn expired_and_wrong_pair_codes() {
        let mut st = HubState::empty();
        st.pair = Some(PairCode {
            code: "ABC-234".into(),
            expires_at: 1,
            tries: 0,
        });
        assert_eq!(
            st.pair_with("ABC-234", "d-laptop", "Laptop").unwrap_err(),
            PairError::NoCode
        );
        st.pair = Some(PairCode {
            code: "ABC-234".into(),
            expires_at: now_ms() + 60_000,
            tries: 0,
        });
        assert_eq!(
            st.pair_with("ZZZ-999", "d-laptop", "Laptop").unwrap_err(),
            PairError::Mismatch
        );
        assert!(st.pair.is_some(), "a mismatch must leave the code live");
    }

    #[test]
    fn pair_code_burns_after_repeated_wrong_guesses() {
        let mut st = HubState::empty();
        let code = st.rotate_pair().code;
        // Six characters over a 32 symbol alphabet is ~30 bits. Left live for the full
        // 15 minute TTL a caller can guess thousands of times a second, so the code has
        // to stop accepting attempts long before the keyspace is in reach.
        for i in 1..crate::pair::PAIR_MAX_TRIES {
            assert_eq!(
                st.pair_with("ZZZ-999", "attacker", "Laptop").unwrap_err(),
                PairError::Mismatch
            );
            assert!(st.pair.is_some(), "still live after {i} wrong guesses");
        }
        assert_eq!(
            st.pair_with("ZZZ-999", "attacker", "Laptop").unwrap_err(),
            PairError::Mismatch
        );
        assert!(st.pair.is_none(), "the code must burn at PAIR_MAX_TRIES");
        assert_eq!(
            st.pair_with(&code, "d-laptop", "Laptop").unwrap_err(),
            PairError::NoCode,
            "even the real code is dead once it burned; the host rotates a new one"
        );

        // A correct guess never counts against the budget.
        let mut st = HubState::empty();
        let code = st.rotate_pair().code;
        for _ in 0..(crate::pair::PAIR_MAX_TRIES * 3) {
            let code = st.rotate_pair().code;
            assert!(st.pair_with(&code, "d-laptop", "Laptop").is_ok());
        }
        let _ = code;
    }

    #[test]
    fn peer_cannot_pair_as_the_hub() {
        let mut st = HubState::empty();
        let hub_id = st.device_id.clone();
        let code = st.rotate_pair().code;
        // `/v1/pair` and `/v1/status` both hand out the hub id, and every authorization
        // check downstream keys off these ids. A peer that could claim the hub's id would
        // pose as the hub to every other paired computer.
        assert_eq!(
            st.pair_with(&code, &hub_id, "Impostor").unwrap_err(),
            PairError::ReservedId
        );
        assert!(st.peers.is_empty(), "the impostor must not be registered");
        assert!(st.pair.is_some(), "a reserved id is not a wrong code");
        assert!(
            st.pair_with(&code, " ", "Laptop").is_ok(),
            "an ordinary device still pairs"
        );

        // Re-pairing the same real device is still allowed to rotate its token.
        let mut st = HubState::empty();
        let code = st.rotate_pair().code;
        let first = st.pair_with(&code, "d-laptop", "Laptop").unwrap();
        let code = st.rotate_pair().code;
        let again = st.pair_with(&code, "d-laptop", "Laptop").unwrap();
        assert_eq!(st.peers.len(), 1, "re-pairing must not duplicate the peer");
        assert_ne!(first.token, again.token, "re-pairing rotates the token");
    }

    #[test]
    fn pair_code_compare_is_constant_time() {
        use crate::pair::ct_eq;
        assert!(ct_eq(b"ABC234", b"ABC234"));
        assert!(!ct_eq(b"ABC234", b"ABC235"));
        assert!(!ct_eq(b"ABC234", b"ZZZ999"));
        assert!(!ct_eq(b"ABC234", b"ABC2345"), "length must not match");
        assert!(!ct_eq(b"", b"ABC234"));
        assert!(ct_eq(b"", b""));
    }

    #[test]
    fn local_task_queue_claims_and_requeues() {
        let mut st = HubState::empty();
        let hub_id = st.device_id.clone();
        assert!(st.enqueue_local("Flash", "   ").is_err());
        let done = st.enqueue_local("Done", "finish me").unwrap();
        st.complete_task(&hub_id, &done.id, "ok", vec![], Some("done"))
            .unwrap();
        assert_eq!(st.inbox[0].status, "done");
        assert!(clear_pending_after_complete(None));
        assert!(clear_pending_after_complete(Some(CompleteError::NotFound)));
        assert!(
            !clear_pending_after_complete(Some(CompleteError::Forbidden)),
            "a forbidden complete must keep pending so the claimed row can still finish"
        );
        for i in 0..90 {
            st.enqueue_local("local", &format!("do {i}")).unwrap();
        }
        assert_eq!(st.inbox.len(), 80);
        let mut stuck = HubState::empty();
        let hub = stuck.device_id.clone();
        let mut row = HubTask::enqueue(&hub, "cabin", &hub, "Flash", "flash the pi", 1);
        row.status = "claimed".into();
        stuck.inbox.push(row);
        assert_eq!(stuck.requeue_claimed_for(&hub), 1);
        assert_eq!(stuck.inbox[0].status, "queued");
        assert_eq!(stuck.take_next_queued(&hub).unwrap().status, "claimed");
        assert!(stuck.take_next_queued(&hub).is_none());
    }

    /// A hub-state.json written while phone pairing existed still loads: the phone's
    /// peer row, a phone task with `resultClaimed` and receipts, and stray keys.
    #[test]
    fn old_hub_state_with_phone_rows_still_loads() {
        let dir = std::env::temp_dir().join(format!("grokhub-old-hub-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("hub-state.json");
        let old = r#"{
  "deviceId": "d-hub",
  "deviceName": "cabin",
  "sharing": true,
  "port": 18766,
  "pair": null,
  "peers": [
    { "id": "d-phone", "name": "Pixel phone", "token": "tok-phone", "lastSeen": 5 },
    { "id": "d-laptop", "name": "user's laptop", "token": "tok-laptop", "lastSeen": 6 }
  ],
  "inbox": [
    {
      "id": "task-1",
      "fromId": "d-phone",
      "fromName": "Pixel phone",
      "targetDeviceId": "d-hub",
      "title": "Flash",
      "prompt": "flash the pi",
      "status": "done",
      "createdAt": 1,
      "result": "flashed",
      "receipts": [{ "cmd": "dd if=pi.img", "code": 0 }],
      "resultClaimed": true
    },
    {
      "id": "task-2",
      "fromId": "d-phone",
      "fromName": "Pixel phone",
      "targetDeviceId": "d-hub",
      "title": "Reboot",
      "prompt": "reboot the pi",
      "status": "queued",
      "createdAt": 2
    }
  ],
  "snapshot": null,
  "lastIncomingAt": 0,
  "inhabit": null,
  "consoleApiKey": "",
  "voiceClientSecret": null
}"#;
        std::fs::write(&path, old).unwrap();
        let st = load_hub_state(&path).expect("old hub-state.json must load");
        assert_eq!(st.device_id, "d-hub");
        // The phone row and its queued task go; its token no longer opens anything.
        assert_eq!(st.peers.len(), 1);
        assert_eq!(st.peers[0].name, "user's laptop");
        assert!(st.peer_for_token("tok-phone").is_none());
        assert_eq!(
            st.peer_for_token("tok-laptop").map(|p| p.id.as_str()),
            Some("d-laptop")
        );
        assert_eq!(st.inbox.len(), 1);
        assert_eq!(st.inbox[0].id, "task-1");
        assert_eq!(st.inbox[0].status, "done");
        assert_eq!(st.inbox[0].receipts[0].cmd, "dd if=pi.img");
        assert!(path.exists(), "a loadable state must not be quarantined");
        save_hub_state(&path, &st).expect("save");
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("resultClaimed"), "{raw}");
        assert!(!raw.contains("consoleApiKey"), "{raw}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn task_title_and_prompt_are_capped() {
        let t = HubTask::enqueue("a", "b", "c", "", &"y".repeat(20_000), 1);
        assert_eq!(t.title, "Remote task");
        assert_eq!(t.prompt.chars().count(), 16_000);
        let titled = HubTask::enqueue("a", "b", "c", &"x".repeat(200), "ok", 1);
        assert_eq!(titled.title.chars().count(), 120);
        let mut done = titled.clone();
        done.complete("ok", vec![], None);
        assert_eq!(done.status, "done");
        let mut failed = titled;
        failed.complete("nope", vec![], Some("failed"));
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.result.as_deref(), Some("nope"));
    }

    #[test]
    fn peer_tokens_are_never_written_in_plaintext_and_unpair_forgets_peer() {
        let dir = std::env::temp_dir().join(format!("grokhub-hashed-peer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("hub-state.json");
        let mut st = HubState::empty();
        let code = st.rotate_pair().code;
        let peer = st
            .pair_with_key(&code, "d-peer", "PeerBox", Some("pk-peer-hex"))
            .unwrap();
        let secret = peer.token.clone();
        assert!(!secret.is_empty());
        save_hub_state(&path, &st).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            !raw.contains(&secret),
            "plaintext bearer token must never be stored in hub-state.json: {raw}"
        );
        assert!(raw.contains("tokenSha256"), "{raw}");

        let mut reloaded = load_hub_state(&path).unwrap();
        assert_eq!(reloaded.sync_epoch, 1);
        assert_eq!(reloaded.peers.len(), 1);
        assert!(reloaded.peers[0].token.is_empty());
        assert_eq!(
            reloaded.peer_for_token(&secret).map(|p| p.id.as_str()),
            Some("d-peer")
        );
        assert!(reloaded.unpair_peer("d-peer"));
        assert_eq!(reloaded.sync_epoch, 2);
        assert!(reloaded.peers.is_empty());
        assert!(reloaded.peer_for_token(&secret).is_none());

        // Rolling back an incomplete pairing must not rotate sync_epoch.
        let code2 = reloaded.rotate_pair().code;
        let rolled_back = reloaded
            .pair_with_key(&code2, "d-rollback", "RollbackBox", Some("pk-2"))
            .unwrap();
        assert!(reloaded.remove_peer_without_rotating(&rolled_back.id));
        assert_eq!(reloaded.sync_epoch, 2);
        assert!(reloaded.peers.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mesh_link_peer_is_scoped_and_never_replaces_a_code_pairing() {
        let mut st = HubState::empty();
        st.device_id = "hub-self".into();
        assert!(!st.ensure_link_peer("hub-self", "Me", "mesh_a", 1));
        assert!(st.ensure_link_peer("hub-x", "X", "mesh_a", 1));
        assert!(st.is_link_peer("hub-x"));
        assert_eq!(st.peer_for_token("mesh_a").unwrap().id, "hub-x");
        assert!(!st.ensure_link_peer("hub-x", "X", "mesh_a", 2));
        // A stale mesh token is replaced.
        assert!(st.ensure_link_peer("hub-x", "X", "mesh_b", 3));
        assert!(st.peer_for_token("mesh_a").is_none());
        assert!(st.peer_for_token("mesh_b").unwrap().mesh_link);
        // Pairing by code takes the peer over: full access, its own token,
        // and the mesh token can no longer replace it.
        let code = st.rotate_pair().code;
        let paired = st.pair_with(&code, "hub-x", "X").unwrap();
        assert!(!paired.mesh_link);
        assert!(!st.is_link_peer("hub-x"));
        assert!(!st.ensure_link_peer("hub-x", "X", "mesh_b", 4));
        assert!(st.peer_for_token("mesh_b").is_none());
        assert_eq!(st.peer_for_token(&paired.token).unwrap().id, "hub-x");
        assert_eq!(st.peers.len(), 1);
        // The scope survives a save.
        st.ensure_link_peer("hub-y", "Y", "mesh_y", 5);
        let disk = state_for_disk(&st);
        let back: HubState = serde_json::from_str(&serde_json::to_string(&disk).unwrap()).unwrap();
        assert!(back.is_link_peer("hub-y"));
        assert!(!back.is_link_peer("hub-x"));
    }
}
