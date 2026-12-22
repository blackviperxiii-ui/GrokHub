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
    }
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
    };
    let err = link.pull(SyncCursor::default(), PAGE_BYTES).unwrap_err();
    assert_eq!(
        err,
        MeshError::Failed("Peer sync epoch 1 cannot downgrade past 5.".into())
    );
}
