use std::path::PathBuf;
use std::sync::Arc;

use nyx_agent::harness::{use_key_store_for, MemoryKeyStore};
use nyx_core::mods::client::search_ready;
use nyx_core::mods::{Browse, Query};

use super::*;

const KEY: &str = "sk-abcdefghijklmnopqrstuv";
const NO_KEY: &str = "Workshop search needs a Steam Web API key.";

fn temp(name: &str, store: MemoryKeyStore) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mod-keys-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    use_key_store_for(&dir, Arc::new(store));
    mods::reset_client();
    dir
}

fn workshop_note(dir: &Path) -> String {
    mods::search(
        &mods::client(dir),
        "rimworld",
        Source::Workshop,
        &Query::browse(Browse::Popular),
        false,
        false,
        1_800_000_000_000,
    )
    .note
    .unwrap()
}

#[test]
fn a_saved_steam_key_works_at_once_stays_hidden_and_can_be_forgotten() {
    let dir = temp("steam", MemoryKeyStore::new());
    assert!(!view(&dir).workshop);
    assert_eq!(workshop_note(&dir), NO_KEY);

    let saved = save(&dir, "workshop", &format!("  {KEY}\n")).unwrap();
    let json = serde_json::to_value(&saved).unwrap();
    assert_eq!(json["workshop"], true);
    assert_eq!(json["nexus"], false);
    assert_eq!(
        json["workshopPages"]["rimworld"],
        "https://steamcommunity.com/app/294100/workshop/"
    );
    assert_eq!(json.as_object().unwrap().len(), 3);
    assert!(!json.to_string().contains(KEY));

    let client = mods::client(&dir);
    assert_eq!(search_ready(Source::Workshop, client.keys()), Ok(()));
    assert_eq!(client.keys().steam.as_deref(), Some(KEY));
    // The request now gets as far as the network, which tests keep off.
    let note = workshop_note(&dir);
    assert_eq!(
        note,
        "Couldn't reach the source: api.steampowered.com isn't one of Steam Workshop's own addresses"
    );
    let on_disk =
        std::fs::read_to_string(dir.join("connection-tokens").join("mods-workshop.sealed"))
            .unwrap();
    assert!(!on_disk.contains(KEY));

    let gone = forget(&dir, "workshop").unwrap();
    assert!(!gone.workshop);
    assert_eq!(
        search_ready(Source::Workshop, mods::client(&dir).keys()),
        Err(SourceError::NeedsKey(Source::Workshop))
    );
    assert_eq!(workshop_note(&dir), NO_KEY);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_nexus_key_reaches_the_client_and_refreshes_its_suggestions() {
    let dir = temp("nexus", MemoryKeyStore::new());
    mods::change_prefs(&dir, |p| {
        p.refreshed.insert("stardew".into(), 100);
        p.refreshed.insert("minecraft".into(), 200);
    })
    .unwrap();
    assert_eq!(mods::client(&dir).keys().nexus, None);

    assert!(save(&dir, "nexus", KEY).unwrap().nexus);
    assert_eq!(mods::client(&dir).keys().nexus.as_deref(), Some(KEY));
    assert_eq!(
        suggest::Prefs::load(&dir).refreshed,
        BTreeMap::from([("minecraft".to_string(), 200)])
    );
    assert!(!forget(&dir, "nexus").unwrap().nexus);
    assert_eq!(mods::client(&dir).keys().nexus, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bad_input_and_a_locked_keyring_save_nothing() {
    let dir = temp("bad", MemoryKeyStore::new());
    assert_eq!(
        save(&dir, "modrinth", KEY),
        Err("That mod source doesn't take a key.".into())
    );
    assert_eq!(
        forget(&dir, "../notes"),
        Err("That mod source doesn't take a key.".into())
    );
    assert_eq!(save(&dir, "nexus", "  "), Err("Paste a key first.".into()));
    assert_eq!(
        save(&dir, "nexus", "two words"),
        Err("That doesn't look like an API key. Copy just the key and try again.".into())
    );
    assert!(!dir.join("connection-tokens").exists());
    let _ = std::fs::remove_dir_all(&dir);

    let dir = temp("locked", MemoryKeyStore::unavailable());
    let err = save(&dir, "workshop", KEY).unwrap_err();
    assert!(err.starts_with("Couldn't save the key. "), "{err}");
    assert!(!err.contains(KEY));
    assert!(!view(&dir).workshop);
    let _ = std::fs::remove_dir_all(&dir);
}
