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
use nyx_core::fleet_reconnect::{
    is_tailscale_ip, key_fingerprint, load_peers, upsert_peer, PeerIdentityRecord,
};
use nyx_core::fleet_sync_crypto::{SyncChunkAad, SyncEnvelope, SyncRootKey};
use nyx_core::hub_sync::{BlobChunk, AMR_DELTA_CHUNK_ID};
use nyx_core::mesh_chat::{blob_chunk_id, open_sealed_blob_chunk, seal_blob_chunk};
use nyx_core::mesh_sync::{
    MeshError, PeerCapabilities, PeerLink, PulledPage, PushReceipt, SyncCursor, SyncPage,
};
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

/// Why a paired computer gave no answer. The words never carry an address,
/// token or reply body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkFault {
    Dns,
    Refused,
    Timeout,
    /// The certificate isn't the pinned one. Nothing was sent.
    CertificateMismatch,
    Tls,
    Interrupted,
    Unreachable,
}

impl LinkFault {
    pub fn of(error: &nyx_core::http::Error) -> Self {
        use nyx_core::http::{Error, TransportKind};
        let Error::Transport { kind, message } = error else {
            return Self::Unreachable;
        };
        // The message starts with the URL, whose host could read like a cause.
        let why = message
            .split_once(": ")
            .map_or(message.as_str(), |(_, rest)| rest)
            .to_ascii_lowercase();
        let says = |words: &[&str]| words.iter().any(|w| why.contains(w));
        if says(&[
            "applicationverificationfailure",
            "application verification failure",
        ]) {
            Self::CertificateMismatch
        } else if *kind == TransportKind::Dns
            || says(&[
                "dns error",
                "name or service not known",
                "nodename nor servname",
                "no such host",
                "name resolution",
                "failed to lookup",
                "temporary failure in name resolution",
            ])
        {
            Self::Dns
        } else if says(&["timed out", "timeout", "did not properly respond"]) {
            Self::Timeout
        } else if says(&["certificate", "tls", "handshake", "alert"]) {
            Self::Tls
        } else if says(&["refused"]) {
            Self::Refused
        } else if *kind == TransportKind::Io {
            Self::Interrupted
        } else {
            Self::Unreachable
        }
    }

    pub fn message(self, hub_name: &str) -> String {
        let why = match self {
            Self::CertificateMismatch => {
                return format!(
                    "{hub_name}'s certificate doesn't match the one saved when you paired. Nothing was sent. Pair again if you reinstalled it."
                );
            }
            Self::Dns => ": its name didn't resolve.",
            Self::Refused => ": the connection was refused. Is the app open there?",
            Self::Timeout => ": the connection timed out.",
            Self::Tls => ": the secure connection failed.",
            Self::Interrupted => ": the connection dropped.",
            Self::Unreachable => ".",
        };
        format!("Couldn't reach {hub_name}{why}")
    }
}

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
    /// Attachments larger than this wait (battery, gaming, metered).
    pub max_auto_blob: Option<u64>,
    /// Why the last request got no answer.
    pub fault: Option<LinkFault>,
    /// Caps the peer advertised on the last pull. Push withholds opt-in data
    /// until the peer has named them.
    pub peer_caps: std::sync::Mutex<nyx_core::hub_sync::SyncCaps>,
    /// Capability tokens (e.g. memory_docs) advertised by the peer.
    pub peer_capabilities: nyx_core::mesh_sync::PeerCapabilities,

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

