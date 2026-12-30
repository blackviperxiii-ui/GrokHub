use std::sync::Arc;

use super::*;
use crate::harness::{test_dir, use_key_store_for, MemoryKeyStore};

const NOW: u64 = 1_794_052_800_000;

fn key(n: u32) -> String {
    hash(&n.to_string())
}

fn keep(dir: &Path, key: &str, chat: &str, answer: &str, now: u64) {
    save(dir, key, chat, answer, now, DROPS.load(Ordering::SeqCst));
}

fn on_disk(dir: &Path, key: &str) -> String {
    std::fs::read_to_string(folder(dir).join(format!("{key}.json"))).unwrap()
}

#[test]
fn an_answer_lasts_seven_days() {
    let dir = test_dir("answers-week");
    keep(&dir, &key(1), "chat", "short", NOW);
    let week = 7 * 24 * 60 * 60 * 1000;
    assert_eq!(
        read(&dir, &key(1), "chat", NOW + week).as_deref(),
        Some("short")
    );
    assert_eq!(read(&dir, &key(1), "chat", NOW + week + 1), None);
    assert_eq!(files(&dir).len(), 0, "and then its file is gone");
}

#[test]
fn an_answer_is_sealed_and_opens_only_under_its_own_name() {
    let dir = test_dir("answers-sealed");
    use_key_store_for(&dir, Arc::new(MemoryKeyStore::new()));
    keep(&dir, &key(1), "my-chat", "the private words", NOW);
    let raw = on_disk(&dir, &key(1));
    assert!(raw.contains("gh-sealed:v1:"), "{raw}");
    assert!(
        !raw.contains("private") && !raw.contains("my-chat"),
        "{raw}"
    );
    let there = |n| folder(&dir).join(format!("{}.json", key(n)));
    std::fs::copy(there(1), there(2)).unwrap();
    assert_eq!(read(&dir, &key(2), "my-chat", NOW), None);
    assert_eq!(
        read(&dir, &key(1), "my-chat", NOW).as_deref(),
        Some("the private words")
    );
}

#[test]
fn nothing_is_saved_in_the_clear_once_there_is_a_key() {
    let dir = test_dir("answers-locked");
    let keyring = Arc::new(MemoryKeyStore::new());
    use_key_store_for(&dir, keyring.clone());
    keep(&dir, &key(1), "chat", "the private words", NOW);
    keyring.set_available(false);
    crate::harness::at_rest::recheck_keyring(&dir);
    keep(&dir, &key(2), "chat", "the private words", NOW);
    assert_eq!(files(&dir).len(), 1, "locked: only the first was kept");
    keyring.set_available(true);
    keyring.forget();
    crate::harness::at_rest::recheck_keyring(&dir);
    keep(&dir, &key(3), "chat", "the private words", NOW);
    assert_eq!(files(&dir).len(), 1, "the key is gone: nor is this one");
}

#[test]
fn a_computer_without_a_keyring_still_saves() {
    let dir = test_dir("answers-no-keyring");
    use_key_store_for(&dir, Arc::new(MemoryKeyStore::unavailable()));
    keep(&dir, &key(1), "chat", "plain", NOW);
    assert_eq!(read(&dir, &key(1), "chat", NOW).as_deref(), Some("plain"));
}

#[test]
fn a_damaged_file_is_dropped_and_written_again() {
    let dir = test_dir("answers-damaged");
    keep(&dir, &key(1), "chat", "fine", NOW);
    std::fs::write(folder(&dir).join(format!("{}.json", key(1))), "{\"sav").unwrap();
    assert_eq!(read(&dir, &key(1), "chat", NOW), None);
    assert_eq!(files(&dir).len(), 0);
    keep(&dir, &key(1), "chat", "fine", NOW);
    assert_eq!(read(&dir, &key(1), "chat", NOW).as_deref(), Some("fine"));
}

#[test]
fn the_least_recently_used_goes_first_when_room_runs_out() {
    let dir = test_dir("answers-room");
    for n in 1..=3 {
        keep(&dir, &key(n), "chat", &"x".repeat(1_000), NOW);
        let file = std::fs::File::options()
            .write(true)
            .open(folder(&dir).join(format!("{}.json", key(n))))
            .unwrap();
        let ago = Duration::from_secs(60 * (10 - u64::from(n)));
        file.set_modified(SystemTime::now() - ago).unwrap();
    }
    // The oldest is used again, so the second one is now the oldest.
    assert!(read(&dir, &key(1), "chat", NOW).is_some());
    let each = files(&dir)[0].bytes;
    sweep(&dir, each * 2 + 10);
    let has = |n| folder(&dir).join(format!("{}.json", key(n))).exists();
    assert_eq!([has(1), has(2), has(3)], [true, false, true]);
}

#[test]
fn the_week_counts_seven_days() {
    let dir = test_dir("answers-count");
    let today = nyx_core::now_ms();
    for days in [8, 6, 1, 0, 0] {
        count_one(&dir, today - days * DAY_MS);
    }
    assert_eq!(view(&dir).saved_this_week, 4);
}

#[test]
fn only_tasks_with_one_answer_are_kept() {
    for class in [
        "chat:default",
        "chat:quick",
        "code:multi-file",
        "background:memory",
        "background:dream",
    ] {
        assert!(!is_repeatable(class), "{class}");
    }
    assert!(is_repeatable("background:classify"));
}
