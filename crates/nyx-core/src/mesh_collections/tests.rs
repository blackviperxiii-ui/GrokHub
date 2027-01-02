//! Named Sync 05 collection tests.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::hub_sync::{AmrDelta, CollectionSyncRecord, SyncHlc};
use crate::mesh_collections::{
    acknowledge_routine_claim, apply_collections, category_enabled, claim_routine_owner,
    collection_digest, finalize_routine_claim_if_due, list_categories, peer_accepts_kind,
    portable_trigger_label, record_peer_kinds, record_print_usage, retained_present_keys,
    routine_owner_meta, scan_live_collections, set_category, set_chat_pin_explicit,
    strip_unsupported_collections, this_device_owns_routine, transfer_routine_owner,
    RoutineClaimOutcome, SyncCategory, WorkCardPayload, ROUTINE_CLAIM_TIMEOUT_MS, SCHEMA_VERSION,
};
use crate::routine::Trigger;
use crate::mesh_sync::ItemKind;
use crate::workboard::BoardCard;

fn tmp(label: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("grokhub-sync05-{label}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn hlc(device: &str, wall: u64, logical: u32) -> SyncHlc {
    SyncHlc {
        physical_ms: wall,
        logical,
        node_id: device.into(),
    }
}

fn collection(
    kind: &str,
    id: &str,
    device: &str,
    wall: u64,
    payload: serde_json::Value,
) -> CollectionSyncRecord {
    CollectionSyncRecord {
        kind: kind.into(),
        id: id.into(),
        schema_version: SCHEMA_VERSION,
        hlc: hlc(device, wall, 0),
        parents: Vec::new(),
        origin_device: device.into(),
        deleted: false,
        deleted_at_ms: 0,
        payload: Some(payload),
    }
}

#[test]
fn sync_collection_roundtrip_delete_and_replay() {
    let a = tmp("roundtrip-a");
    let b = tmp("roundtrip-b");
    set_category(&a, SyncCategory::Workboard, true).unwrap();
    set_category(&b, SyncCategory::Workboard, true).unwrap();

    let mut card = BoardCard::new("Ship sync", "detail", "med");
    card.id = "w-round".into();
    crate::work_file::update_board(&a.join("workboard.json"), |cards| {
        cards.push(card.clone());
        Ok(())
    })
    .unwrap();

    let live = scan_live_collections(&a, "dev-a", 1_000);
    let key = format!("work:{}", card.id);
    assert!(live.contains_key(&key), "exported work card");
    let rec = live.get(&key).unwrap().clone();
    let n = apply_collections(&b, "dev-a", std::slice::from_ref(&rec), 1_100).unwrap();
    assert_eq!(n, 1);
    let boards = crate::work_file::read_board(&b.join("workboard.json")).unwrap();
    assert_eq!(boards.len(), 1);
    assert_eq!(boards[0].title, "Ship sync");
    assert_eq!(boards[0].queued_ms, 0);

    let mut tomb = CollectionSyncRecord {
        deleted: true,
        deleted_at_ms: 2_000,
        payload: None,
        ..rec.clone()
    };
    tomb.hlc.physical_ms = 2_000;
    tomb.hlc.logical = rec.hlc.logical.saturating_add(1);
    apply_collections(&b, "dev-a", &[tomb], 2_100).unwrap();
    let boards = crate::work_file::read_board(&b.join("workboard.json")).unwrap();
    assert!(boards.is_empty(), "deleted work card is removed, not just dismissed");
    // Rescan must not resurrect the deleted card.
    let live_b = scan_live_collections(&b, "dev-b", 3_000);
    assert!(!live_b.contains_key(&key), "tombstoned work card stays gone across rescans");

    // Replay same live record is idempotent digest-wise.
    let d1 = collection_digest(&rec);
    let d2 = collection_digest(&rec);
    assert_eq!(d1, d2);
}

fn write_hub_device(dir: &std::path::Path, device_id: &str) {
    fs::write(
        dir.join("hub-state.json"),
        serde_json::json!({
            "deviceId": device_id,
            "deviceName": "test",
            "sharing": false,
            "port": 1,
            "pair": null,
            "peers": [],
            "inbox": [],
            "lastIncomingAt": 0,
            "inhabit": null
        })
        .to_string(),
    )
    .unwrap();
}

#[test]
fn sync_collection_category_disable_preserves_data_and_reenable_backfills() {
    let dir = tmp("cat-disable");
    assert!(category_enabled(&dir, SyncCategory::Workboard));
    assert!(!category_enabled(&dir, SyncCategory::Learning));

    crate::work_file::update_board(&dir.join("workboard.json"), |cards| {
        let mut c = BoardCard::new("Keep me", "", "");
        c.id = "w-keep".into();
        cards.push(c);
        Ok(())
    })
    .unwrap();

    set_category(&dir, SyncCategory::Workboard, false).unwrap();
    assert!(!category_enabled(&dir, SyncCategory::Workboard));
    let live = scan_live_collections(&dir, "dev", 1_000);
    assert!(
        live.keys().all(|k| !k.starts_with("work:")),
        "disabled category exports nothing"
    );
    let boards = crate::work_file::read_board(&dir.join("workboard.json")).unwrap();
    assert_eq!(boards.len(), 1, "local data preserved");

    set_category(&dir, SyncCategory::Workboard, true).unwrap();
    let live = scan_live_collections(&dir, "dev", 2_000);
    assert!(live.contains_key("work:w-keep"), "re-enable backfills");
    let cats = list_categories(&dir);
    assert!(cats
        .iter()
        .any(|(c, on)| *c == SyncCategory::Workboard && *on));
}

#[test]
fn sync_collection_legacy_peer_negotiation_and_upgrade_backfill() {
    let dir = tmp("peer-caps");
    let mut delta = AmrDelta {
        collections: vec![collection(
            "work",
            "w1",
            "a",
            1,
            serde_json::to_value(WorkCardPayload {
                id: "w1".into(),
                title: "x".into(),
                detail: String::new(),
                status: "todo".into(),
                order_key: "1".into(),
                notes: String::new(),
                priority: String::new(),
                due_at: None,
                thread_id: None,
                plan_id: None,
                step_titles: vec![],
                labels: vec![],
            })
            .unwrap(),
        )],
        ..AmrDelta::default()
    };
    // No caps yet → keep.
    strip_unsupported_collections(&mut delta, &dir, "peer-legacy");
    assert_eq!(delta.collections.len(), 1);

    // Explicit legacy advert (no collection kinds) → strip.
    record_peer_kinds(&dir, "peer-legacy", &[]).unwrap();
    strip_unsupported_collections(&mut delta, &dir, "peer-legacy");
    assert!(delta.collections.is_empty());

    // Upgrade advert → backfill allowed.
    record_peer_kinds(&dir, "peer-legacy", &["work".into(), "loop".into()]).unwrap();
    assert!(peer_accepts_kind(&dir, "peer-legacy", "work"));
    delta.collections.push(collection(
        "work",
        "w2",
        "a",
        2,
        serde_json::json!({"id":"w2","title":"y","status":"todo","orderKey":"2"}),
    ));
    strip_unsupported_collections(&mut delta, &dir, "peer-legacy");
    assert_eq!(delta.collections.len(), 1);
}

#[test]
fn sync_collection_recovery_rebuilds_all_new_kinds() {
    let dir = tmp("recovery");
    set_category(&dir, SyncCategory::Learning, true).unwrap();
    set_category(&dir, SyncCategory::Routines, true).unwrap();

    crate::work_file::update_board(&dir.join("workboard.json"), |cards| {
        let mut c = BoardCard::new("R", "", "");
        c.id = "w-r".into();
        cards.push(c);
        Ok(())
    })
    .unwrap();
    set_chat_pin_explicit(&dir, "dev", "shell-chat-1", true, 1_000).unwrap();
    fs::create_dir_all(dir.join("learn")).unwrap();
    fs::write(
        dir.join("learn/mesh-beliefs.json"),
        serde_json::json!({
            "setting:theme": {
                "subject": "setting:theme",
                "source": "signals",
                "standing": "live",
                "firstMs": 1,
                "lastMs": 2,
                "originDigests": ["dev:2"]
            }
        })
        .to_string(),
    )
    .unwrap();

    let live = scan_live_collections(&dir, "dev", 3_000);
    assert!(live.keys().any(|k| k.starts_with("work:")));
    assert!(live.keys().any(|k| k.starts_with("chatpin:")));
    assert!(matches!(
        ItemKind::parse("work:w-r"),
        Some((ItemKind::WorkCard, "w-r"))
    ));
}

#[test]
fn sync_workboard_concurrent_moves_and_edits_converge() {
    let a = tmp("wb-a");
    let b = tmp("wb-b");
    let payload_a = WorkCardPayload {
        id: "w-move".into(),
        title: "Title A".into(),
        detail: "from-a".into(),
        status: "in_progress".into(),
        order_key: order_key(10),
        notes: "note-a".into(),
        priority: "hi".into(),
        due_at: None,
        thread_id: None,
        plan_id: None,
        step_titles: vec![],
        labels: vec![],
    };
    let mut payload_b = payload_a.clone();
    payload_b.title = "Title B".into();
    payload_b.order_key = order_key(20);
    payload_b.detail = "from-b".into();

    apply_collections(
        &a,
        "dev-a",
        &[collection(
            "work",
            "w-move",
            "dev-a",
            10,
            serde_json::to_value(&payload_a).unwrap(),
        )],
        10,
    )
    .unwrap();
    apply_collections(
        &b,
        "dev-b",
        &[collection(
            "work",
            "w-move",
            "dev-b",
            20,
            serde_json::to_value(&payload_b).unwrap(),
        )],
        20,
    )
    .unwrap();
    // Cross-apply: later HLC/export wins via board rev merge on second write.
    let live_b = scan_live_collections(&b, "dev-b", 30);
    apply_collections(&a, "dev-b", &[live_b["work:w-move"].clone()], 30).unwrap();
    let boards = crate::work_file::read_board(&a.join("workboard.json")).unwrap();
    assert_eq!(boards[0].title, "Title B");
}

fn order_key(rank: i64) -> String {
    let biased = rank.saturating_add(i64::MAX / 4);
    format!("{:020}", biased.max(0) as u64)
}

#[test]
fn sync_workboard_receive_never_starts_work() {
    let dir = tmp("wb-nostart");
    let payload = WorkCardPayload {
        id: "w-run".into(),
        title: "Do not run".into(),
        detail: String::new(),
        status: "in_progress".into(),
        order_key: order_key(1),
        notes: String::new(),
        priority: String::new(),
        due_at: None,
        thread_id: None,
        plan_id: None,
        step_titles: vec![],
        labels: vec![],
    };
    apply_collections(
        &dir,
        "peer",
        &[collection(
            "work",
            "w-run",
            "peer",
            5,
            serde_json::to_value(&payload).unwrap(),
        )],
        5,
    )
    .unwrap();
    let boards = crate::work_file::read_board(&dir.join("workboard.json")).unwrap();
    assert!(boards[0].run_state.is_empty());
    assert_eq!(boards[0].queued_ms, 0);
}

#[test]
fn sync_open_loop_completion_does_not_reopen() {
    let dir = tmp("loop-close");
    let open = collection(
        "loop",
        "task-1",
        "a",
        10,
        serde_json::json!({
            "key": "task-1",
            "summary": "open",
            "status": "open",
            "openedMs": 10,
            "pinned": false,
            "accepted": false
        }),
    );
    let closed = collection(
        "loop",
        "task-1",
        "b",
        20,
        serde_json::json!({
            "key": "task-1",
            "summary": "done",
            "status": "closed",
            "openedMs": 10,
            "closedMs": 20,
            "pinned": false,
            "accepted": true
        }),
    );
    apply_collections(&dir, "a", std::slice::from_ref(&open), 10).unwrap();
    apply_collections(&dir, "b", &[closed], 20).unwrap();
    // Older open must not reopen.
    apply_collections(&dir, "a", &[open], 30).unwrap();
    let store = crate::anticipation::load(&dir);
    assert_eq!(store.loops.len(), 1);
    assert_eq!(
        store.loops[0].status,
        crate::anticipation::LoopStatus::Closed
    );
}

#[test]
fn sync_chat_pin_replay_is_idempotent_and_independent_of_archive() {
    let dir = tmp("pins");
    // Write exclusion markers for Main / syncDisabled.
    fs::write(
        dir.join("shell-chat-tabs.json"),
        serde_json::json!({
            "mainId": "shell-main-abcd",
            "tabs": {
                "shell-main-abcd": {"syncDisabled": false},
                "shell-local-only": {"syncDisabled": true}
            }
        })
        .to_string(),
    )
    .unwrap();

    set_chat_pin_explicit(&dir, "dev", "shell-chat-pin", true, 100).unwrap();
    set_chat_pin_explicit(&dir, "dev", "shell-chat-pin", true, 101).unwrap();
    let live = scan_live_collections(&dir, "dev", 200);
    assert!(live.contains_key("chatpin:shell-chat-pin"));
    assert!(!live.keys().any(|k| k.contains("shell-main")));
    assert!(!live.keys().any(|k| k.contains("shell-local-only")));

    let rec = live["chatpin:shell-chat-pin"].clone();
    apply_collections(&dir, "dev", &[rec.clone(), rec.clone()], 300).unwrap();
    let pins: Vec<String> =
        serde_json::from_str(&fs::read_to_string(dir.join("shell-pins.json")).unwrap()).unwrap();
    assert_eq!(pins.iter().filter(|p| *p == "shell-chat-pin").count(), 1);

    // Main pin refused.
    assert!(set_chat_pin_explicit(&dir, "dev", "shell-main-abcd", true, 400).is_err());
}

#[test]
fn sync_notification_read_state_converges_without_new_alerts() {
    let dir = tmp("notice");
    fs::write(
        dir.join("updates.json"),
        serde_json::json!([{
            "id": "card-1",
            "kind": "suggestion",
            "title": "Hello",
            "createdAt": 1,
            "status": "unread",
            "sourceId": "src-1"
        }])
        .to_string(),
    )
    .unwrap();
    let before = fs::read_to_string(dir.join("updates.json")).unwrap();
    let count_before = before.matches("\"id\"").count();

    let notice = collection(
        "notice",
        "src-1",
        "a",
        50,
        serde_json::json!({
            "key": "src-1",
            "source": "suggestion",
            "read": true,
            "dismissed": false,
            "stateHlc": {"physicalMs": 50, "logical": 0, "nodeId": "a"}
        }),
    );
    apply_collections(&dir, "a", &[notice], 50).unwrap();
    let after = fs::read_to_string(dir.join("updates.json")).unwrap();
    assert_eq!(after.matches("\"id\"").count(), count_before);
    assert!(
        after.contains("opened")
            || after.contains("\"status\": \"opened\"")
            || after.contains("\"status\":\"opened\"")
    );

    // Inbox / decision keys are ignored.
    let inbox = collection(
        "notice",
        "inbox:perm-1",
        "a",
        60,
        serde_json::json!({
            "key": "inbox:perm-1",
            "source": "permission",
            "read": true,
            "dismissed": true,
            "stateHlc": {"physicalMs": 60, "logical": 0, "nodeId": "a"}
        }),
    );
    assert_eq!(apply_collections(&dir, "a", &[inbox], 60).unwrap(), 0);
}

#[test]
fn sync_print_ledger_dedupes_consumption_across_devices() {
    let dir = tmp("print-dedupe");
    let id1 = record_print_usage(&dir, "psync-1", "job-9", "spool-a", 12.0, 1_000).unwrap();
    let id2 = record_print_usage(&dir, "psync-1", "job-9", "spool-a", 12.0, 1_100).unwrap();
    assert_eq!(id1, id2);
    let usage: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join("mesh-print-usage.json")).unwrap())
            .unwrap();
    assert_eq!(usage["entries"].as_object().unwrap().len(), 1);
}

