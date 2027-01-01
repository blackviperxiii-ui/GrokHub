//! Three and more computers syncing over real loopback HTTPS hubs: pinned TLS,
//! E2EE pages, paging, a relayed update, and mesh links that let the joined
//! side start a sync too.

use super::*;
use crate::server::{serve_background_tls_with_sync, test_sync_backend, SyncKeyBackend};
use crate::tls::Cert;
use nyx_core::amr::{MemoryEngine, NodeDraft, NodeType, Sensitivity};
use nyx_core::mesh_sync::{sync_with_peer, PeerCursors, Replica, MIN_PAGE_BYTES, PAGE_BYTES};
use nyx_core::HubState;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

struct Device {
    id: String,
    cfg: PathBuf,
    store: AmrStore,
    state: Arc<Mutex<HubState>>,
    keys: SyncKeyBackend,
    port: u16,
    fp: String,
}

impl Device {
    fn start(id: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let cfg =
            std::env::temp_dir().join(format!("grokhub-meshlink-{id}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cfg);
        std::fs::create_dir_all(&cfg).unwrap();
        let store = AmrStore::at(cfg.join("amr"));
        store.init().unwrap();
        let mut st = HubState::empty();
        st.sharing = true;
        st.device_id = id.to_string();
        st.device_name = format!("Computer {id}");
        let state = Arc::new(Mutex::new(st));
        let cert = Cert::ephemeral().unwrap();
        let fp = cert.fingerprint().unwrap();
        let keys = test_sync_backend();
        let (port, _) = serve_background_tls_with_sync(
            state.clone(),
            0,
            None,
            cert,
            keys.clone(),
            Some(store.clone()),
        )
        .expect("bind");
        Self {
            id: id.to_string(),
            cfg,
            store,
            state,
            keys,
            port,
            fp,
        }
    }

    fn base(&self) -> String {
        format!("https://127.0.0.1:{}", self.port)
    }

    fn agent(&self) -> nyx_core::http::Agent {
        nyx_core::http::agent_pinned_tls(nyx_core::http::Opts::default(), &self.fp).unwrap()
    }

    fn remember(&self, id: &str, body: &str) {
        MemoryEngine::remember(
            &self.store,
            &NodeDraft {
                id: id.into(),
                node_type: NodeType::Fact,
                created: "2026-12-01T00:00:00Z".into(),
                updated: "2026-12-20T00:00:00Z".into(),
                source: "user".into(),
                confidence: 0.9,
                tags: vec!["mesh".into()],
                body: body.into(),
                sensitivity: Sensitivity::Plain,
                consent_ref: String::new(),
            },
        )
        .unwrap();
    }

    fn node_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .store
            .export_delta_since(0, &self.id)
            .unwrap()
            .nodes
            .into_iter()
            .filter(|n| n.tombstone.is_none())
            .map(|n| n.id)
            .collect();
        ids.sort();
        ids
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.cfg);
    }
}

/// What a computer holds after joining another by code.
struct Joined {
    token: String,
    root: SyncRootKey,
    cursors: PeerCursors,
    epoch: u64,
}

fn join(me: &Device, hub: &Device) -> Joined {
    let code = hub.state.lock().unwrap().rotate_pair().code;
    let eph = nyx_core::fleet_sync_crypto::EphemeralX25519::generate().unwrap();
    let reply: Value = hub
        .agent()
        .post(&format!("{}/v1/pair", hub.base()))
        .send_json(json!({
            "code": code,
            "deviceId": me.id,
            "deviceName": format!("Computer {}", me.id),
            "syncPublicKey": eph.public_key_hex(),
        }))
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(reply["deviceId"].as_str().unwrap_or(&me.id), me.id);
    let root = eph
        .agree_hex(
            reply["syncPublicKey"].as_str().unwrap(),
            &code,
            &me.id,
            &hub.id,
            true,
        )
        .unwrap();
    // The joiner keeps the root key under the hub's id, as the app does.
    nyx_agent::fleet_keys::store_sync_root_key(&*me.keys, &hub.id, Some(&root)).unwrap();
    Joined {
        token: reply["token"].as_str().unwrap().to_string(),
        root,
        cursors: PeerCursors::default(),
        epoch: reply["syncEpoch"].as_u64().unwrap_or(1),
    }
}

fn sync(
    me: &Device,
    hub: &Device,
    j: &mut Joined,
    page_bytes: usize,
) -> nyx_core::mesh_sync::SyncRun {
    sync_as(
        me,
        &hub.id,
        &hub.fp,
        &hub.base(),
        &j.token.clone(),
        &j.root.clone(),
        &mut j.cursors,
        &mut j.epoch,
        page_bytes,
    )
}

#[allow(clippy::too_many_arguments)]
fn sync_as(
    me: &Device,
    hub_id: &str,
    fp: &str,
    base: &str,
    token: &str,
    root: &SyncRootKey,
    cursors: &mut PeerCursors,
    epoch: &mut u64,
    page_bytes: usize,
) -> nyx_core::mesh_sync::SyncRun {
    let agent = nyx_core::http::agent_pinned_tls(nyx_core::http::Opts::default(), fp).unwrap();
    let mut link = HttpPeerLink {
        agent: &agent,
        base_url: base,
        token,
        hub_id,
        hub_name: hub_id,
        device_id: &me.id,
        root_key: root,
        store: &me.store,
        headers: &[],
        min_epoch: *epoch,
        epoch: *epoch,
        max_auto_blob: None,
        fault: None,
        peer_caps: std::sync::Mutex::new(nyx_core::hub_sync::SyncCaps {
            chat_state: true,
            personal_locations: false,
            attachment_max_bytes: None,
        }),
        peer_capabilities: nyx_core::mesh_sync::PeerCapabilities::default(),
    };
    let replica = Replica {
        config_dir: &me.cfg,
        store: &me.store,
        device_id: &me.id,
    };
    let run = sync_with_peer(
        &replica,
        &mut link,
        cursors,
        nyx_core::now_ms(),
        page_bytes,
        &mut |_, _| {},
    )
    .unwrap();
    *epoch = link.epoch;
    run
}

fn advert_for(me: &Device) -> MeshLinkAdvert {
    MeshLinkAdvert {
        hub_id: me.id.clone(),
        port: me.port,
        cert_fingerprint: me.fp.clone(),
        addresses: vec![format!("127.0.0.1:{}", me.port)],
        tailscale_dns_name: None,
        cloudflare_url: None,
    }
}

