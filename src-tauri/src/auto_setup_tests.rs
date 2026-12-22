use crate::settings::Approvals;
use nyx_core::autotune::{GpuFact, OsLook};

use super::*;

/// A Surface Pro 7 on battery with Windows text size at 150 %.
fn surface() -> DeviceProfile {
    DeviceProfile {
        os: "windows".into(),
        model: "Surface Pro 7".into(),
        gpus: vec![GpuFact {
            name: "Intel(R) Iris(R) Plus Graphics".into(),
            vendor: "intel".into(),
            vram_mb: 128,
            integrated: true,
            unified: false,
        }],
        ram_mb: 7_936,
        cpu_logical: 8,
        cpu_physical: 4,
        battery: true,
        battery_pct: Some(64),
        free_disk_mb: 60_000,
        look: OsLook {
            text_scale_pct: Some(150),
            ..OsLook::default()
        },
        clock_12h: true,
        ..DeviceProfile::default()
    }
}

/// A 9070 XT desktop with Steam.
fn beast() -> DeviceProfile {
    DeviceProfile {
        os: "linux".into(),
        gpus: vec![GpuFact {
            name: "AMD Radeon RX 9070 XT".into(),
            vendor: "amd".into(),
            vram_mb: 16_368,
            integrated: false,
            unified: false,
        }],
        ram_mb: 63_400,
        cpu_logical: 32,
        cpu_physical: 16,
        on_ac: true,
        steam: true,
        ..DeviceProfile::default()
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-shell-auto-{name}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn no_chats() -> bool {
    false
}

fn some_chats() -> bool {
    true
}

fn tuner<'a>(
    settings: &'a mut ShellSettings,
    session: &'a mut Session,
    dir: &Path,
    device: DeviceProfile,
) -> Tuner<'a> {
    Tuner {
        settings,
        session,
        dir: dir.to_path_buf(),
        soul: dir.join("memory").join("SOUL.md"),
        has_chats: &no_chats,
        tray: true,
        device: Some(device),
        generation: 1,
    }
}

#[test]
fn the_desktop_settings_read_and_write_and_the_rest_are_not_here() {
    let dir = temp_dir("map");
    let (mut settings, mut session) = (ShellSettings::default(), Session::default());
    let mut t = tuner(&mut settings, &mut session, &dir, beast());
    let cases = [
        (Key::TextSize, Value::Pct(130)),
        (Key::ReduceMotion, Value::Bool(true)),
        (Key::ChatObjectives, Value::Bool(true)),
        (Key::Theme, Value::pick("light")),
        (Key::Theme, Value::pick("dark")),
        (Key::Theme, Value::pick("system")),
        (Key::CloseToTray, Value::Bool(false)),
        (Key::QuietHours, Value::Hours(23, 8)),
        (Key::Notifications, Value::pick("important")),
        (Key::Notifications, Value::pick("quiet")),
        (Key::Notifications, Value::pick("all")),
        (Key::Suggestions, Value::Bool(false)),
        (Key::Personality, Value::pick("direct")),
    ];
    for (key, value) in cases {
        assert!(t.set(key, &value), "{key:?}");
        assert_eq!(t.get(key), Some(value), "{key:?}");
    }
    for key in [
        Key::Effects,
        Key::LocalModel,
        Key::PromptCleanup,
        Key::DreamHour,
        Key::GameCompanion,
        Key::GameNudges,
        Key::ResumeCode,
        Key::DockPanels,
        Key::CollapseThoughts,
    ] {
        assert_eq!(t.get(key), None, "{key:?}");
        assert!(!t.set(key, &Value::Bool(true)), "{key:?}");
    }
    assert!(!t.set(Key::QuietHours, &Value::Hours(5, 5)));
    // Auto setup has no "when I ask first" setting any more.
    assert!(!auto_settings::all()
        .iter()
        .any(|spec| spec.label == "When I ask first"));
    t.tray = false;
    assert_eq!(t.get(Key::CloseToTray), None);
    assert!(!t.set(Key::CloseToTray, &Value::Bool(true)));
    assert_eq!(settings.text_size, 130);
    assert!(settings.chat_objectives);
    assert_eq!(
        (
            settings.behavior.quiet_start.as_str(),
            settings.behavior.quiet_end.as_str()
        ),
        ("23:00", "08:00")
    );
    // The Talk answer is Nyx's Tone line in SOUL.md; no preset is picked.
    assert_eq!(settings.personality, "");
    let soul = std::fs::read_to_string(dir.join("memory").join("SOUL.md")).unwrap();
    assert!(soul.contains("- Tone: direct."), "{soul}");
    // The default asks nobody (Always) and auto setup leaves it there.
    assert_eq!(settings.approvals, Approvals::Always);
    assert_eq!(
        (settings.notifications, settings.notify_important),
        (true, false)
    );
}