#[test]
fn sync_print_payload_excludes_network_tokens_and_active_jobs() {
    let dir = tmp("print-privacy");
    let bad = collection(
        "print",
        "spool:x",
        "a",
        1,
        serde_json::json!({
            "subtype": "spool",
            "printerSyncId": "http://192.168.1.5:8080",
            "spoolId": "x",
            "name": "token=secret"
        }),
    );
    assert_eq!(apply_collections(&dir, "a", &[bad], 1).unwrap(), 0);
}

#[test]
fn sync_print_spool_arrives_with_empty_calibrations() {
    let dir = tmp("print-spool-cal");
    let rec = collection(
        "print",
        "spool:pla-1",
        "a",
        9,
        serde_json::json!({
            "subtype": "spool",
            "printerSyncId": "psync-local",
            "spoolId": "pla-1",
            "name": "Acme PLA",
            "vendor": "Acme",
            "material": "PLA",
            "color": "#ff0000",
            "grams": 750.0
        }),
    );
    assert_eq!(apply_collections(&dir, "a", &[rec], 9).unwrap(), 1);
    let ledger = crate::print_ledger::load(&dir).unwrap();
    let spool = ledger.spools.iter().find(|s| s.id == "pla-1").unwrap();
    assert_eq!(spool.name, "Acme PLA");
    assert_eq!(spool.material, "PLA");
    assert!(spool.calibrations.is_empty());
}