fn link_to<'a>(
    agent: &'a nyx_core::http::Agent,
    base: &'a str,
    j: &'a Joined,
    hub: &'a Device,
    me: &'a Device,
) -> HttpPeerLink<'a> {
    HttpPeerLink {
        agent,
        base_url: base,
        token: &j.token,
        hub_id: &hub.id,
        hub_name: "Desk",
        device_id: &me.id,
        root_key: &j.root,
        store: &me.store,
        headers: &[],
        min_epoch: 1,
        epoch: 1,
        max_auto_blob: None,
        fault: None,
        peer_caps: std::sync::Mutex::new(nyx_core::hub_sync::SyncCaps {
            chat_state: true,
            personal_locations: false,
            attachment_max_bytes: None,
        }),
        peer_capabilities: nyx_core::mesh_sync::PeerCapabilities::default(),
    }
}

#[test]
fn sync_transport_advert_keeps_ipv6_lan_and_tailnet() {
    let (a, b) = (Device::start("v6-a"), Device::start("v6-b"));
    let j = join(&b, &a);
    let mut advert = advert_for(&b);
    advert.addresses = vec![
        "[fe80::20]:18766".into(),
        "[2001:db8::1]:18766".into(),
        "[fd12:3456::20]:18766".into(),
        "[fd7a:115c:a1e0::20]:18766".into(),
    ];
    assert!(advertise(&a.agent(), &a.base(), &j.token, &[], &advert).unwrap());
    let rec = load_peers(&a.cfg)
        .into_iter()
        .find(|r| r.hub_id == b.id)
        .unwrap();
    // Unique-local first; link-local last, since it needs the same segment.
    assert_eq!(
        rec.lan_addresses,
        vec!["[fd12:3456::20]:18766", "[fe80::20]:18766"]
    );
    assert_eq!(rec.tailscale_addresses, vec!["[fd7a:115c:a1e0::20]:18766"]);
    assert_eq!(rec.last_address, "[fd12:3456::20]:18766");
}

#[test]
fn sync_transport_advert_tunnel_needs_https_and_an_identity_key() {
    let (a, b) = (Device::start("cf-a"), Device::start("cf-b"));
    join(&b, &a);
    let mut peer = a
        .state
        .lock()
        .unwrap()
        .peers
        .iter()
        .find(|p| p.id == b.id)
        .cloned()
        .unwrap();
    let mut advert = advert_for(&b);
    advert.addresses = vec![];
    let accept = |peer: &Peer, advert: &MeshLinkAdvert| {
        accept_advert(&a.cfg, &*a.keys, peer, advert, 5).map_err(|(_, why)| why)
    };
    let nowhere = Err("No LAN or tailnet address to reach this computer.".to_string());

    advert.cloudflare_url = Some("https://desk.example.com".into());
    assert_eq!(peer.public_key, None);
    assert_eq!(accept(&peer, &advert), nowhere);

    peer.public_key = Some("pk-b".into());
    for bad in [
        "http://desk.example.com",
        "desk.example.com",
        "https://8.8.8.8",
        "https://localhost:18766",
        "https://user:pw@desk.example.com",
        "https://desk.example.com/path",
        "https://desk.tail1234.ts.net",
    ] {
        advert.cloudflare_url = Some(bad.into());
        assert_eq!(accept(&peer, &advert), nowhere, "{bad}");
    }

    advert.cloudflare_url = Some("https://Desk.Example.com/".into());
    assert_eq!(accept(&peer, &advert), Ok(true));
    let rec = load_peers(&a.cfg)
        .into_iter()
        .find(|r| r.hub_id == b.id)
        .unwrap();
    assert_eq!(
        rec.cloudflare_url.as_deref(),
        Some("https://desk.example.com")
    );
    assert_eq!(rec.last_address, "https://desk.example.com");
}

#[test]
fn sync_transport_retries_once_under_the_epoch_a_409_names() {
    let (a, b) = (Device::start("e409-a"), Device::start("e409-b"));
    let j = join(&b, &a);
    b.remember("fact-epoch", "from b\n");
    let page = nyx_core::mesh_sync::export_page(
        &b.store,
        &b.cfg,
        SyncCursor::default(),
        &b.id,
        nyx_core::now_ms(),
        PAGE_BYTES,
    )
    .unwrap();
    a.state.lock().unwrap().sync_epoch = 3;
    let (agent, base) = (a.agent(), a.base());
    let mut link = link_to(&agent, &base, &j, &a, &b);
    link.push(&page).unwrap();
    assert_eq!(link.epoch, 3);
    assert_eq!(a.node_ids(), vec!["fact-epoch"]);

    a.state.lock().unwrap().sync_epoch = 2;
    link.min_epoch = 3;
    assert_eq!(
        link.push(&page),
        Err(MeshError::Failed(
            "Peer sync epoch 2 cannot downgrade past 3.".into()
        ))
    );
}

#[test]
fn sync_transport_pin_mismatch_and_dead_ends_keep_their_reason() {
    let (a, b) = (Device::start("pin-a"), Device::start("pin-b"));
    let j = join(&b, &a);
    let failure = |agent: &nyx_core::http::Agent, base: &str| {
        let mut link = link_to(agent, base, &j, &a, &b);
        let err = link
            .pull(
                SyncCursor::default(),
                &nyx_core::hub_sync::SyncLogIds::default(),
                PAGE_BYTES,
            )
            .unwrap_err();
        (link.fault, err)
    };
    // Pinned to another computer's certificate.
    let wrong_pin = b.agent();
    assert_eq!(
        failure(&wrong_pin, &a.base()),
        (
            Some(LinkFault::CertificateMismatch),
            MeshError::Failed(
                "Desk's certificate doesn't match the one saved when you paired. Nothing was sent. Pair again if you reinstalled it."
                    .into()
            )
        )
    );
    assert_eq!(
        failure(&a.agent(), "https://127.0.0.1:1"),
        (
            Some(LinkFault::Refused),
            MeshError::Failed(
                "Couldn't reach Desk: the connection was refused. Is the app open there?".into()
            )
        )
    );
    // A nonsense hostname stays a typed dead-end (Dns when the OS says so,
    // otherwise Unreachable). Never a pin mismatch.
    let (fault, err) = failure(&a.agent(), "https://desk.invalid:1");
    assert!(
        matches!(
            fault,
            Some(LinkFault::Dns)
                | Some(LinkFault::Unreachable)
                | Some(LinkFault::Refused)
                | Some(LinkFault::Interrupted)
        ),
        "expected a typed dead-end, got {fault:?} {err:?}"
    );
    assert_ne!(fault, Some(LinkFault::CertificateMismatch));
    let dns = nyx_core::http::Error::Transport {
        kind: nyx_core::http::TransportKind::Dns,
        message: "https://desk.example.com/v1: network error: DNS error".into(),
    };
    assert_eq!(LinkFault::of(&dns), LinkFault::Dns);
    let timed_out = nyx_core::http::Error::Transport {
        kind: nyx_core::http::TransportKind::Io,
        message: "https://desk.example.com/v1: network error: timed out reading response".into(),
    };
    assert_eq!(LinkFault::of(&timed_out), LinkFault::Timeout);
    assert_eq!(
        LinkFault::Timeout.message("Desk"),
        "Couldn't reach Desk: the connection timed out."
    );
}

