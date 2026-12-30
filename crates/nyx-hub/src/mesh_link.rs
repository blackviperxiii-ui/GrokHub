//! Mesh sync over HTTPS: the client half of [`nyx_core::mesh_sync`] for one
//! paired hub, and the mesh-link advert that opens a joined computer's own hub
//! back to the hub it joined, so either side can start a sync.
//!
//! Pages travel E2EE-sealed under the pairing's sync root key; the TLS
//! certificate is pinned by the caller's agent. A reply larger than
//! [`MAX_SYNC_REPLY`] is refused rather than cut short.

use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use nyx_core::amr::AmrStore;
use nyx_core::fleet_reconnect::{key_fingerprint, load_peers, upsert_peer, PeerIdentityRecord};
use nyx_core::fleet_sync_crypto::{SyncChunkAad, SyncEnvelope, SyncRootKey};
use nyx_core::hub_sync::{BlobChunk, AMR_DELTA_CHUNK_ID};
use nyx_core::mesh_chat::{blob_chunk_id, open_sealed_blob_chunk, seal_blob_chunk};
use nyx_core::mesh_sync::{MeshError, PeerLink, PulledPage, PushReceipt, SyncCursor, SyncPage};
use nyx_core::state::Peer;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Largest sync reply read. A full [`nyx_core::mesh_sync::MAX_PAGE_BYTES`]
/// page, sealed and base64'd, stays well under it.
pub const MAX_SYNC_REPLY: u64 = 4 * 1024 * 1024;

/// Most addresses one advert may name.
pub const MAX_ADVERT_ADDRESSES: usize = 8;

/// Whether a mesh-link peer (a hub this computer joined, dialing back) may
/// use `method path`: sync, heartbeat, unpair and the advert only. Compute,
/// snapshots, frames, the fleet list and shared agents stay with computers
/// paired here by code.
pub fn route_open_to_link(method: &tiny_http::Method, path: &str) -> bool {
    use tiny_http::Method;
    matches!(
        (method, path),
        (Method::Get | Method::Post, "/v1/sync/delta")
            | (Method::Get | Method::Post, "/v1/sync/blob")
            | (Method::Post, "/v1/fleet/heartbeat")
            | (Method::Post, "/v1/fleet/unpair")
            | (Method::Post, "/v1/fleet/mesh-link")
    )
}

/// The words for a Cloudflare Access challenge page.
pub const CF_BLOCKED: &str = "Cloudflare Access blocked this request. Enter your Access Service Token (Client ID and Secret) or check your Access policy.";

/// One paired hub, reached over HTTPS.
pub struct HttpPeerLink<'a> {
    /// Pinned to the hub's certificate (or a Cloudflare agent).
    pub agent: &'a nyx_core::http::Agent,
    /// `https://host:port`.
    pub base_url: &'a str,
    pub token: &'a str,
    /// The hub's id and name.
    pub hub_id: &'a str,
    pub hub_name: &'a str,
    /// This computer's id on that hub.
    pub device_id: &'a str,
    pub root_key: &'a SyncRootKey,
    /// Seals and opens pages; any store works, its contents are not touched.
    pub store: &'a AmrStore,
    /// Extra request headers (Cloudflare Access service token).
    pub headers: &'a [(String, String)],
    /// Lowest epoch accepted from the hub (from the last sync).
    pub min_epoch: u64,
    /// Epoch the hub last named; pushes are sealed under it.
    pub epoch: u64,
}

fn read_capped(resp: nyx_core::http::Response) -> Result<(u16, Option<String>, String), String> {
    let status = resp.status();
    let content_type = resp.header("content-type").map(str::to_string);
    let mut buf = Vec::new();
    resp.into_reader()
        .take(MAX_SYNC_REPLY + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() as u64 > MAX_SYNC_REPLY {
        return Err("The other computer's sync reply was too large.".into());
    }
    Ok((
        status,
        content_type,
        String::from_utf8_lossy(&buf).into_owned(),
    ))
}

fn refusal(status: u16, raw: &str) -> String {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| format!("The other computer answered {status}."))
}

impl HttpPeerLink<'_> {
    fn request(&self, req: nyx_core::http::Request) -> nyx_core::http::Request {
        let mut req = req
            .header("Authorization", &format!("Bearer {}", self.token))
            .any_status();
        for (name, value) in self.headers {
            req = req.header(name, value);
        }
        req
    }

    fn unreachable(&self) -> MeshError {
        MeshError::Failed(format!("Couldn't reach {}.", self.hub_name))
    }

    fn status_error(&self, status: u16, content_type: Option<&str>, raw: &str) -> MeshError {
        if nyx_core::fleet_remote::is_cloudflare_access_challenge(status, content_type, raw) {
            return MeshError::Failed(CF_BLOCKED.into());
        }
        match status {
            401 => MeshError::Failed(format!(
                "{} doesn't know this computer any more. Join again.",
                self.hub_name
            )),
            423 => MeshError::Locked(refusal(status, raw)),
            503 => MeshError::Unavailable(format!("Sync is unavailable on {}.", self.hub_name)),
            _ => MeshError::Failed(refusal(status, raw)),
        }
    }
}