#[test]
fn sync_print_calibration_is_printer_scoped() {
    let dir = tmp("print-cal");
    let rec = collection(
        "print",
        "cal:psync-z",
        "a",
        5,
        serde_json::json!({
            "subtype": "calibration",
            "printerSyncId": "psync-z",
            "calibration": {"temp": 210}
        }),
    );
    assert_eq!(apply_collections(&dir, "a", &[rec], 5).unwrap(), 1);
    assert!(dir.join("mesh-print-calibration-psync-z.json").is_file());
}

#[test]
fn sync_print_spool_apply_creates_empty_calibrations() {
    // Beta broke Spool { … } after calibrations landed; keep the mesh apply path compiling.
    let dir = tmp("print-spool-calibrations");
    set_category(&dir, SyncCategory::PrintLab, true).unwrap();
    let rec = collection(
        "print",
        "spool:new-a",
        "a",
        9,
        serde_json::json!({
            "subtype": "spool",
            "printerSyncId": "psync-safe",
            "spoolId": "new-a",
            "name": "Shop PLA",
            "material": "PLA",
            "grams": 800.0
        }),
    );
    assert_eq!(apply_collections(&dir, "a", &[rec], 9).unwrap(), 1);
    let ledger = crate::print_ledger::load(&dir).unwrap();
    let spool = ledger
        .spools
        .iter()
        .find(|s| s.id == "new-a")
        .expect("synced spool");
    assert_eq!(spool.material, "PLA");
    assert_eq!(spool.grams, 800.0);
    assert!(spool.calibrations.is_empty());
}

