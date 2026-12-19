use nyx_core::pulse_sources::{is_saved, load_saved, save_saved, SavedFind, SavedUndo, SAVED_FILE};

#[test]
fn saved_undo_restores_exact_find_to_disk_and_refuses_expired_or_unknown_removals() {
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).expect("fixture nonce");
    let dir = std::env::temp_dir().join(format!(
        "nyx-saved-undo-{:032x}",
        u128::from_le_bytes(nonce)
    ));
    std::fs::create_dir(&dir).expect("exclusive fixture");
    let path = dir.join(SAVED_FILE);
    let list: Vec<_> = (1..=3)
        .rev()
        .map(|i| SavedFind {
            title: format!("Find {i}"),
            url: format!("https://example.com/{i}"),
            source_name: "Example".into(),
            summary: format!("Summary {i}"),
            because: Some("Reason".into()),
            saved_ms: i,
        })
        .collect();
    save_saved(&path, &list).expect("save");
    let now = std::time::Instant::now();
    let mut undo = SavedUndo::new();
    assert_eq!(
        undo.remove(&path, &list[1].url, now).expect("remove"),
        vec![list[0].clone(), list[2].clone()]
    );
    assert_eq!(load_saved(&path).expect("removed on disk").len(), 2);
    assert!(undo
        .restore(&dir.join("other.json"), &list[1].url, now)
        .is_err());
    assert_eq!(undo.restore(&path, &list[1].url, now).expect("undo"), list);
    assert_eq!(load_saved(&path).expect("restored on disk"), list);
    assert!(undo.restore(&path, &list[1].url, now).is_err());
    undo.remove(&path, &list[1].url, now).expect("remove again");
    assert!(undo
        .restore(
            &path,
            &list[1].url,
            now + std::time::Duration::from_secs(60)
        )
        .is_err());
    assert!(!is_saved(
        &load_saved(&path).expect("still removed"),
        &list[1].url
    ));
    std::fs::remove_dir_all(dir).expect("cleanup");
}