#[test]
fn auto_setup_keeps_a_tone_the_person_wrote_and_leaves_approvals_alone() {
    let dir = temp_dir("limits");
    let soul = dir.join("memory").join("SOUL.md");
    std::fs::create_dir_all(soul.parent().unwrap()).unwrap();
    std::fs::write(&soul, "# Soul\n\n- Tone: like a pirate.\n").unwrap();
    let mut settings = ShellSettings {
        approvals: Approvals::Always,
        ..ShellSettings::default()
    };
    let mut session = Session::default();
    let mut t = tuner(&mut settings, &mut session, &dir, beast());
    assert!(!t.set(Key::Personality, &Value::pick("friendly")));
    assert_eq!(t.get(Key::Personality), Some(Value::pick("own")));
    assert_eq!(
        std::fs::read_to_string(&soul).unwrap(),
        "# Soul\n\n- Tone: like a pirate.\n"
    );
    assert_eq!(settings.approvals, Approvals::Always);
    // With no Tone line Nyx is friendly; a new answer swaps the line, once.
    std::fs::write(&soul, "# Soul\n\n- Never use emoji.\n").unwrap();
    let mut fresh = ShellSettings::default();
    let mut t = tuner(&mut fresh, &mut session, &dir, beast());
    assert_eq!(t.get(Key::Personality), Some(Value::pick("friendly")));
    assert!(t.set(Key::Personality, &Value::pick("playful")));
    assert!(t.set(Key::Personality, &Value::pick("direct")));
    let text = std::fs::read_to_string(&soul).unwrap();
    assert_eq!(text.matches("Tone:").count(), 1, "{text}");
    assert!(text.contains("- Never use emoji."), "{text}");
    assert_eq!(t.get(Key::Personality), Some(Value::pick("direct")));
    assert_eq!(fresh.personality, "");
}