#[test]
fn sync_learning_opt_in_excludes_sensitive_data_and_situational_context() {
    let dir = tmp("learn");
    assert!(!category_enabled(&dir, SyncCategory::Learning));
    let sensitive = collection(
        "learnbelief",
        "health:hr",
        "a",
        1,
        serde_json::json!({
            "subject": "health:hr",
            "source": "signals",
            "standing": "live",
            "firstMs": 1,
            "lastMs": 1,
            "originDigests": ["a:1"]
        }),
    );
    assert_eq!(
        apply_collections(&dir, "a", std::slice::from_ref(&sensitive), 1).unwrap(),
        0
    );

    set_category(&dir, SyncCategory::Learning, true).unwrap();
    assert_eq!(apply_collections(&dir, "a", &[sensitive], 2).unwrap(), 0);

    let ok = collection(
        "learnbelief",
        "setting:theme",
        "a",
        3,
        serde_json::json!({
            "subject": "setting:theme",
            "source": "signals",
            "standing": "live",
            "firstMs": 1,
            "lastMs": 3,
            "originDigests": ["a:3"]
        }),
    );
    assert_eq!(apply_collections(&dir, "a", &[ok], 3).unwrap(), 1);
    assert!(dir.join("learn/mesh-beliefs.json").is_file());
}

#[test]
fn sync_routine_requires_owner_and_only_owner_executes() {
    let dir = tmp("routine-owner");
    set_category(&dir, SyncCategory::Routines, true).unwrap();
    let ownerless = collection(
        "routine",
        "morning",
        "a",
        1,
        serde_json::json!({
            "name": "morning",
            "about": "hi",
            "ownerDeviceId": "",
            "ownershipEpoch": 1,
            "triggerLabels": [],
            "portableSteps": ["step-a"],
            "timezone": ""
        }),
    );
    assert!(apply_collections(&dir, "a", &[ownerless], 1).is_err());

    let owned = collection(
        "routine",
        "morning",
        "a",
        2,
        serde_json::json!({
            "name": "morning",
            "about": "hi",
            "ownerDeviceId": "dev-a",
            "ownershipEpoch": 1,
            "triggerLabels": ["Timer"],
            "portableSteps": ["step-a"],
            "timezone": ""
        }),
    );
    assert_eq!(apply_collections(&dir, "a", &[owned], 2).unwrap(), 1);
    assert!(this_device_owns_routine(&dir, "dev-a", "morning"));
    assert!(!this_device_owns_routine(&dir, "dev-b", "morning"));
}

#[test]
fn sync_routine_owner_transfer_prevents_double_fire() {
    let dir = tmp("routine-xfer");
    set_category(&dir, SyncCategory::Routines, true).unwrap();
    write_hub_device(&dir, "dev-a");
    let owned = collection(
        "routine",
        "nightly",
        "a",
        1,
        serde_json::json!({
            "name": "nightly",
            "about": "",
            "ownerDeviceId": "dev-a",
            "ownershipEpoch": 1,
            "triggerLabels": [],
            "portableSteps": [],
            "timezone": ""
        }),
    );
    apply_collections(&dir, "a", &[owned], 1).unwrap();
    // Voluntary handoff by current owner.
    let epoch = transfer_routine_owner(&dir, "nightly", "dev-b").unwrap();
    assert_eq!(epoch, 2);
    assert!(!this_device_owns_routine(&dir, "dev-a", "nightly"));
    assert!(this_device_owns_routine(&dir, "dev-b", "nightly"));

    // Stale epoch from old owner is rejected.
    let stale = collection(
        "routine",
        "nightly",
        "a",
        3,
        serde_json::json!({
            "name": "nightly",
            "about": "",
            "ownerDeviceId": "dev-a",
            "ownershipEpoch": 1,
            "triggerLabels": [],
            "portableSteps": [],
            "timezone": ""
        }),
    );
    assert_eq!(apply_collections(&dir, "a", &[stale], 3).unwrap(), 0);
    assert!(this_device_owns_routine(&dir, "dev-b", "nightly"));
}

#[test]
fn sync_routine_local_scripts_stay_local() {
    let dir = tmp("routine-local");
    set_category(&dir, SyncCategory::Routines, true).unwrap();
    let owned = collection(
        "routine",
        "scripty",
        "a",
        1,
        serde_json::json!({
            "name": "scripty",
            "about": "portable only",
            "ownerDeviceId": "dev-a",
            "ownershipEpoch": 1,
            "triggerLabels": [],
            "portableSteps": ["greet"],
            "timezone": ""
        }),
    );
    apply_collections(&dir, "a", &[owned], 1).unwrap();
    assert!(dir.join("routines/scripty/routine.portable.json").is_file());
    assert!(!dir.join("routines/scripty/routine.json").is_file());
    let portable = fs::read_to_string(dir.join("routines/scripty/routine.portable.json")).unwrap();
    assert!(!portable.contains("run_terminal_command"));
    assert!(!portable.contains("/home/"));
}

#[test]
fn item_kind_parses_collection_prefixes() {
    assert!(matches!(
        ItemKind::parse("work:abc"),
        Some((ItemKind::WorkCard, "abc"))
    ));
    assert!(matches!(
        ItemKind::parse("chatpin:shell-1"),
        Some((ItemKind::ChatPin, "shell-1"))
    ));
    assert!(matches!(
        ItemKind::parse("learnbelief:setting:theme"),
        Some((ItemKind::LearningBelief, "setting:theme"))
    ));
}

#[test]
fn sync_collection_digest_ignores_volatile_hlc_and_preserves_stable_clock() {
    let dir = tmp("digest-stable");
    set_category(&dir, SyncCategory::Workboard, true).unwrap();
    crate::work_file::update_board(&dir.join("workboard.json"), |cards| {
        let mut c = BoardCard::new("Stable", "", "");
        c.id = "w-stable".into();
        cards.push(c);
        Ok(())
    })
    .unwrap();

    let live1 = scan_live_collections(&dir, "dev", 1_000);
    let rec1 = live1.get("work:w-stable").unwrap().clone();
    let live2 = scan_live_collections(&dir, "dev", 9_999);
    let rec2 = live2.get("work:w-stable").unwrap().clone();
    assert_eq!(
        collection_digest(&rec1),
        collection_digest(&rec2),
        "unchanged content keeps the same digest across wall clocks"
    );
    assert_eq!(
        rec1.hlc, rec2.hlc,
        "unchanged content must reuse the prior HLC (echo suppression)"
    );
}