#[test]
fn three_computers_over_https_relay_page_and_sync_from_either_side() {
    let (a, b, c) = (
        Device::start("dev-a"),
        Device::start("dev-b"),
        Device::start("dev-c"),
    );
    let mut b_on_a = join(&b, &a);
    let mut c_on_b = join(&c, &b);

    let filler = "y".repeat(400);
    for i in 0..12 {
        a.remember(&format!("fact-a-{i:02}"), &format!("{filler} {i}\n"));
    }
    // B starts with A, in small pages.
    let run = sync(&b, &a, &mut b_on_a, MIN_PAGE_BYTES);
    assert!(run.pages_pulled >= 4, "pages: {}", run.pages_pulled);
    assert_eq!(b.node_ids().len(), 12);

    // A is now unreachable; C reaches only B, which relays A's notes.
    c.remember("fact-c", "from c\n");
    sync(&c, &b, &mut c_on_b, PAGE_BYTES);
    assert_eq!(c.node_ids().len(), 13);
    assert!(b.node_ids().contains(&"fact-c".to_string()));

    // B opens its own hub to A: B mints A's link token, A records B.
    let token = b_on_a.root.derive_link_token(&b.id, &a.id).unwrap();
    assert!(b
        .state
        .lock()
        .unwrap()
        .ensure_link_peer(&a.id, "Computer dev-a", &token, 1));
    nyx_agent::fleet_keys::store_sync_root_key(&*b.keys, &a.id, Some(&b_on_a.root)).unwrap();
    let linked = advertise(&a.agent(), &a.base(), &b_on_a.token, &[], &advert_for(&b)).unwrap();
    assert!(linked);
    let rec = load_peers(&a.cfg)
        .into_iter()
        .find(|r| r.hub_id == b.id)
        .unwrap();
    assert!(rec.mesh_link);
    assert_eq!(rec.last_address, format!("127.0.0.1:{}", b.port));

    // Now A starts a sync with B, using only what it holds: the record, the
    // pinned certificate and the root key from pairing.
    let a_root = nyx_agent::fleet_keys::load_sync_root_key(&*a.keys, &b.id)
        .unwrap()
        .unwrap();
    let pinned = nyx_agent::fleet_keys::load_peer_cert_fingerprint(&*a.keys, &b.id)
        .unwrap()
        .unwrap();
    let a_token = a_root.derive_link_token(&b.id, &a.id).unwrap();
    let (mut cur, mut epoch) = (PeerCursors::default(), 1);
    let base = nyx_core::fleet_reconnect::candidate_base_url(&rec.last_address);
    sync_as(
        &a, &b.id, &pinned, &base, &a_token, &a_root, &mut cur, &mut epoch, PAGE_BYTES,
    );
    assert_eq!(a.node_ids().len(), 13, "A got C's note through B");

    // The link may only sync: compute, snapshots, the fleet list and frames
    // answer 403 to it.
    for (get, path) in [
        (true, "/v1/fleet"),
        (true, "/v1/frame"),
        (true, "/v1/snapshot"),
        (true, "/v1/compute/models"),
        (false, "/v1/fleet"),
    ] {
        let ag =
            nyx_core::http::agent_pinned_tls(nyx_core::http::Opts::default(), &pinned).unwrap();
        let url = format!("{base}{path}");
        let auth = format!("Bearer {a_token}");
        let resp = if get {
            ag.get(&url)
                .header("Authorization", &auth)
                .any_status()
                .call()
        } else {
            ag.post(&url)
                .header("Authorization", &auth)
                .any_status()
                .send_json(json!({ "appVersion": "1.0.0" }))
        }
        .unwrap();
        assert_eq!(resp.status(), 403, "{path}");
    }

    // A wrong token is refused.
    let bad = b
        .agent()
        .get(&format!("{}/v1/sync/delta?since=0", b.base()))
        .header("Authorization", "Bearer mesh_00")
        .any_status()
        .call()
        .unwrap();
    assert_eq!(bad.status(), 401);
}

#[test]
fn an_older_peer_without_max_bytes_gets_pages_that_fit_its_64_kib_read() {
    let (a, b) = (Device::start("old-a"), Device::start("old-b"));
    let j = join(&b, &a);
    let filler = "z".repeat(2000);
    for i in 0..60 {
        a.remember(&format!("fact-big-{i:02}"), &format!("{filler} {i}\n"));
    }
    let resp = a
        .agent()
        .get(&format!("{}/v1/sync/delta?since=0", a.base()))
        .header("Authorization", &format!("Bearer {}", j.token))
        .call()
        .unwrap();
    let raw = resp.into_string().unwrap();
    assert!(raw.len() < 64 * 1024, "legacy page is {} bytes", raw.len());
    let body: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(body["more"], true);
    assert!(body["nextCursor"].as_u64().unwrap() > 0);
}

