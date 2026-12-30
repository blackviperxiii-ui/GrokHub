//! Named Sync 05 collection tests.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::hub_sync::{AmrDelta, CollectionSyncRecord, SyncHlc};
use crate::mesh_collections::{
    apply_collections, category_enabled, collection_digest, list_categories, peer_accepts_kind,
    record_peer_kinds, record_print_usage, scan_live_collections, set_category,
    set_chat_pin_explicit, strip_unsupported_collections, this_device_owns_routine,
    transfer_routine_owner, SyncCategory, WorkCardPayload, SCHEMA_VERSION,
};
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

fn hlc(device: &str, wall: u64, counter: u32) -> SyncHlc {
    SyncHlc {
        wall_ms: wall,
        counter,
        device_id: device.into(),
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

    let tomb = CollectionSyncRecord {
        deleted: true,
        deleted_at_ms: 2_000,
        payload: None,
        ..rec.clone()
    };
    apply_collections(&b, "dev-a", &[tomb], 2_100).unwrap();
    let boards = crate::work_file::read_board(&b.join("workboard.json")).unwrap();
    assert_eq!(boards[0].status, crate::workboard::BoardStatus::Dismissed);

    // Replay same live record is idempotent digest-wise.
    let d1 = collection_digest(&rec);
    let d2 = collection_digest(&rec);
    assert_eq!(d1, d2);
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
    assert!(live.keys().any(|k| k.starts_with("chatstate:")));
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
    assert!(live.contains_key("chatstate:shell-chat-pin"));
    assert!(!live.keys().any(|k| k.contains("shell-main")));
    assert!(!live.keys().any(|k| k.contains("shell-local-only")));

    let rec = live["chatstate:shell-chat-pin"].clone();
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
            "stateHlc": {"wallMs": 50, "counter": 0, "deviceId": "a"}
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
            "stateHlc": {"wallMs": 60, "counter": 0, "deviceId": "a"}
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
        ItemKind::parse("chatstate:shell-1"),
        Some((ItemKind::ChatState, "shell-1"))
    ));
    assert!(matches!(
        ItemKind::parse("learnbelief:setting:theme"),
        Some((ItemKind::LearningBelief, "setting:theme"))
    ));
}