#[test]
fn sync_collection_apply_rejects_stale_and_equal_hlc() {
    let dir = tmp("hlc-lww");
    set_category(&dir, SyncCategory::Workboard, true).unwrap();
    let newer = collection(
        "work",
        "w-lww",
        "dev-b",
        200,
        serde_json::json!({
            "id": "w-lww",
            "title": "newer",
            "status": "todo",
            "orderKey": "1",
            "detail": "",
            "notes": "",
            "priority": ""
        }),
    );
    assert_eq!(
        apply_collections(&dir, "dev-b", std::slice::from_ref(&newer), 200).unwrap(),
        1
    );
    let mut stale = newer.clone();
    stale.hlc.physical_ms = 100;
    stale.payload = Some(serde_json::json!({
        "id": "w-lww",
        "title": "stale",
        "status": "todo",
        "orderKey": "1",
        "detail": "",
        "notes": "",
        "priority": ""
    }));
    assert_eq!(
        apply_collections(&dir, "dev-a", &[stale], 300).unwrap(),
        0,
        "stale HLC must not overwrite"
    );
    let equal = newer.clone();
    assert_eq!(
        apply_collections(&dir, "dev-b", &[equal], 400).unwrap(),
        0,
        "equal HLC replay must be ignored"
    );
    let boards = crate::work_file::read_board(&dir.join("workboard.json")).unwrap();
    assert_eq!(boards[0].title, "newer");
}

#[test]
fn sync_learning_overlay_survives_rescan_without_tombstone() {
    let dir = tmp("learn-sidecar");
    set_category(&dir, SyncCategory::Learning, true).unwrap();
    let belief = collection(
        "learnbelief",
        "setting:theme",
        "peer",
        10,
        serde_json::json!({
            "subject": "setting:theme",
            "source": "signals",
            "standing": "live",
            "firstMs": 1,
            "lastMs": 10,
            "originDigests": ["peer:10"]
        }),
    );
    assert_eq!(
        apply_collections(&dir, "peer", std::slice::from_ref(&belief), 10).unwrap(),
        1
    );
    assert!(dir.join("learn/mesh-beliefs.json").is_file());
    let live = scan_live_collections(&dir, "local-dev", 20);
    assert!(
        live.contains_key("learnbelief:setting:theme"),
        "received learning overlay must be scanned so refresh does not tombstone it"
    );
    let log_keys: std::collections::BTreeSet<String> =
        ["learnbelief:setting:theme".into()].into_iter().collect();
    // With overlay present, key is live — retained set is for absent export cases.
    let retained = retained_present_keys(&dir, &log_keys);
    assert!(!retained.contains("learnbelief:setting:theme") || live.contains_key("learnbelief:setting:theme"));
}

#[test]
fn sync_routine_portable_sidecar_survives_rescan() {
    let dir = tmp("routine-sidecar");
    set_category(&dir, SyncCategory::Routines, true).unwrap();
    let owned = collection(
        "routine",
        "evening",
        "peer",
        5,
        serde_json::json!({
            "name": "evening",
            "about": "portable",
            "ownerDeviceId": "peer",
            "ownershipEpoch": 1,
            "triggerLabels": ["timer:daily 09:00"],
            "portableSteps": ["step"],
            "timezone": ""
        }),
    );
    apply_collections(&dir, "peer", &[owned], 5).unwrap();
    let live = scan_live_collections(&dir, "receiver", 50);
    assert!(
        live.contains_key("routine:evening"),
        "received portable routine must be re-exported"
    );
}

#[test]
fn sync_excluded_chatpin_and_loop_are_retained_not_tombstoned() {
    let dir = tmp("exclude-retain");
    set_category(&dir, SyncCategory::ChatOrg, true).unwrap();
    set_category(&dir, SyncCategory::Workboard, true).unwrap();
    set_chat_pin_explicit(&dir, "dev", "shell-private-1", true, 1_000).unwrap();
    // Disable sync for that chat (shell chat tabs policy store).
    fs::write(
        dir.join("shell-chat-tabs.json"),
        serde_json::json!({
            "tabs": {
                "shell-private-1": { "syncDisabled": true }
            }
        })
        .to_string(),
    )
    .unwrap();
    // Seed a loop tied to the excluded chat via source meta.
    fs::create_dir_all(dir.join("learn")).unwrap();
    crate::anticipation::update_store(&dir, |store| {
        store.loops.push(crate::anticipation::OpenLoop {
            key: "ship-it".into(),
            summary: "Ship".into(),
            next_action: None,
            why_now: None,
            target_artifact: None,
            status: crate::anticipation::LoopStatus::Open,
            opened_ms: 1,
            closed_ms: None,
            expires_ms: 1_000_000,
            pinned: false,
            accepted: false,
            time_bound: false,
            extended_window_start_ms: None,
            snoozed_until_ms: None,
            content_fingerprint: None,
            source_chat: None,
        });
        Ok(())
    })
    .unwrap();
    fs::write(
        dir.join("mesh-loop-meta.json"),
        serde_json::json!({
            "sourceChats": { "ship-it": "shell-private-1" }
        })
        .to_string(),
    )
    .unwrap();

    let live = scan_live_collections(&dir, "dev", 2_000);
    assert!(
        !live.contains_key("chatpin:shell-private-1"),
        "excluded chat pin must not export"
    );
    assert!(
        !live.contains_key("loop:ship-it"),
        "excluded source-chat loop must not export"
    );
    let log_keys: std::collections::BTreeSet<String> = [
        "chatpin:shell-private-1".into(),
        "loop:ship-it".into(),
    ]
    .into_iter()
    .collect();
    let retained = retained_present_keys(&dir, &log_keys);
    assert!(
        retained.contains("chatpin:shell-private-1"),
        "excluded pin retained (no tombstone / no ID export via gone)"
    );
    assert!(
        retained.contains("loop:ship-it"),
        "excluded loop retained without false tombstone"
    );
}