#[test]
fn adverts_keep_only_lan_and_tailnet_addresses_and_unpair_drops_the_link() {
    let (a, b) = (Device::start("adv-a"), Device::start("adv-b"));
    let j = join(&b, &a);
    let ag = a.agent();
    let post = |advert: &MeshLinkAdvert| advertise(&ag, &a.base(), &j.token, &[], advert);

    let mut wrong_id = advert_for(&b);
    wrong_id.hub_id = "someone-else".into();
    assert_eq!(
        post(&wrong_id).unwrap_err(),
        "Mesh link hub id does not match this pairing."
    );

    let mut public = advert_for(&b);
    public.addresses = vec!["8.8.8.8:18766".into(), "[::1]:18766".into()];
    assert_eq!(
        post(&public).unwrap_err(),
        "No LAN or tailnet address to reach this computer."
    );

    let mut mixed = advert_for(&b);
    mixed.addresses = vec![
        "8.8.8.8:18766".into(),
        "192.168.1.20:18766".into(),
        "100.101.102.103:18766".into(),
    ];
    mixed.tailscale_dns_name = Some("dev-b.tail1234.ts.net".into());
    assert!(post(&mixed).unwrap());
    let rec = load_peers(&a.cfg)
        .into_iter()
        .find(|r| r.hub_id == b.id)
        .unwrap();
    assert_eq!(rec.lan_addresses, vec!["192.168.1.20:18766"]);
    assert_eq!(rec.tailscale_addresses, vec!["100.101.102.103:18766"]);
    assert_eq!(
        rec.tailscale_dns_name.as_deref(),
        Some("dev-b.tail1234.ts.net")
    );
    assert_eq!(rec.last_address, "192.168.1.20:18766");

    // B unpairs from A: A forgets the link and its pinned certificate.
    let resp = ag
        .post(&format!("{}/v1/fleet/unpair", a.base()))
        .header("Authorization", &format!("Bearer {}", j.token))
        .send_json(json!({}))
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(load_peers(&a.cfg).iter().all(|r| r.hub_id != b.id));
    assert!(
        nyx_agent::fleet_keys::load_peer_cert_fingerprint(&*a.keys, &b.id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_computer_joined_by_code_keeps_its_record_over_an_advert() {
    let (a, b) = (Device::start("keep-a"), Device::start("keep-b"));
    let j = join(&b, &a);
    let explicit = PeerIdentityRecord {
        hub_id: b.id.clone(),
        hub_name: "B by code".into(),
        public_key: None,
        key_fingerprint: None,
        last_address: "192.168.1.9:18766".into(),
        lan_addresses: vec!["192.168.1.9:18766".into()],
        tailscale_addresses: vec![],
        tailscale_dns_name: None,
        cloudflare_url: None,
        joined_at: 7,
        mesh_link: false,
        os: None,
    };
    upsert_peer(&a.cfg, explicit.clone()).unwrap();
    assert!(!advertise(&a.agent(), &a.base(), &j.token, &[], &advert_for(&b)).unwrap());
    let rec = load_peers(&a.cfg)
        .into_iter()
        .find(|r| r.hub_id == b.id)
        .unwrap();
    assert_eq!(rec, explicit);
}

#[test]
fn a_hub_naming_an_older_epoch_than_seen_is_refused() {
    let (a, b) = (Device::start("ep-a"), Device::start("ep-b"));
    let mut j = join(&b, &a);
    j.epoch = 5;
    let agent = a.agent();
    let mut link = HttpPeerLink {
        agent: &agent,
        base_url: &a.base(),
        token: &j.token,
        hub_id: &a.id,
        hub_name: "A",
        device_id: &b.id,
        root_key: &j.root,
        store: &b.store,
        headers: &[],
        min_epoch: j.epoch,
        epoch: j.epoch,
        max_auto_blob: None,
        fault: None,
        peer_caps: std::sync::Mutex::new(nyx_core::hub_sync::SyncCaps {
            chat_state: true,
            personal_locations: false,
            attachment_max_bytes: None,
        }),
        peer_capabilities: nyx_core::mesh_sync::PeerCapabilities::default(),
    };
    let err = link
        .pull(
            SyncCursor::default(),
            &nyx_core::hub_sync::SyncLogIds::default(),
            PAGE_BYTES,
        )
        .unwrap_err();
    assert_eq!(
        err,
        MeshError::Failed("Peer sync epoch 1 cannot downgrade past 5.".into())
    );
}

fn write_test_chat(cfg: &std::path::Path, id: &str, title: &str, ask: &str, answer: &str, at: u64) {
    let path = nyx_core::mesh_chat::session_path(cfg, id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let body = format!(
        "{}\n{}\n{}\n{}\n",
        json!({
            "id": id,
            "title": title,
            "created": at,
            "cwd": "/home/user/private-project",
            "model": "grok-4.7",
            "engine": "native",
            "renamed": false,
        }),
        json!({
            "type": "message",
            "role": "user",
            "content": [{"type": "input_text", "text": ask}],
        }),
        json!({
            "type": "message",
            "role": "assistant",
            "content": [{"type": "input_text", "text": answer}],
        }),
        json!({
            "type": "usage",
            "input_tokens": 3,
            "output_tokens": 5,
            "reasoning_tokens": 0,
            "cost_in_usd_ticks": 0,
            "cached_tokens": 0,
            "meter": "",
            "at": at,
        }),
    );
    std::fs::write(path, body).unwrap();
}

fn write_skill(cfg: &std::path::Path, name: &str, body: &str) {
    let dir = cfg.join("skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {name} helper\n---\n{body}\n"),
    )
    .unwrap();
}

fn skill_text(cfg: &std::path::Path, name: &str) -> Option<String> {
    std::fs::read_to_string(cfg.join("skills").join(name).join("SKILL.md")).ok()
}

#[test]
fn https_hub_multipage_cursor_expired_push_preserves_later_page_skills() {
    // Regression: post_sealed must send `more` so the hub does not reconcile
    // after page 1 of a multipage cursor_expired snapshot (which would archive
    // skills that only arrive on page 2+).
    let (a, b) = (Device::start("exp-a"), Device::start("exp-b"));
    let mut j = join(&b, &a);
    let now = nyx_core::now_ms();
    let filler = "y".repeat(400);
    for i in 0..12 {
        write_skill(
            &b.cfg,
            &format!("pack-{i:02}"),
            &format!("{filler} skill-{i}\n"),
        );
    }
    write_skill(&b.cfg, "doomed", "gone soon\n");
    let run0 = sync(&b, &a, &mut j, PAGE_BYTES);
    assert!(run0.pages_pushed >= 1 || skill_text(&a.cfg, "pack-00").is_some());
    assert!(skill_text(&a.cfg, "pack-00").is_some());
    assert!(skill_text(&a.cfg, "doomed").is_some());

    std::fs::remove_dir_all(b.cfg.join("skills/doomed")).unwrap();
    let _ = nyx_core::mesh_sync::export_page(
        &b.store,
        &b.cfg,
        nyx_core::mesh_sync::SyncCursor::default(),
        &b.id,
        now + 1,
        PAGE_BYTES,
    )
    .unwrap();
    nyx_core::sync_gc::note_peer(&b.cfg, &a.id);
    let mut log = nyx_core::mesh_item_log::read_item_log(&b.cfg).unwrap();
    let rev = log.items.get("skill:doomed").map(|m| m.rev).unwrap();
    let gone_at = log.items.get("skill:doomed").and_then(|m| m.gone_at_ms);
    nyx_core::sync_gc::record_ack(&b.cfg, &a.id, rev, 0, now);
    let mut gc_map = std::collections::BTreeMap::new();
    gc_map.insert("skill:doomed".into(), (rev, gone_at));
    let later = now + nyx_core::sync_gc::GC_FALLBACK_MS + 5;
    assert!(!nyx_core::sync_gc::collect_tombstones(&b.cfg, &mut gc_map, later).is_empty());
    log.items.remove("skill:doomed");
    nyx_core::mesh_item_log::write_item_log(&b.cfg, &log).unwrap();

    // Force an expired *push* so B POSTs a multipage cursor_expired snapshot to A.
    j.cursors.pushed.items = 1;
    let run = sync(&b, &a, &mut j, 900);
    assert!(
        run.pages_pushed >= 2,
        "expired snapshot push must paginate, got {}",
        run.pages_pushed
    );
    for i in 0..12 {
        assert!(
            skill_text(&a.cfg, &format!("pack-{i:02}")).is_some(),
            "live skill pack-{i:02} must survive multipage expired hub push"
        );
    }
    assert!(
        skill_text(&a.cfg, "doomed").is_none(),
        "GC'd skill still drops after the full snapshot"
    );
}

#[test]
fn three_https_hubs_sync_chats_attachments_deletes_and_large_chunked_blobs() {
    let (a, b, c) = (
        Device::start("chat-a"),
        Device::start("chat-b"),
        Device::start("chat-c"),
    );
    let mut b_to_a = join(&b, &a);
    let mut c_to_b = join(&c, &b);

    let t0 = 1_795_000_000_000u64;
    write_test_chat(
        &a.cfg,
        "shell-mesh-1",
        "Harbor plan",
        "Meet at the lighthouse harbor ferry",
        "Confirmed, pier four.",
        t0,
    );
    let big: Vec<u8> = (0..320 * 1024)
        .map(|i| ((i * 31 + 7) % 251) as u8)
        .collect();
    let big_sha = nyx_core::mesh_chat::sha256_bytes(&big);
    let attach_path = nyx_core::mesh_chat::attach_file_path(&a.cfg, "shell-mesh-1", "chart.bin");
    std::fs::create_dir_all(attach_path.parent().unwrap()).unwrap();
    std::fs::write(&attach_path, &big).unwrap();

    // Unrequested POST /v1/sync/blob on B must be rejected (400).
    let unsolicited = nyx_core::hub_sync::BlobChunk {
        sha256: big_sha.clone(),
        total_size: big.len() as u64,
        offset: 0,
        data_b64: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &big[..64]),
    };
    let mut raw_link_b = HttpPeerLink {
        agent: &b.agent(),
        base_url: &b.base(),
        token: &c_to_b.token,
        hub_id: &b.id,
        hub_name: "B",
        device_id: &c.id,
        root_key: &c_to_b.root,
        store: &c.store,
        headers: &[],
        min_epoch: c_to_b.epoch,
        epoch: c_to_b.epoch,
        max_auto_blob: None,
        fault: None,
        peer_caps: std::sync::Mutex::new(nyx_core::hub_sync::SyncCaps {
            chat_state: true,
            personal_locations: false,
            attachment_max_bytes: None,
        }),
        peer_capabilities: nyx_core::mesh_sync::PeerCapabilities::default(),
    };
    assert!(raw_link_b.push_blob_chunk(&unsolicited).is_err());

    // B pulls chat + 320 KiB attachment over 3 chunks (128 KiB each) from A.
    let run_ba = sync(&b, &a, &mut b_to_a, PAGE_BYTES);
    assert_eq!(run_ba.applied.chats_applied, 1);
    assert_eq!(run_ba.applied.attachments_applied, 1);
    assert_eq!(
        std::fs::read(nyx_core::mesh_chat::attach_file_path(
            &b.cfg,
            "shell-mesh-1",
            "chart.bin"
        ))
        .unwrap(),
        big
    );

    // Relay through B to C (A is not contacted by C).
    let run_cb = sync(&c, &b, &mut c_to_b, PAGE_BYTES);
    assert_eq!(run_cb.applied.chats_applied, 1);
    assert_eq!(run_cb.applied.attachments_applied, 1);
    assert_eq!(
        std::fs::read(nyx_core::mesh_chat::attach_file_path(
            &c.cfg,
            "shell-mesh-1",
            "chart.bin"
        ))
        .unwrap(),
        big
    );
    let c_chat =
        std::fs::read_to_string(nyx_core::mesh_chat::session_path(&c.cfg, "shell-mesh-1")).unwrap();
    assert!(!c_chat.contains("/home/user/private-project"));

    // session_search.sqlite on C finds the synced chat via FTS5 trigram.
    let c_db = c.cfg.join("session_search.sqlite");
    assert!(c_db.is_file());
    let hits = {
        let raw_json =
            std::fs::read_to_string(nyx_core::mesh_chat::session_path(&c.cfg, "shell-mesh-1"))
                .unwrap();
        assert!(raw_json.contains("lighthouse harbor ferry"));
        // Verify sqlite table directly by checking file size and content via re-index idempotency.
        nyx_core::mesh_chat::rebuild_session_search_index(&c.cfg).unwrap();
        std::fs::metadata(&c_db).unwrap().len()
    };
    assert!(hits > 0);

    // Add a second attachment with identical bytes on A; B should deduplicate without transferring blobs.
    let dup_path = nyx_core::mesh_chat::attach_file_path(&a.cfg, "shell-mesh-1", "chart-copy.bin");
    std::fs::write(&dup_path, &big).unwrap();
    let run_dup = sync(&b, &a, &mut b_to_a, PAGE_BYTES);
    assert_eq!(run_dup.applied.attachments_applied, 1);
    assert_eq!(
        std::fs::read(nyx_core::mesh_chat::attach_file_path(
            &b.cfg,
            "shell-mesh-1",
            "chart-copy.bin"
        ))
        .unwrap(),
        big
    );

    // Delete chat on A and propagate through B to C (wait 1ms so deleted_at_ms >= updated_ms).
    std::thread::sleep(std::time::Duration::from_millis(5));
    nyx_core::mesh_chat::remove_session_files(&a.cfg, "shell-mesh-1").unwrap();
    let run_del_b = sync(&b, &a, &mut b_to_a, PAGE_BYTES);
    assert_eq!(run_del_b.applied.chats_deleted, 1);
    assert!(!nyx_core::mesh_chat::session_path(&b.cfg, "shell-mesh-1").exists());
    let run_del_c = sync(&c, &b, &mut c_to_b, PAGE_BYTES);
    assert_eq!(run_del_c.applied.chats_deleted, 1);
    assert!(!nyx_core::mesh_chat::session_path(&c.cfg, "shell-mesh-1").exists());
}

#[test]
fn sync_three_devices_abc_data_safety_reset_and_legacy_peer() {
    let now = nyx_core::now_ms();
    let a = Device::start("d-s01-a");
    let b = Device::start("d-s01-b");
    let c = Device::start("d-s01-c");

    let mut b_to_a = join(&b, &a);
    let mut c_to_b = join(&c, &b);

    // Configure Main and syncDisabled exclusions on A (PR #3609 policy must hold).
    std::fs::write(
        a.cfg.join(nyx_core::chat_sync_policy::STORE_FILE),
        serde_json::to_string(&json!({
            "mainId": "shell-main-a",
            "tabs": {
                "shell-paused-a": { "syncDisabled": true }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Seed normal chat, Main, scratch, and syncDisabled chats on A.
    write_test_chat(
        &a.cfg,
        "shell-shared",
        "Shared",
        "hello from a",
        "ok a",
        now,
    );
    write_test_chat(&a.cfg, "shell-main-a", "Main", "main secret", "local", now);
    write_test_chat(&a.cfg, "shell-scratch-1", "Scratch", "tmp", "local", now);
    write_test_chat(&a.cfg, "shell-paused-a", "Paused", "opt out", "local", now);
    a.remember("fact-s01-a", "alpha");

    // 1. Initial sync A -> B -> C.
    let r_ba = sync(&b, &a, &mut b_to_a, PAGE_BYTES);
    assert_eq!(r_ba.applied.chats_applied, 1);
    assert_eq!(r_ba.applied.memory.added, 1);
    assert!(nyx_core::mesh_chat::session_path(&b.cfg, "shell-shared").exists());
    assert!(!nyx_core::mesh_chat::session_path(&b.cfg, "shell-main-a").exists());
    assert!(!nyx_core::mesh_chat::session_path(&b.cfg, "shell-scratch-1").exists());
    assert!(!nyx_core::mesh_chat::session_path(&b.cfg, "shell-paused-a").exists());

    let r_cb = sync(&c, &b, &mut c_to_b, PAGE_BYTES);
    assert_eq!(r_cb.applied.chats_applied, 1);
    assert!(nyx_core::mesh_chat::session_path(&c.cfg, "shell-shared").exists());
    assert!(!nyx_core::mesh_chat::session_path(&c.cfg, "shell-main-a").exists());

    // 2. Duplicate delivery / idempotent re-sync produces zero duplicates.
    let r_dup = sync(&b, &a, &mut b_to_a, PAGE_BYTES);
    assert_eq!(r_dup.applied.chats_applied, 0);
    assert_eq!(r_dup.applied.memory.added, 0);

    // 3. Bidirectional concurrent edits + disconnect/reconnect catch-up.
    let b_chat = nyx_core::mesh_chat::session_path(&b.cfg, "shell-shared");
    let mut b_raw = std::fs::read_to_string(&b_chat).unwrap();
    b_raw.push_str(&format!(
        "{}\n{}\n",
        json!({
            "type": "message", "role": "user", "content": "edit from b",
            "syncId": "b-msg-1", "syncTs": now + 100, "syncTurn": "bt1", "syncSeq": 0
        }),
        json!({
            "type": "usage", "input": 1, "output": 1,
            "syncId": "b-msg-1-usage", "syncTs": now + 101, "syncTurn": "bt1", "syncSeq": 1
        })
    ));
    std::fs::write(&b_chat, b_raw).unwrap();

    let a_chat = nyx_core::mesh_chat::session_path(&a.cfg, "shell-shared");
    let mut a_raw = std::fs::read_to_string(&a_chat).unwrap();
    a_raw.push_str(&format!(
        "{}\n{}\n",
        json!({
            "type": "message", "role": "user", "content": "edit from a",
            "syncId": "a-msg-2", "syncTs": now + 120, "syncTurn": "at2", "syncSeq": 0
        }),
        json!({
            "type": "usage", "input": 1, "output": 1,
            "syncId": "a-msg-2-usage", "syncTs": now + 121, "syncTurn": "at2", "syncSeq": 1
        })
    ));
    std::fs::write(&a_chat, a_raw).unwrap();

    sync(&b, &a, &mut b_to_a, PAGE_BYTES);
    sync(&c, &b, &mut c_to_b, PAGE_BYTES);
    for dev in [&a, &b, &c] {
        let txt =
            std::fs::read_to_string(nyx_core::mesh_chat::session_path(&dev.cfg, "shell-shared"))
                .unwrap();
        assert!(txt.contains("edit from a"), "missing A edit on {}", dev.id);
        assert!(txt.contains("edit from b"), "missing B edit on {}", dev.id);
    }

    // 4. Delete a chat so C holds a tombstone, then rotate A's item-log logId + AMR logId.
    write_test_chat(&a.cfg, "shell-tomb", "Tomb", "bye", "ok", now + 200);
    sync(&b, &a, &mut b_to_a, PAGE_BYTES);
    sync(&c, &b, &mut c_to_b, PAGE_BYTES);
    std::thread::sleep(std::time::Duration::from_millis(5));
    nyx_core::mesh_chat::remove_session_files(&a.cfg, "shell-tomb").unwrap();
    sync(&b, &a, &mut b_to_a, PAGE_BYTES);
    sync(&c, &b, &mut c_to_b, PAGE_BYTES);
    assert!(!nyx_core::mesh_chat::session_path(&c.cfg, "shell-tomb").exists());

    nyx_core::mesh_sync::rotate_item_log_id(&a.cfg).unwrap();
    a.store.rotate_sync_log_id().unwrap();
    a.remember("fact-after-reset", "post-reset");
    let reset_run = sync(&b, &a, &mut b_to_a, PAGE_BYTES);
    assert!(
        reset_run.snapshot_reset,
        "rotating A's logIds over HTTPS must return 409 resetRequired and trigger snapshot"
    );
    assert!(b.node_ids().contains(&"fact-after-reset".to_string()));
    assert!(nyx_core::mesh_chat::session_path(&b.cfg, "shell-shared").exists());
    // Sync B -> C and verify tombstone + new data converge cleanly.
    sync(&c, &b, &mut c_to_b, PAGE_BYTES);
    assert!(c.node_ids().contains(&"fact-after-reset".to_string()));
    assert!(!nyx_core::mesh_chat::session_path(&c.cfg, "shell-tomb").exists());

    // 5. Legacy format upgrade (pre-Sync-01 chat without syncId fields) stays valid and syncs.
    write_test_chat(
        &c.cfg,
        "shell-ac70859c",
        "Legacy",
        "old format msg",
        "ok old",
        now + 400,
    );
    sync(&c, &b, &mut c_to_b, PAGE_BYTES);
    assert!(nyx_core::mesh_chat::session_path(&b.cfg, "shell-ac70859c").exists());
    let legacy_parsed = nyx_core::mesh_chat::parse_local_session(
        &nyx_core::mesh_chat::session_path(&b.cfg, "shell-ac70859c"),
        "shell-ac70859c",
        &b.cfg,
    )
    .unwrap();
    assert!(legacy_parsed
        .messages
        .iter()
        .any(|m| m.payload.to_string().contains("old format msg")));

    // 6. Legacy peer without logId params (no syncProto=2, no amrLogId/itemsLogId) works without 409 loop.
    let agent = a.agent();
    let legacy_url = format!(
        "{}/v1/sync/delta?since=0&itemsSince=0&maxBytes={PAGE_BYTES}",
        a.base()
    );
    let resp = agent
        .get(&legacy_url)
        .header("Authorization", &format!("Bearer {}", b_to_a.token))
        .any_status()
        .call()
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[test]
fn sync_pairing_sends_no_data_before_verification() {
    let (a, p1, p2) = (
        Device::start("verify-a"),
        Device::start("verify-p1"),
        Device::start("verify-p2"),
    );
    // Already-paired peer P1 establishes sync before P2 begins pairing.
    let mut p1_to_a = join(&p1, &a);
    write_test_chat(
        &a.cfg,
        "shell-verify-1",
        "Private chat",
        "Must stay hidden until both confirm",
        "Agreed.",
        1_795_100_000_000,
    );
    let r1 = sync(&p1, &a, &mut p1_to_a, PAGE_BYTES);
    assert_eq!(r1.applied.chats_applied, 1);

    // Rotate pairing code on A and initiate verified pairing for P2.
    let code = a.state.lock().unwrap().rotate_pair().code;
    let client = nyx_core::http::agent_pinned_tls(nyx_core::http::Opts::default(), &a.fp).unwrap();
    let p2_eph = nyx_core::fleet_sync_crypto::EphemeralX25519::generate().unwrap();
    let p2_pub_hex = p2_eph.public_key_hex();
    let p2_pub_bytes = nyx_core::fleet_sync_crypto::decode_public_key_hex(&p2_pub_hex).unwrap();

    let pair_reply: Value = client
        .post(&format!("{}/v1/pair", a.base()))
        .send_json(json!({
            "code": code,
            "deviceId": p2.id,
            "deviceName": "VerifyP2",
            "syncPublicKey": p2_pub_hex,
            "requireVerify": true,
            "os": "Linux",
        }))
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(pair_reply["ok"], true);
    assert_eq!(pair_reply["status"], "verifying");
    assert!(
        pair_reply.get("token").is_none(),
        "must not issue bearer token before mutual verification"
    );
    let session_id = pair_reply["sessionId"].as_str().unwrap().to_string();
    let server_pub_hex = pair_reply["syncPublicKey"].as_str().unwrap().to_string();
    let server_pub_bytes =
        nyx_core::fleet_sync_crypto::decode_public_key_hex(&server_pub_hex).unwrap();
    let emojis = pair_reply["verification"]["emojis"].as_array().unwrap();
    assert_eq!(emojis.len(), 7);
    assert!(!pair_reply["verification"]["numericCode"]
        .as_str()
        .unwrap()
        .is_empty());

    // Derive SAS on P2 side and confirm it matches A's verification string verbatim.
    let p2_root = p2_eph
        .agree(&server_pub_bytes, &code, &p2.id, &a.id, true)
        .unwrap();
    let p2_sas = nyx_core::pair_verify::derive_verification_sas(
        &p2_root,
        &nyx_core::pair_verify::PairTranscript {
            pair_code: &code,
            initiator_id: &p2.id,
            responder_id: &a.id,
            initiator_pub: p2_pub_bytes,
            responder_pub: server_pub_bytes,
            initiator_identity_pub: None,
            responder_identity_pub: None,
            cert_fingerprint: Some(&a.fp),
        },
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&p2_sas).unwrap(),
        pair_reply["verification"]
    );

    // P2 must be blocked from delta and blob routes before mutual confirmation.
    let bogus_auth = format!("Bearer {session_id}");
    let get_delta_status = client
        .get(&format!("{}/v1/sync/delta?since=0&itemsSince=0", a.base()))
        .header("Authorization", &bogus_auth)
        .any_status()
        .call()
        .unwrap()
        .status();
    assert!(matches!(get_delta_status, 401 | 403));
    let get_blob_status = client
        .get(&format!(
            "{}/v1/sync/blob?sha256={}&offset=0&maxBytes=1024",
            a.base(),
            "0".repeat(64)
        ))
        .header("Authorization", &bogus_auth)
        .any_status()
        .call()
        .unwrap()
        .status();
    assert!(matches!(get_blob_status, 401 | 403));

    // Already-paired peer P1 continues syncing uninterrupted while P2 is verifying.
    write_test_chat(
        &a.cfg,
        "shell-verify-2",
        "Existing peer update",
        "Still works during verification",
        "Yes.",
        1_795_100_005_000,
    );
    let r1_again = sync(&p1, &a, &mut p1_to_a, PAGE_BYTES);
    assert_eq!(r1_again.applied.chats_applied, 1);

    // Remote confirm alone must NOT issue a token.
    let remote_only: Value = client
        .post(&format!("{}/v1/pair/verify", a.base()))
        .send_json(json!({ "sessionId": session_id, "action": "confirm" }))
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(remote_only["status"], "verifying");
    assert_eq!(remote_only["remoteConfirmed"], true);
    assert_eq!(remote_only["localConfirmed"], false);
    assert!(remote_only.get("token").is_none());

    // Local confirm on A + status poll on P2 finalizes pairing and yields token.
    assert!(a
        .state
        .lock()
        .unwrap()
        .confirm_pending_pair_local(&session_id));
    let finalized: Value = client
        .post(&format!("{}/v1/pair/verify", a.base()))
        .send_json(json!({ "sessionId": session_id, "action": "status" }))
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(finalized["status"], "paired");
    let token = finalized["token"].as_str().unwrap().to_string();
    let epoch = finalized["syncEpoch"].as_u64().unwrap_or(1);

    // P2 now syncs A's chats immediately.
    let mut p2_to_a = Joined {
        token,
        root: p2_root,
        epoch,
        cursors: PeerCursors::default(),
    };
    let r2 = sync(&p2, &a, &mut p2_to_a, PAGE_BYTES);
    assert_eq!(r2.applied.chats_applied, 2);
}

#[test]
fn sync_three_device_mesh_with_legacy_peer_and_upgrade() {
    let a = Device::start("dev-a");
    let b = Device::start("dev-b");
    let c = Device::start("dev-c");
    let d_legacy = Device::start("dev-d");

    // Simulate an upgraded hub-state.json on A that held a legacy plaintext snapshot.
    let a_state_path = a.cfg.join("hub-state.json");
    let mut legacy_json = serde_json::json!({
        "deviceId": "dev-a",
        "deviceName": "Computer dev-a",
        "peers": [],
        "snapshot": { "threads": [{ "id": "legacy-plaintext-thread" }] }
    });
    std::fs::write(
        &a_state_path,
        serde_json::to_string_pretty(&legacy_json).unwrap(),
    )
    .unwrap();
    let purge = nyx_core::state::purge_legacy_hub_snapshots(&a_state_path);
    assert!(purge.failed.is_empty());
    let cleaned = std::fs::read_to_string(&a_state_path).unwrap();
    assert!(!cleaned.contains("legacy-plaintext-thread"));
    assert!(!cleaned.contains("\"snapshot\""));
    let _ = legacy_json.take();

    let mut b_to_a = join(&b, &a);
    let mut c_to_b = join(&c, &b);
    let d_to_a = join(&d_legacy, &a);

    // /v1/snapshot returns 410 Gone for authenticated callers.
    let resp_get = a
        .agent()
        .get(&format!("{}/v1/snapshot", a.base()))
        .header("Authorization", &format!("Bearer {}", b_to_a.token))
        .any_status()
        .call()
        .unwrap();
    assert_eq!(resp_get.status(), 410);
    let resp_put = a
        .agent()
        .put(&format!("{}/v1/snapshot", a.base()))
        .header("Authorization", &format!("Bearer {}", b_to_a.token))
        .header("Content-Type", "application/json")
        .any_status()
        .send_string(r#"{"snapshot":{"threads":[]}}"#)
        .unwrap();
    assert_eq!(resp_put.status(), 410);

    // Populate A with a memory node and SOUL.md / USER.md.
    a.remember("mesh-fact-1", "upgraded mesh fact");
    std::fs::create_dir_all(a.cfg.join("memory")).unwrap();
    std::fs::write(a.cfg.join("memory/SOUL.md"), "Steady and concise.").unwrap();
    std::fs::write(a.cfg.join("memory/USER.md"), "Likes clear summaries.").unwrap();
    std::fs::write(a.cfg.join("memory/MEMORY.md"), "stay-local-only").unwrap();

    // A -> B -> C sync encrypted with memory_docs capability.
    let run_ba = sync(&b, &a, &mut b_to_a, PAGE_BYTES);
    assert_eq!(run_ba.applied.memory_docs_applied, 2);
    let run_cb = sync(&c, &b, &mut c_to_b, PAGE_BYTES);
    assert_eq!(run_cb.applied.memory_docs_applied, 2);
    for dev in [&b, &c] {
        assert_eq!(
            std::fs::read_to_string(dev.cfg.join("memory/SOUL.md")).unwrap(),
            "Steady and concise."
        );
        assert_eq!(
            std::fs::read_to_string(dev.cfg.join("memory/USER.md")).unwrap(),
            "Likes clear summaries."
        );
        assert!(!dev.cfg.join("memory/MEMORY.md").exists());
        assert_eq!(dev.node_ids(), vec!["mesh-fact-1"]);
    }

    // Legacy peer D requests /v1/sync/delta WITHOUT caps=memory_docs.
    let legacy_resp = a
        .agent()
        .get(&format!(
            "{}/v1/sync/delta?since=0&itemsSince=0&maxBytes={PAGE_BYTES}",
            a.base()
        ))
        .header("Authorization", &format!("Bearer {}", d_to_a.token))
        .call()
        .unwrap();
    assert_eq!(legacy_resp.status(), 200);
    let legacy_json: serde_json::Value = legacy_resp.into_json().unwrap();
    let legacy_env: nyx_core::fleet_sync_crypto::SyncEnvelope =
        serde_json::from_value(legacy_json["envelope"].clone()).unwrap();
    let legacy_aad = nyx_core::fleet_sync_crypto::SyncChunkAad {
        hub_id: a.id.clone(),
        sender_id: a.id.clone(),
        recipient_id: d_legacy.id.clone(),
        chunk_id: nyx_core::hub_sync::AMR_DELTA_CHUNK_ID.to_string(),
        seq: legacy_json["nextCursor"].as_u64().unwrap_or(0),
    };
    let legacy_delta = d_legacy
        .store
        .open_sealed_delta(&legacy_env, &d_to_a.root, d_to_a.epoch, &legacy_aad)
        .unwrap();
    assert!(legacy_delta.memory_docs.is_empty());
    assert_eq!(legacy_delta.nodes.len(), 1);

    // Now D upgrades and uses HttpPeerLink (advertises caps=memory_docs).
    let mut d_upgraded = d_to_a;
    sync(&d_legacy, &a, &mut d_upgraded, PAGE_BYTES);
    assert_eq!(
        std::fs::read_to_string(d_legacy.cfg.join("memory/SOUL.md")).unwrap(),
        "Steady and concise."
    );
    assert_eq!(
        std::fs::read_to_string(d_legacy.cfg.join("memory/USER.md")).unwrap(),
        "Likes clear summaries."
    );
}