fn parse_capabilities(body: &Value) -> PeerCapabilities {
    let Some(arr) = body.get("capabilities").and_then(Value::as_array) else {
        return PeerCapabilities::default();
    };
    let list: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    PeerCapabilities::from_list(&list)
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

    fn unreachable(&mut self, error: &nyx_core::http::Error) -> MeshError {
        let fault = LinkFault::of(error);
        self.fault = Some(fault);
        MeshError::Failed(fault.message(self.hub_name))
    }

    /// POST a sealed envelope. A 409 naming another epoch this link accepts is
    /// resealed under it and sent once more. `more` is included on delta pushes
    /// so a multipage `cursor_expired` snapshot is not reconciled early.
    fn post_sealed(
        &mut self,
        url: &str,
        seal: &dyn Fn(&Self, u64) -> Result<SyncEnvelope, MeshError>,
        more: Option<bool>,
    ) -> Result<(u16, Option<String>, String), MeshError> {
        let mut retried = false;
        loop {
            let epoch = self.epoch.max(1);
            let env = seal(self, epoch)?;
            let body = match more {
                Some(m) => json!({ "envelope": env, "more": m }),
                None => json!({ "envelope": env }),
            };
            let resp = self
                .request(self.agent.post(url))
                .send_json(body)
                .map_err(|e| self.unreachable(&e))?;
            let reply = read_capped(resp).map_err(MeshError::Failed)?;
            if reply.0 != 409 || retried {
                return Ok(reply);
            }
            let named = serde_json::from_str::<Value>(&reply.2)
                .ok()
                .and_then(|v| v["syncEpoch"].as_u64());
            let Some(named) = named.filter(|n| *n != epoch) else {
                return Ok(reply);
            };
            let min_epoch = self.min_epoch.max(1);
            if named < min_epoch {
                return Err(MeshError::Failed(format!(
                    "Peer sync epoch {named} cannot downgrade past {min_epoch}."
                )));
            }
            self.epoch = named;
            retried = true;
        }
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
    fn peer_id(&self) -> &str {
        self.hub_id
    }

    fn receiver_caps(&self) -> nyx_core::hub_sync::SyncCaps {
        self.peer_caps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn peer_capabilities(&self) -> nyx_core::mesh_sync::PeerCapabilities {
        self.peer_capabilities
    }

    fn pull(
        &mut self,
        since: SyncCursor,
        expected: &nyx_core::hub_sync::SyncLogIds,
        max_bytes: usize,
    ) -> Result<PulledPage, MeshError> {
        let caps = self
            .store
            .root()
            .parent()
            .map(nyx_core::app_json::local_sync_caps)
            .unwrap_or(nyx_core::hub_sync::SyncCaps {
                chat_state: true,
                personal_locations: false,
                attachment_max_bytes: None,
            });
        let attach_q = caps
            .attachment_max_bytes
            .map(|b| format!("&attachmentMaxBytes={b}"))
            .unwrap_or_default();
        let mut url = format!(
            "{}/v1/sync/delta?since={}&itemsSince={}&maxBytes={max_bytes}&chatState={}&personalLocations={}{attach_q}&syncProto=2",
            self.base_url,
            since.amr,
            since.items,
            u8::from(caps.chat_state),
            u8::from(caps.personal_locations)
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
        {
            let caps_csv = nyx_core::mesh_sync::PeerCapabilities::local().to_csv();
            if !caps_csv.is_empty() {
                url.push_str(&format!("&caps={}", url_encode_query(&caps_csv)));
            }
        }

        let resp = self
            .request(self.agent.get(&url))
            .call()
            .map_err(|e| self.unreachable(&e))?;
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
        let caps = parse_capabilities(&body);
        self.peer_capabilities.memory_docs |= caps.memory_docs;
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
        if let Some(caps) = delta.caps.clone() {
            *self.peer_caps.lock().unwrap_or_else(|e| e.into_inner()) = caps;
        }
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
        let url = format!("{}/v1/sync/delta", self.base_url);
        let (status, content_type, raw) = self.post_sealed(
            &url,
            &|link, epoch| {
                link.store
                    .seal_delta(
                        &page.delta,
                        link.root_key,
                        epoch,
                        link.hub_id,
                        link.device_id,
                        link.hub_id,
                    )
                    .map_err(|e| MeshError::Failed(e.to_string()))
            },
            Some(page.more),
        )?;
        if status != 200 {
            return Err(self.status_error(status, content_type.as_deref(), &raw));
        }
        let parsed = serde_json::from_str::<Value>(&raw).ok();
        if let Some(ref v) = parsed {
            let caps = parse_capabilities(v);
            self.peer_capabilities.memory_docs |= caps.memory_docs;
        }
        let missing_blobs = parsed
            .as_ref()
            .and_then(|v| {
                v.get("missingBlobs").and_then(Value::as_array).map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            if let Some(s) = item.as_str() {
                                return Some(nyx_core::mesh_sync::MissingBlob::sha(s));
                            }
                            let sha = item.get("sha256")?.as_str()?.to_string();
                            let offset = item.get("offset").and_then(Value::as_u64).unwrap_or(0);
                            let bitmap = item
                                .get("bitmap")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            Some(nyx_core::mesh_sync::MissingBlob {
                                sha256: sha,
                                offset,
                                bitmap,
                            })
                        })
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
            .map_err(|e| self.unreachable(&e))?;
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
        if self.max_auto_blob.is_some_and(|max| chunk.total_size > max) {
            return Err(MeshError::Unavailable(
                "Large attachment waits while sync is saving power or data.".into(),
            ));
        }
        Ok(chunk)
    }

    fn push_blob_chunk(&mut self, chunk: &BlobChunk) -> Result<(), MeshError> {
        // Not sent, and not an error: the peer keeps it pending, and the other
        // attachments in this run still go.
        if self.max_auto_blob.is_some_and(|max| chunk.total_size > max) {
            return Ok(());
        }
        let url = format!("{}/v1/sync/blob", self.base_url);
        let (status, content_type, raw) = self.post_sealed(
            &url,
            &|link, epoch| {
                seal_blob_chunk(
                    chunk,
                    link.root_key,
                    epoch,
                    link.hub_id,
                    link.device_id,
                    link.hub_id,
                )
                .map_err(MeshError::Failed)
            },
            None,
        )?;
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
    /// The advertiser's Cloudflare Tunnel, `https://` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare_url: Option<String>,
}

/// An `https://` tunnel hostname on a real domain, else nothing.
fn tunnel_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if !raw.starts_with("https://") {
        return None;
    }
    let url = nyx_core::fleet_remote::normalize_tunnel_hostname(raw).ok()?;
    // A tailnet name belongs in `tailscale_dns_name`, where it is pinned.
    let host = url.strip_prefix("https://")?.split(':').next()?;
    (!host.ends_with(".ts.net")).then_some(url)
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
/// and save a `mesh_link` peer record. Only LAN and tailnet addresses (IPv4 or
/// IPv6) are kept, so a paired computer can't point this hub at the internet;
/// the one exception is its own HTTPS tunnel, kept only when the pairing has
/// an identity key to check the answer against. A computer this hub already
/// joined by code keeps that record.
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
    let mut link_local = Vec::new();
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
            ip @ IpAddr::V6(_) if is_tailscale_ip(&ip) => tailnet.push(addr.to_string()),
            IpAddr::V6(v6) if v6.is_unique_local() => lan.push(addr.to_string()),
            IpAddr::V6(v6) if v6.is_unicast_link_local() => link_local.push(addr.to_string()),
            _ => {}
        }
    }
    let dns = advert
        .tailscale_dns_name
        .as_deref()
        .map(str::trim)
        .filter(|n| valid_ts_name(n))
        .map(|n| n.trim_end_matches('.').to_string());
    let tunnel = advert
        .cloudflare_url
        .as_deref()
        .filter(|_| peer.public_key.is_some())
        .and_then(tunnel_url);
    let first = lan
        .first()
        .or(tailnet.first())
        .or(link_local.first())
        .cloned()
        .or_else(|| dns.as_ref().map(|n| format!("{n}:{}", advert.port)))
        .or_else(|| tunnel.clone())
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
    lan.append(&mut link_local);
    let keep_last = existing
        .as_ref()
        .map(|r| r.last_address.clone())
        .filter(|a| lan.contains(a) || tailnet.contains(a) || tunnel.as_ref() == Some(a));
    let existing_os = existing.as_ref().and_then(|r| r.os.clone());
    let record = PeerIdentityRecord {
        hub_id: peer.id.clone(),
        hub_name: peer.name.clone(),
        public_key: peer.public_key.clone(),
        key_fingerprint: peer.public_key.as_deref().map(key_fingerprint),
        last_address: keep_last.unwrap_or(first),
        lan_addresses: lan,
        tailscale_addresses: tailnet,
        tailscale_dns_name: dns,
        cloudflare_url: tunnel,
        joined_at: existing.map_or(now, |r| r.joined_at),
        mesh_link: true,
        os: existing_os,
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
    let post = |advert: &MeshLinkAdvert| {
        let mut req = agent
            .post(&format!("{base_url}/v1/fleet/mesh-link"))
            .header("Authorization", &format!("Bearer {token}"))
            .any_status();
        for (name, value) in headers {
            req = req.header(name, value);
        }
        let resp = req
            .send_json(advert)
            .map_err(|e| LinkFault::of(&e).message("the other computer"))?;
        read_capped(resp)
    };
    let (mut status, _, mut raw) = post(advert)?;
    // An older hub refuses a field it doesn't know.
    if status == 400 && advert.cloudflare_url.is_some() {
        (status, _, raw) = post(&MeshLinkAdvert {
            cloudflare_url: None,
            ..advert.clone()
        })?;
    }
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