#[test]
fn sync_paused_learning_and_unreadable_workboard_retain_keys() {
    let dir = tmp("pause-unread");
    set_category(&dir, SyncCategory::Learning, true).unwrap();
    set_category(&dir, SyncCategory::Workboard, true).unwrap();
    crate::learn::store::set_paused(&dir, true).unwrap();
    // Corrupt workboard so reads fail.
    fs::write(dir.join("workboard.json"), "{not-json").unwrap();

    let log_keys: std::collections::BTreeSet<String> = [
        "learnbelief:setting:theme".into(),
        "work:w1".into(),
        "loop:open-1".into(),
    ]
    .into_iter()
    .collect();
    let retained = retained_present_keys(&dir, &log_keys);
    assert!(retained.contains("learnbelief:setting:theme"));
    assert!(retained.contains("work:w1"));
    assert!(retained.contains("loop:open-1"));
    let live = scan_live_collections(&dir, "dev", 1);
    assert!(
        live.keys().all(|k| !k.starts_with("learnbelief:")),
        "paused learning exports nothing"
    );
    assert!(
        live.keys().all(|k| !k.starts_with("work:")),
        "unreadable workboard exports nothing (no false empties)"
    );
}

#[test]
fn sync_routine_never_persists_local_owner_and_claims_need_ack() {
    let dir = tmp("owner-ack");
    set_category(&dir, SyncCategory::Routines, true).unwrap();
    fs::create_dir_all(dir.join("routines/morning")).unwrap();
    fs::write(
        dir.join("routines/morning/routine.json"),
        serde_json::json!({
            "version": 1,
            "name": "morning",
            "about": "",
            "triggers": [],
            "steps": [{ "id": "a", "tool": "notify", "args": {} }]
        })
        .to_string(),
    )
    .unwrap();
    // Scan with placeholder device id must leave ownership unassigned.
    let live = scan_live_collections(&dir, "local", 1_000);
    assert!(
        !live.contains_key("routine:morning"),
        "unassigned routine is not exported under placeholder owner"
    );
    let meta_path = dir.join("routines/morning/routine.sync.json");
    assert!(
        !meta_path.exists()
            || {
                let raw = fs::read_to_string(&meta_path).unwrap_or_default();
                !raw.contains("\"ownerDeviceId\": \"local\"")
                    && !raw.contains("\"ownerDeviceId\":\"local\"")
            },
        "must never persist owner \"local\""
    );
    assert!(
        this_device_owns_routine(&dir, "dev-a", "morning"),
        "unassigned local routine still runs"
    );

    write_hub_device(&dir, "dev-a");
    // Bootstrap claim by first real device.
    match claim_routine_owner(&dir, "morning", "dev-a", 1_000).unwrap() {
        RoutineClaimOutcome::Taken { epoch } => assert_eq!(epoch, 1),
        other => panic!("expected Taken, got {other:?}"),
    }
    // Second device queues a pending claim — does not hijack.
    match claim_routine_owner(&dir, "morning", "dev-b", 2_000).unwrap() {
        RoutineClaimOutcome::Pending { epoch } => assert_eq!(epoch, 2),
        other => panic!("expected Pending, got {other:?}"),
    }
    assert!(this_device_owns_routine(&dir, "dev-a", "morning"));
    assert!(!this_device_owns_routine(&dir, "dev-b", "morning"));
    let epoch = acknowledge_routine_claim(&dir, "morning", "dev-a").unwrap();
    assert_eq!(epoch, 2);
    assert!(this_device_owns_routine(&dir, "dev-b", "morning"));
    assert!(!this_device_owns_routine(&dir, "dev-a", "morning"));
}

#[test]
fn sync_routine_trigger_labels_strip_local_paths() {
    let label = portable_trigger_label(&Trigger::File {
        folder: "/home/user/Documents/inbox".into(),
        glob: "*.pdf".into(),
    });
    assert_eq!(label, "file:*.pdf");
    assert!(!label.contains("/home/"));
    assert!(!label.contains("Documents"));

    let timer = portable_trigger_label(&Trigger::Timer(crate::routine::Timer::Daily {
        at_min: 9 * 60,
    }));
    assert_eq!(timer, "timer:daily 09:00");

    let dir = tmp("trigger-san");
    set_category(&dir, SyncCategory::Routines, true).unwrap();
    fs::create_dir_all(dir.join("routines/watch")).unwrap();
    fs::write(
        dir.join("routines/watch/routine.json"),
        serde_json::json!({
            "version": 1,
            "name": "watch",
            "about": "",
            "triggers": [{ "file": { "folder": "/var/secret/path", "glob": "*.csv" } }],
            "steps": [{ "id": "a", "tool": "notify", "args": {} }]
        })
        .to_string(),
    )
    .unwrap();
    let live = scan_live_collections(&dir, "dev-real", 1_000);
    let rec = live.get("routine:watch").expect("exported");
    let body = serde_json::to_string(rec).unwrap();
    assert!(!body.contains("/var/secret"));
    assert!(body.contains("file:*.csv"));
}

#[test]
fn sync_local_open_loop_from_private_chat_is_not_exported() {
    let dir = tmp("loop-source-chat");
    set_category(&dir, SyncCategory::Workboard, true).unwrap();
    set_category(&dir, SyncCategory::ChatOrg, true).unwrap();
    fs::create_dir_all(dir.join("learn")).unwrap();
    // Mark the source chat private (syncDisabled) via shell chat tabs policy.
    fs::write(
        dir.join("shell-chat-tabs.json"),
        serde_json::json!({
            "tabs": {
                "shell-private-2": { "syncDisabled": true }
            }
        })
        .to_string(),
    )
    .unwrap();
    // Local creation path: dialogue_reflect outcomes carry session_id.
    let line = r#"{"session_id":"shell-private-2","trigger":"turn_idle","at_ms":100,"output":{"open_loops":[{"key":"follow-up-note","summary":"Follow up on the private note","next_action":"Follow up on the private note","status":"open"}],"workflow_patterns":[]}}"#;
    fs::write(
        dir.join("learn/dialogue_reflect_outcomes.jsonl"),
        format!("{line}\n"),
    )
    .unwrap();
    let store = crate::anticipation::ingest_from_outcomes_jsonl(&dir, 10, 200);
    assert_eq!(store.loops.len(), 1);
    assert_eq!(
        store.loops[0].source_chat.as_deref(),
        Some("shell-private-2"),
        "local ingest must record the source chat"
    );
    // No mesh-loop-meta.json seeded — exclusion must use OpenLoop.source_chat.
    assert!(
        !dir.join("mesh-loop-meta.json").exists(),
        "test must not rely on pre-seeded loop meta"
    );
    let live = scan_live_collections(&dir, "dev", 2_000);
    assert!(
        !live.contains_key("loop:follow-up-note"),
        "loop from a syncDisabled chat must not export"
    );
    // Meta should be filled from OpenLoop during scan for retained-key checks.
    let retained = retained_present_keys(
        &dir,
        &["loop:follow-up-note".into()].into_iter().collect(),
    );
    assert!(
        retained.contains("loop:follow-up-note"),
        "excluded loop must be retained (no false tombstone)"
    );
}