fn url_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl PeerLink for HttpPeerLink<'_> {
    fn pull(
        &mut self,
        since: SyncCursor,
        expected: &nyx_core::hub_sync::SyncLogIds,
        max_bytes: usize,
    ) -> Result<PulledPage, MeshError> {
        let mut url = format!(
            "{}/v1/sync/delta?since={}&itemsSince={}&maxBytes={max_bytes}&syncProto=2",
            self.base_url, since.amr, since.items
        );
        if let Some(ref id) = expected.amr
            && !id.is_empty()
        {
            url.push_str(&format!("&amrLogId={}", url_encode_query(id)));
        }
        if let Some(ref id) = expected.items
            && !id.is_empty()
        {
            url.push_str(&format!("&itemsLogId={}", url_encode_query(id)));
        }
        let resp = self
            .request(self.agent.get(&url))
            .call()
            .map_err(|_| self.unreachable())?;
        let (status, content_type, raw) = read_capped(resp).map_err(MeshError::Failed)?;
        if status == 409 {
            if let Ok(body) = serde_json::from_str::<Value>(&raw)
                && let Some(reset_val) = body.get("resetRequired")
                && let Ok(reset) =
                    serde_json::from_value::<nyx_core::hub_sync::ResetRequired>(reset_val.clone())
            {
                return Err(MeshError::ResetRequired(reset));
            }
            return Err(self.status_error(status, content_type.as_deref(), &raw));
        }
        if status != 200 {
            return Err(self.status_error(status, content_type.as_deref(), &raw));
        }
        let body: Value = serde_json::from_str(&raw)
            .map_err(|_| MeshError::Failed("Malformed sync reply from peer.".into()))?;
        let min_epoch = self.min_epoch.max(1);
        let claimed = body["syncEpoch"].as_u64();
        if let Some(epoch) = claimed
            && epoch < min_epoch
        {
            return Err(MeshError::Failed(format!(
                "Peer sync epoch {epoch} cannot downgrade past {min_epoch}."
            )));
        }
        let env: SyncEnvelope = serde_json::from_value(body["envelope"].clone())
            .map_err(|_| MeshError::Failed("Malformed encrypted sync payload from peer.".into()))?;
        let aad = SyncChunkAad {
            hub_id: self.hub_id.to_string(),
            sender_id: self.hub_id.to_string(),
            recipient_id: self.device_id.to_string(),
            chunk_id: AMR_DELTA_CHUNK_ID.to_string(),
            seq: env.seq,
        };
        let delta = self
            .store
            .open_sealed_delta(&env, self.root_key, min_epoch, &aad)
            .map_err(|e| MeshError::Failed(e.to_string()))?;
        self.epoch = claimed.unwrap_or(min_epoch).max(env.epoch).max(min_epoch);
        let amr_log_id = body
            .get("amrLogId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| delta.amr_log_id.clone());
        let items_log_id = body
            .get("itemsLogId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| delta.items_log_id.clone());
        // An older hub names no items cursor and sends every item each time.
        let next = SyncCursor {
            amr: body["nextCursor"].as_u64().unwrap_or(since.amr),
            items: body["nextItemsCursor"].as_u64().unwrap_or(since.items),
        };
        Ok(PulledPage {
            delta,
            next,
            more: body["more"].as_bool().unwrap_or(false),
            amr_log_id,
            items_log_id,
        })
    }

    fn push(&mut self, page: &SyncPage) -> Result<PushReceipt, MeshError> {
        let env = self
            .store
            .seal_delta(
                &page.delta,
                self.root_key,
                self.epoch.max(1),
                self.hub_id,
                self.device_id,
                self.hub_id,
            )
            .map_err(|e| MeshError::Failed(e.to_string()))?;
        let url = format!("{}/v1/sync/delta", self.base_url);
        let resp = self
            .request(self.agent.post(&url))
            .send_json(json!({ "envelope": env }))
            .map_err(|_| self.unreachable())?;
        let (status, content_type, raw) = read_capped(resp).map_err(MeshError::Failed)?;
        if status == 409 {
            if let Ok(body) = serde_json::from_str::<Value>(&raw)
                && let Some(reset_val) = body.get("resetRequired")
                && let Ok(reset) =
                    serde_json::from_value::<nyx_core::hub_sync::ResetRequired>(reset_val.clone())
            {
                return Err(MeshError::ResetRequired(reset));
            }
            return Err(self.status_error(status, content_type.as_deref(), &raw));
        }
        if status != 200 {
            return Err(self.status_error(status, content_type.as_deref(), &raw));
        }
        let missing_blobs = serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| {
                v.get("missingBlobs").and_then(Value::as_array).map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
            })
            .unwrap_or_default();
        Ok(PushReceipt { missing_blobs })
    }

    fn pull_blob_chunk(
        &mut self,
        sha256: &str,
        offset: u64,
        max_bytes: usize,
    ) -> Result<BlobChunk, MeshError> {
        let url = format!(
            "{}/v1/sync/blob?sha256={sha256}&offset={offset}&maxBytes={max_bytes}",
            self.base_url
        );
        let resp = self
            .request(self.agent.get(&url))
            .call()
            .map_err(|_| self.unreachable())?;
        let (status, content_type, raw) = read_capped(resp).map_err(MeshError::Failed)?;
        if status == 404 {
            return Err(MeshError::Unavailable(
                "Blob or blob sync route unavailable on peer.".into(),
            ));
        }
        if status != 200 {
            return Err(self.status_error(status, content_type.as_deref(), &raw));
        }
        let body: Value = serde_json::from_str(&raw)
            .map_err(|_| MeshError::Failed("Malformed blob reply from peer.".into()))?;
        let min_epoch = self.min_epoch.max(1);
        let claimed = body["syncEpoch"].as_u64();
        if let Some(epoch) = claimed
            && epoch < min_epoch
        {
            return Err(MeshError::Failed(format!(
                "Peer sync epoch {epoch} cannot downgrade past {min_epoch}."
            )));
        }
        let env: SyncEnvelope = serde_json::from_value(body["envelope"].clone())
            .map_err(|_| MeshError::Failed("Malformed encrypted blob payload from peer.".into()))?;
        let aad = SyncChunkAad {
            hub_id: self.hub_id.to_string(),
            sender_id: self.hub_id.to_string(),
            recipient_id: self.device_id.to_string(),
            chunk_id: blob_chunk_id(sha256, offset),
            seq: offset,
        };
        let chunk = open_sealed_blob_chunk(&env, self.root_key, min_epoch, &aad)
            .map_err(MeshError::Failed)?;
        self.epoch = claimed.unwrap_or(min_epoch).max(env.epoch).max(min_epoch);
        Ok(chunk)
    }

    fn push_blob_chunk(&mut self, chunk: &BlobChunk) -> Result<(), MeshError> {
        let env = seal_blob_chunk(
            chunk,
            self.root_key,
            self.epoch.max(1),
            self.hub_id,
            self.device_id,
            self.hub_id,
        )
        .map_err(MeshError::Failed)?;
        let url = format!("{}/v1/sync/blob", self.base_url);
        let resp = self
            .request(self.agent.post(&url))
            .send_json(json!({ "envelope": env }))
            .map_err(|_| self.unreachable())?;
        let (status, content_type, raw) = read_capped(resp).map_err(MeshError::Failed)?;
        if status == 404 {
            return Err(MeshError::Unavailable(
                "Peer does not support attachment blob sync.".into(),
            ));
        }
        if status != 200 {
            return Err(self.status_error(status, content_type.as_deref(), &raw));
        }
        Ok(())
    }
}

