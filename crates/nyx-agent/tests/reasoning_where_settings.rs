use nyx_agent::route::{local_task, prefs::*};
use std::path::PathBuf;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let mut nonce = [0; 16];
        nyx_core::fill_random(&mut nonce);
        let path = std::env::temp_dir().join(format!(
            "nyx-reasoning-settings-{:032x}",
            u128::from_le_bytes(nonce)
        ));
        std::fs::create_dir(&path).expect("exclusive fixture");
        Self(path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn settings_choice_round_trips_through_the_chat_preflight_store() {
    let dir = Fixture::new();
    let prompt = "Prove that the square root of 2 is irrational.";
    assert!(
        reasoning_where_preflight(&dir.0, "settings-chat", prompt, true, true, false).is_some()
    );
    for (choice, expected) in [
        ("online", ReasoningWhere::Online),
        ("offline", ReasoningWhere::Offline),
    ] {
        let saved = set_reasoning_where_choice(&dir.0, choice, 42).expect("save");
        assert_eq!(saved.reasoning_where, Some(expected));
        assert_eq!(saved.saved_at, Some(42));
        assert_eq!(read(&dir.0), saved);
        assert_eq!(effective(&dir.0, "settings-chat", false), Some(expected));
        assert!(
            reasoning_where_preflight(&dir.0, "settings-chat", prompt, true, true, false).is_none()
        );
    }
    assert!(set_reasoning_where_choice(&dir.0, "invalid", 43).is_err());
    assert_eq!(reasoning_where(&dir.0), Some(ReasoningWhere::Offline));
    let cleared = set_reasoning_where_choice(&dir.0, "ask_once", 44).expect("clear");
    assert_eq!(cleared, RoutePrefs::default());
    assert!(
        reasoning_where_preflight(&dir.0, "settings-chat", prompt, true, true, false).is_some()
    );
    assert!(
        reasoning_where_preflight(&dir.0, "settings-chat", prompt, false, true, false).is_none()
    );
    assert!(
        reasoning_where_preflight(&dir.0, "settings-chat", prompt, true, false, false).is_none()
    );
}

#[test]
fn actual_modes_explain_why_the_saved_choice_is_not_in_use() {
    let dir = Fixture::new();
    set_reasoning_where_choice(&dir.0, "online", 42).expect("save");
    assert_eq!(preference_suppressed_reason(&dir.0), None);

    let local_only = nyx_agent::code_panel::AppLocalOnlyFile {
        local_only: true,
        ..Default::default()
    };
    let local_only_path = dir.0.join(nyx_agent::code_panel::APP_LOCAL_ONLY_FILE);
    std::fs::write(&local_only_path, serde_json::to_vec(&local_only).unwrap()).unwrap();
    assert_eq!(
        preference_suppressed_reason(&dir.0),
        Some("Local only is on.")
    );
    assert_eq!(effective(&dir.0, "settings-chat", false), None);
    std::fs::remove_file(local_only_path).unwrap();

    local_task::set_dynamic(&dir.0, false).unwrap();
    assert_eq!(
        preference_suppressed_reason(&dir.0),
        Some("Dynamic is off.")
    );
    assert_eq!(effective(&dir.0, "settings-chat", false), None);
    local_task::set_dynamic(&dir.0, true).unwrap();

    let preferred = dir.0.join("local_ai.json");
    std::fs::write(&preferred, r#"{"preferredModel":"example-model"}"#).unwrap();
    assert_eq!(
        preference_suppressed_reason(&dir.0),
        Some("A preferred model is selected.")
    );
    assert_eq!(effective(&dir.0, "settings-chat", false), None);
    std::fs::remove_file(preferred).unwrap();
    assert_eq!(preference_suppressed_reason(&dir.0), None);
    assert_eq!(
        effective(&dir.0, "settings-chat", false),
        Some(ReasoningWhere::Online)
    );
}