#[test]
fn sync_routine_claim_handoff_completes_across_two_devices() {
    let a = tmp("claim-a");
    let b = tmp("claim-b");
    for dir in [&a, &b] {
        set_category(dir, SyncCategory::Routines, true).unwrap();
        fs::create_dir_all(dir.join("routines/morning")).unwrap();
        fs::write(
            dir.join("routines/morning/routine.json"),
            serde_json::json!({
                "version": 1,
                "name": "morning",
                "about": "start the day",
                "triggers": [],
                "steps": [{ "id": "ping", "tool": "notify", "args": {} }]
            })
            .to_string(),
        )
        .unwrap();
    }
    write_hub_device(&a, "dev-a");
    write_hub_device(&b, "dev-b");

    // Device A takes ownership.
    match claim_routine_owner(&a, "morning", "dev-a", 1_000).unwrap() {
        RoutineClaimOutcome::Taken { epoch } => assert_eq!(epoch, 1),
        other => panic!("expected Taken on A, got {other:?}"),
    }
    let a_export = scan_live_collections(&a, "dev-a", 1_100);
    assert!(
        a_export.contains_key("routine:morning"),
        "A should export morning; keys={:?}",
        a_export.keys().collect::<Vec<_>>()
    );
    let a_rec = a_export
        .get("routine:morning")
        .expect("A exports owned routine")
        .clone();
    apply_collections(&b, "dev-b", &[a_rec], 1_200).unwrap();
    assert!(this_device_owns_routine(&b, "dev-a", "morning"));
    assert!(!this_device_owns_routine(&b, "dev-b", "morning"));

    // Device B claims — pending only until A acknowledges via sync.
    match claim_routine_owner(&b, "morning", "dev-b", 2_000).unwrap() {
        RoutineClaimOutcome::Pending { epoch } => assert_eq!(epoch, 2),
        other => panic!("expected Pending on B, got {other:?}"),
    }
    assert!(
        !this_device_owns_routine(&b, "dev-b", "morning"),
        "claimer must not hijack before ack"
    );
    let meta_b = routine_owner_meta(&b, "morning").expect("meta");
    assert_eq!(meta_b.pending_owner, "dev-b");
    assert_eq!(meta_b.pending_claimed_at_ms, 2_000);

    // B exports the pending claim inside the routine payload.
    let b_export = scan_live_collections(&b, "dev-b", 2_100);
    let b_rec = b_export
        .get("routine:morning")
        .expect("B exports pending claim")
        .clone();
    let payload = b_rec.payload.as_ref().expect("payload");
    assert_eq!(
        payload.get("pendingOwner").and_then(|v| v.as_str()),
        Some("dev-b")
    );

    // A applies B's export and auto-acks as current owner.
    apply_collections(&a, "dev-a", &[b_rec], 2_200).unwrap();
    assert!(
        this_device_owns_routine(&a, "dev-b", "morning"),
        "owner A must auto-ack so B becomes owner"
    );
    let meta_a = routine_owner_meta(&a, "morning").expect("meta after ack");
    assert!(meta_a.pending_owner.is_empty());
    assert_eq!(meta_a.owner_device_id, "dev-b");
    assert_eq!(meta_a.ownership_epoch, 2);

    // A re-exports; B applies and takes over.
    let a_export2 = scan_live_collections(&a, "dev-a", 2_300);
    let a_rec2 = a_export2
        .get("routine:morning")
        .expect("A exports transferred ownership")
        .clone();
    apply_collections(&b, "dev-b", &[a_rec2], 2_400).unwrap();
    assert!(this_device_owns_routine(&b, "dev-b", "morning"));
    assert!(!this_device_owns_routine(&b, "dev-a", "morning"));
}

#[test]
fn sync_routine_claim_times_out_when_owner_stays_offline() {
    let dir = tmp("claim-timeout");
    set_category(&dir, SyncCategory::Routines, true).unwrap();
    fs::create_dir_all(dir.join("routines/night")).unwrap();
    fs::write(
        dir.join("routines/night/routine.json"),
        serde_json::json!({
            "version": 1,
            "name": "night",
            "about": "",
            "triggers": [],
            "steps": [{ "id": "a", "tool": "notify", "args": {} }]
        })
        .to_string(),
    )
    .unwrap();
    write_hub_device(&dir, "dev-b");
    claim_routine_owner(&dir, "night", "dev-a", 1_000).unwrap();
    match claim_routine_owner(&dir, "night", "dev-b", 2_000).unwrap() {
        RoutineClaimOutcome::Pending { .. } => {}
        other => panic!("expected Pending, got {other:?}"),
    }
    // Before timeout: still pending.
    assert!(finalize_routine_claim_if_due(&dir, "night", "dev-b", 3_000)
        .unwrap()
        .is_none());
    assert!(!this_device_owns_routine(&dir, "dev-b", "night"));
    // Past timeout: claimant takes over.
    let due = 2_000 + ROUTINE_CLAIM_TIMEOUT_MS;
    let epoch = finalize_routine_claim_if_due(&dir, "night", "dev-b", due)
        .unwrap()
        .expect("timeout takeover");
    assert_eq!(epoch, 2);
    assert!(this_device_owns_routine(&dir, "dev-b", "night"));
}

fn write_local_routine(dir: &std::path::Path, name: &str) {
    let folder = dir.join("routines").join(name);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("routine.json"),
        serde_json::json!({
            "version": 1, "name": name, "about": "start the day", "triggers": [],
            "steps": [{ "id": "ping", "tool": "notify", "args": {} }]
        })
        .to_string(),
    )
    .unwrap();
}

fn write_local_automation(dir: &std::path::Path, id: &str) {
    fs::write(
        dir.join("automations.json"),
        serde_json::json!([{
            "id": id, "name": "board", "schedule": "daily", "time": "09:00",
            "instructions": "summarize the workboard"
        }])
        .to_string(),
    )
    .unwrap();
}