/// A joined computer's own hub, offered to the hub it joined.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MeshLinkAdvert {
    /// The advertiser's own hub id; it must be its id on the receiving hub.
    pub hub_id: String,
    pub port: u16,
    /// SHA-256 of the advertiser's hub TLS certificate, to pin.
    pub cert_fingerprint: String,
    /// `ip:port` on the LAN or the tailnet.
    #[serde(default)]
    pub addresses: Vec<String>,
    /// MagicDNS name (`host.tailnet.ts.net`), when on a tailnet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_dns_name: Option<String>,
}

fn is_tailnet_v4(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

fn valid_ts_name(name: &str) -> bool {
    let name = name.trim_end_matches('.');
    name.ends_with(".ts.net")
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// Record the advertiser as a computer this hub can dial: pin its certificate
/// and save a `mesh_link` peer record. Only LAN, loopback and tailnet
/// addresses are kept, so a paired computer can't point this hub at the
/// internet. A computer this hub already joined by code keeps that record.
/// Returns whether a mesh link was recorded.
pub fn accept_advert(
    config_dir: &Path,
    sync_keys: &dyn nyx_agent::keyring_blob::Backend,
    peer: &Peer,
    advert: &MeshLinkAdvert,
    now: u64,
) -> Result<bool, (u16, String)> {
    if advert.hub_id.trim() != peer.id {
        return Err((409, "Mesh link hub id does not match this pairing.".into()));
    }
    match nyx_agent::fleet_keys::load_sync_root_key(sync_keys, &peer.id) {
        Ok(Some(_)) => {}
        Ok(None) => return Err((403, "E2EE sync key missing for this device.".into())),
        Err(why) => return Err((500, why)),
    }
    let fp = nyx_core::http::normalize_cert_fingerprint(&advert.cert_fingerprint)
        .ok_or_else(|| (400, "Invalid certificate fingerprint.".to_string()))?;
    let mut lan = Vec::new();
    let mut tailnet = Vec::new();
    for raw in advert.addresses.iter().take(MAX_ADVERT_ADDRESSES) {
        let Ok(addr) = raw.trim().parse::<SocketAddr>() else {
            continue;
        };
        match addr.ip() {
            IpAddr::V4(v4) if is_tailnet_v4(v4) => tailnet.push(addr.to_string()),
            // Loopback only in tests: a peer has no business pointing this
            // hub at its own local ports.
            IpAddr::V4(v4) if v4.is_private() || (cfg!(test) && v4.is_loopback()) => {
                lan.push(addr.to_string())
            }
            _ => {}
        }
    }
    let dns = advert
        .tailscale_dns_name
        .as_deref()
        .map(str::trim)
        .filter(|n| valid_ts_name(n))
        .map(|n| n.trim_end_matches('.').to_string());
    let first = lan
        .first()
        .or(tailnet.first())
        .cloned()
        .or_else(|| dns.as_ref().map(|n| format!("{n}:{}", advert.port)))
        .ok_or_else(|| {
            (
                400,
                "No LAN or tailnet address to reach this computer.".to_string(),
            )
        })?;

    let existing = load_peers(config_dir)
        .into_iter()
        .find(|r| r.hub_id == peer.id);
    if existing.as_ref().is_some_and(|r| !r.mesh_link) {
        return Ok(false);
    }
    nyx_agent::fleet_keys::store_peer_cert_fingerprint(sync_keys, &peer.id, Some(&fp))
        .map_err(|why| (500, why))?;
    let keep_last = existing
        .as_ref()
        .map(|r| r.last_address.clone())
        .filter(|a| lan.contains(a) || tailnet.contains(a));
    let record = PeerIdentityRecord {
        hub_id: peer.id.clone(),
        hub_name: peer.name.clone(),
        public_key: peer.public_key.clone(),
        key_fingerprint: peer.public_key.as_deref().map(key_fingerprint),
        last_address: keep_last.unwrap_or(first),
        lan_addresses: lan,
        tailscale_addresses: tailnet,
        tailscale_dns_name: dns,
        cloudflare_url: None,
        joined_at: existing.map_or(now, |r| r.joined_at),
        mesh_link: true,
    };
    upsert_peer(config_dir, record).map_err(|why| (500, why))?;
    Ok(true)
}

/// Forget the mesh link a computer opened here (its unpair), keeping any
/// record this hub made by joining it.
pub fn drop_mesh_link(
    config_dir: &Path,
    sync_keys: &dyn nyx_agent::keyring_blob::Backend,
    peer_id: &str,
) {
    let is_link = load_peers(config_dir)
        .iter()
        .any(|r| r.hub_id == peer_id && r.mesh_link);
    if is_link {
        let _ = nyx_core::fleet_reconnect::remove_peer(config_dir, peer_id);
        let _ = nyx_agent::fleet_keys::store_peer_cert_fingerprint(sync_keys, peer_id, None);
    }
}

/// Offer this computer's hub to a hub it joined. `Ok(true)` once recorded
/// there, `Ok(false)` when that hub keeps its own join or predates mesh links.
pub fn advertise(
    agent: &nyx_core::http::Agent,
    base_url: &str,
    token: &str,
    headers: &[(String, String)],
    advert: &MeshLinkAdvert,
) -> Result<bool, String> {
    let mut req = agent
        .post(&format!("{base_url}/v1/fleet/mesh-link"))
        .header("Authorization", &format!("Bearer {token}"))
        .any_status();
    for (name, value) in headers {
        req = req.header(name, value);
    }
    let resp = req
        .send_json(advert)
        .map_err(|_| "Couldn't reach the other computer.".to_string())?;
    let (status, _, raw) = read_capped(resp)?;
    match status {
        200 => Ok(serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v["linked"].as_bool())
            .unwrap_or(false)),
        404 => Ok(false),
        _ => Err(refusal(status, &raw)),
    }
}

#[cfg(test)]
#[path = "mesh_link_tests.rs"]
mod tests;