#[test]
fn first_run_on_a_surface_asks_sets_it_up_and_undo_puts_text_back() {
    let dir = temp_dir("surface");
    let (mut settings, mut session) = (ShellSettings::default(), Session::default());
    let mut t = tuner(&mut settings, &mut session, &dir, surface());
    assert!(t.first_run());
    // Launch passes wait for the first run.
    t.act(Act::Pass { back: false }).unwrap();
    assert_eq!(t.settings.text_size, 100);
    t.act(Act::Start { pace: Pace::Quick }).unwrap();
    let mut asked = 0;
    while let Some(q) = t.reply(None).question {
        asked += 1;
        let first = q.choices[0].value.to_string();
        t.act(Act::Answer {
            id: q.id,
            value: Some(first),
        })
        .unwrap();
        assert!(asked <= 3, "a quick setup asks three at most");
    }
    let r = t.reply(None);
    assert!(r.summary && r.first_run);
    assert_eq!(r.text_size, 150);
    assert!(r.reduce_motion);
    assert!(
        r.made.iter().any(|l| l.text == "Text size: 150%"),
        "{:?}",
        r.made
    );
    t.act(Act::Undo { key: Key::TextSize }).unwrap();
    assert_eq!(t.settings.text_size, 100);
    assert!(!t.reply(None).made.iter().any(|l| l.key == Key::TextSize));
    t.act(Act::Finish).unwrap();
    assert!(!t.first_run());
    // The undone setting is the person's: the next pass leaves it alone.
    t.generation = 2;
    t.act(Act::Pass { back: false }).unwrap();
    assert_eq!(t.settings.text_size, 100);
    let r = t.reply(None);
    let row = r.rows.iter().find(|r| r.key == Key::TextSize).expect("row");
    assert_eq!(
        (row.label, row.text.as_str()),
        ("Text size", "100%. You set this.")
    );
    assert!(!row.undo);
    // A new launch reads what this one kept.
    let mut later = Session::default();
    let mut t = tuner(&mut settings, &mut later, &dir, surface());
    assert!(!t.first_run());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn get_started_sets_the_pc_up_with_no_questions_and_finish_ends_the_first_run() {
    let dir = temp_dir("instant");
    let (mut settings, mut session) = (ShellSettings::default(), Session::default());
    let mut t = tuner(&mut settings, &mut session, &dir, surface());
    assert!(t.first_run());
    t.act(Act::Start {
        pace: Pace::Instant,
    })
    .unwrap();
    let r = t.reply(None);
    assert!(r.question.is_none(), "Get started never asks");
    assert!(r.summary && r.first_run);
    assert_eq!(r.text_size, 150);
    // The changes and the end of the first run were saved together: an app
    // closed before Finish doesn't open the first-run window again.
    assert!(auto_store::load(&dir).setup_done);
    let mut next_launch = Session::default();
    let mut fresh = ShellSettings::default();
    assert!(!tuner(&mut fresh, &mut next_launch, &dir, surface()).first_run());
    t.act(Act::Finish).unwrap();
    assert!(!t.first_run());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_record_that_cant_be_saved_is_an_error_and_the_first_run_stays_open() {
    let parent = temp_dir("unwritable");
    std::fs::create_dir_all(&parent).unwrap();
    // A file where the folder should be: no write under it can succeed.
    let blocker = parent.join("not-a-folder");
    std::fs::write(&blocker, b"x").unwrap();
    let dir = blocker.join("desktop-auto-setup");
    let (mut settings, mut session) = (ShellSettings::default(), Session::default());
    let mut t = tuner(&mut settings, &mut session, &dir, surface());
    assert!(t.first_run());
    let err = t
        .act(Act::Finish)
        .expect_err("the record could not be saved");
    assert!(
        err.starts_with("Auto setup couldn't save its changes: "),
        "{err}"
    );
    assert!(t.first_run(), "a failed save doesn't end the first run");
    let err = t
        .act(Act::Start {
            pace: Pace::Instant,
        })
        .expect_err("the first-run pass could not be saved");
    assert!(
        err.starts_with("Auto setup couldn't save its changes: "),
        "{err}"
    );
    assert!(t.first_run());
    let _ = std::fs::remove_dir_all(&parent);
}

#[test]
fn a_profile_with_chats_skips_the_first_run_and_is_tuned_at_launch() {
    let dir = temp_dir("chats");
    let (mut settings, mut session) = (ShellSettings::default(), Session::default());
    let mut t = tuner(&mut settings, &mut session, &dir, surface());
    t.has_chats = &some_chats;
    assert!(!t.first_run());
    t.act(Act::Pass { back: false }).unwrap();
    assert_eq!(t.settings.text_size, 150);
    let note = t.reply(None).note.expect("a note");
    assert!(!note.offer);
    assert_eq!(note.line.key, Key::TextSize);
    // A note shows once.
    assert_eq!(t.reply(None).note, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn chat_asks_change_text_size_undo_it_and_say_why() {
    let dir = temp_dir("chat");
    let (mut settings, mut session) = (ShellSettings::default(), Session::default());
    let mut t = tuner(&mut settings, &mut session, &dir, beast());
    t.has_chats = &some_chats;
    let mut say = |text: &str| t.act(Act::Chat { text: text.into() }).unwrap();
    assert_eq!(
        say("make the text bigger").as_deref(),
        Some("Text size is 115% now.")
    );
    assert_eq!(say("undo that").as_deref(), Some("Text size is 100% now."));
    assert_eq!(
        say("why is the text so big").as_deref(),
        Some("Text size is 100% because you set it that way.")
    );
    assert_eq!(
        say("undo that").as_deref(),
        Some("There's nothing for me to undo.")
    );
    assert_eq!(say("make a bigger image"), None);
    assert_eq!(say("dark mode").as_deref(), Some("Theme is dark now."));
    assert_eq!(t.settings.theme, Theme::OpsDark);
    assert_eq!(
        t.act(Act::Set {
            key: Key::TextSize,
            value: Value::Pct(130),
        })
        .unwrap()
        .as_deref(),
        Some("Text size is 130% now.")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn acts_read_from_the_page() {
    let read = |json: &str| serde_json::from_str::<Act>(json).expect(json);
    assert_eq!(
        read(r#"{"act":"pass","back":true}"#),
        Act::Pass { back: true }
    );
    assert_eq!(
        read(r#"{"act":"start","pace":"detailed"}"#),
        Act::Start {
            pace: Pace::Detailed
        }
    );
    assert_eq!(
        read(r#"{"act":"answer","id":"talk"}"#),
        Act::Answer {
            id: Qid::Talk,
            value: None
        }
    );
    assert_eq!(
        read(r#"{"act":"set","key":"textSize","value":{"t":"pct","v":130}}"#),
        Act::Set {
            key: Key::TextSize,
            value: Value::Pct(130)
        }
    );
    assert_eq!(read(r#"{"act":"handBackAll"}"#), Act::HandBackAll);
}