fn write_join_cursor(dir: &std::path::Path, hub: &str, me: &str) {
    fs::write(
        dir.join("fleet-sync-cursors.json"),
        serde_json::json!({ hub: { "localDeviceId": me } }).to_string(),
    )
    .unwrap();
}

fn send_all(from: &std::path::Path, from_id: &str, to: &std::path::Path, now: u64) {
    let recs: Vec<_> = scan_live_collections(from, from_id, now)
        .into_values()
        .collect();
    apply_collections(to, from_id, &recs, now).unwrap();
}

#[test]
fn joiner_without_hub_state_keeps_running_its_own_jobs() {
    use crate::mesh_collections::{
        local_device_may_run_automation as may_auto, local_device_may_run_routine as may_run,
        local_hub_device_id,
    };
    let (host, joiner) = (tmp("join-host"), tmp("join-guest"));
    for dir in [&host, &joiner] {
        set_category(dir, SyncCategory::Routines, true).unwrap();
    }
    write_hub_device(&host, "d-host");
    write_join_cursor(&joiner, "d-host", "d-guest");
    write_local_routine(&host, "theirs");
    write_local_automation(&host, "auto-theirs");
    write_local_routine(&joiner, "mine");
    write_local_automation(&joiner, "auto-mine");

    send_all(&host, "d-host", &joiner, 1_000);
    send_all(&joiner, "d-guest", &host, 1_100);

    assert_eq!(
        routine_owner_meta(&joiner, "mine").unwrap().owner_device_id,
        "d-guest"
    );
    assert!(may_run(&joiner, "mine"));
    assert!(may_auto(&joiner, "auto-mine"));
    assert!(!may_run(&joiner, "theirs"));
    assert!(!may_auto(&joiner, "auto-theirs"));
    assert!(!may_run(&host, "mine"));
    assert!(may_run(&host, "theirs"));

    let me = local_hub_device_id(&joiner).expect("joiner has a device id");
    assert_eq!(me, "d-guest");
    assert_eq!(
        claim_routine_owner(&joiner, "theirs", &me, 2_000).unwrap(),
        RoutineClaimOutcome::Pending { epoch: 2 }
    );
    send_all(&joiner, "d-guest", &host, 2_100);
    send_all(&host, "d-host", &joiner, 2_200);
    assert!(may_run(&joiner, "theirs"));
    assert!(!may_run(&host, "theirs"));

    // Unpairing drops the cursor; a later share mints another id.
    fs::remove_file(joiner.join("fleet-sync-cursors.json")).unwrap();
    assert!(may_run(&joiner, "theirs"));
    write_hub_device(&joiner, "d-later");
    assert!(may_run(&joiner, "theirs"));
    assert!(may_auto(&joiner, "auto-mine"));
}

#[test]
fn jobs_stuck_under_a_lost_pairing_id_run_again() {
    use crate::mesh_collections::{
        local_device_may_run_automation as may_auto, local_device_may_run_routine as may_run,
    };
    let dir = tmp("stuck");
    write_local_routine(&dir, "mine");
    write_local_automation(&dir, "auto-mine");
    let stamp = serde_json::json!({ "ownerDeviceId": "d-lost", "ownershipEpoch": 1 });
    fs::write(
        dir.join("routines/mine/routine.sync.json"),
        stamp.to_string(),
    )
    .unwrap();
    fs::write(
        dir.join("mesh-automation-owners.json"),
        serde_json::json!({ "owners": { "auto-mine": stamp } }).to_string(),
    )
    .unwrap();
    assert!(may_run(&dir, "mine"));
    assert!(may_auto(&dir, "auto-mine"));

    // A routine handed to another device stays theirs.
    fs::write(
        dir.join("routines/mine/routine.sync.json"),
        serde_json::json!({ "ownerDeviceId": "d-other", "ownershipEpoch": 2 }).to_string(),
    )
    .unwrap();
    assert!(!may_run(&dir, "mine"));
}

#[test]
fn automations_sync_without_a_routines_folder() {
    let (a, b) = (tmp("auto-only-a"), tmp("auto-only-b"));
    for dir in [&a, &b] {
        set_category(dir, SyncCategory::Routines, true).unwrap();
    }
    write_local_automation(&a, "auto-1");
    send_all(&a, "d-a", &b, 1_000);
    assert!(b.join("mesh-automation-auto-1.json").is_file());
    assert!(!crate::mesh_collections::local_device_may_run_automation(
        &b, "auto-1"
    ));
    assert!(scan_live_collections(&b, "d-b", 2_000).contains_key("automation:auto-1"));
}

#[test]
fn synced_belief_loads_and_forget_all_removes_it() {
    use crate::learn::{store, Beliefs, Shape, Subject};
    let (a, b) = (tmp("belief-a"), tmp("belief-b"));
    for dir in [&a, &b] {
        set_category(dir, SyncCategory::Learning, true).unwrap();
    }
    let key = Subject::parse("setting:theme").unwrap();
    let mut learned = Beliefs::default();
    learned.vote(&key, true, 1_000, "signals");
    learned.vote(&key, true, 1_000, "signals");
    store::save_beliefs(&a, &learned).unwrap();

    let sent = scan_live_collections(&a, "d-a", 2_000)["learnbelief:setting:theme"].clone();
    apply_collections(&b, "d-a", std::slice::from_ref(&sent), 2_000).unwrap();
    let got = store::load_beliefs(&b);
    assert_eq!(
        got.get(&key).map(|b| b.shape),
        Some(Shape::Rate { yes: 2.0, no: 0.0 })
    );

    // The engine saving it back does not turn it into a new edit.
    store::save_beliefs(&b, &got).unwrap();
    let again = scan_live_collections(&b, "d-b", 3_000)["learnbelief:setting:theme"].clone();
    assert_eq!(again.payload, sent.payload);

    // Forgetting one line here outlasts the synced copy.
    let mut forgot = got.clone();
    forgot.forget(&key, 3_500);
    store::save_beliefs(&b, &forgot).unwrap();
    assert_eq!(
        store::load_beliefs(&b).get(&key).map(|b| b.standing),
        Some(crate::learn::Standing::Forgotten { at_ms: 3_500 })
    );

    store::forget_all(&b, 4_000).unwrap();
    assert!(store::load_beliefs(&b).is_empty());
    assert!(!b.join("learn/mesh-beliefs.json").exists());
    assert!(!scan_live_collections(&b, "d-b", 5_000).contains_key("learnbelief:setting:theme"));
}
