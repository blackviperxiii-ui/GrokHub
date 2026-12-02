use std::path::{Path, PathBuf};
use std::sync::Arc;

use grokhub_agent::harness::{use_key_store_for, MemoryKeyStore};
use grokhub_agent::indexers::paths::HostOs;
use grokhub_core::scheduler_lease::{write_lease, LeaseOwner, SchedulerLease};

use super::*;

/// 2026-10-07 12:00 UTC.
const NOON: u64 = 1_791_374_400_000;
const PID: u32 = 4242;
const HOME: &str = "/home/you";

struct Dir(PathBuf);

impl std::ops::Deref for Dir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let root = std::env::temp_dir().join(format!(
        "shell-indexers-{name}-{}-{}",
        std::process::id(),
        grokhub_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    use_key_store_for(&root, Arc::new(MemoryKeyStore::new()));
    Dir(root)
}

struct Power(bool);

impl PowerSource for Power {
    fn on_battery(&self) -> bool {
        self.0
    }
}

/// Isolated platform directories rooted inside the test temp dir so the
/// indexer tests never read the host machine's home or system applications.
fn dirs(config: &Path) -> PlatformDirs {
    let home = config.join("home");
    PlatformDirs {
        os: HostOs::Linux,
        home: Some(home.clone()),
        appdata: None,
        local_appdata: None,
        program_data: None,
        config_home: Some(home.join(".config")),
        data_home: Some(home.join(".local").join("share")),
        system_data: Vec::new(),
    }
}

/// A notes folder with one file and a granted `files` scope on it.
fn granted_notes(config: &Path) -> PathBuf {
    let notes = config.join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(
        notes.join("plan.md"),
        "# Zebra Plan Fixture\n\nbody\n## Budget Fixture\n",
    )
    .unwrap();
    let said = crate::scopes::allow(
        config,
        Some(Path::new(HOME)),
        "files",
        &notes.display().to_string(),
    );
    assert!(said.starts_with("Files in notes allowed."), "{said}");
    notes
}

/// One fixture `.desktop` app under the isolated home and a granted `apps` scope.
fn granted_apps(config: &Path) {
    let apps = config
        .join("home")
        .join(".local")
        .join("share")
        .join("applications");
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::write(
        apps.join("zebra.desktop"),
        "[Desktop Entry]\nType=Application\nName=Zebra Fixture\n",
    )
    .unwrap();
    let said = crate::scopes::allow(config, Some(Path::new(HOME)), "apps", "");
    assert!(said.starts_with("Installed apps allowed."), "{said}");
}

fn look(driver: &mut Driver, config: &Path, now: u64, busy: bool, battery: bool) -> Step {
    let dirs = dirs(config);
    let power = Power(battery);
    driver.step(
        &Cx {
            config_dir: config,
            pid: PID,
            now,
            offset_min: Some(0),
            busy,
        },
        &Machine {
            power: &power,
            fs: &RealFs,
            probe: &OsProbe,
            dirs: &dirs,
        },
    )
}

/// Chat opens `id`, as the window's chat load does.
fn open_chat(config: &Path, id: &str) {
    let mut settings = crate::settings::load(config);
    settings.last_chat = id.into();
    crate::settings::save(config, &settings).unwrap();
}

fn facts(config: &Path) -> usize {
    grokhub_agent::indexers::ScopeIndex::load(config)
        .facts
        .values()
        .map(Vec::len)
        .sum()
}

#[test]
fn a_granted_folder_is_read_once_and_permissions_shows_it() {
    let config = dir("read");
    granted_notes(&config);
    let mut driver = Driver::default();
    let first = look(&mut driver, &config, NOON, false, false);
    let Step::Ticked(TickOutcome::Ran { kind, written, .. }) = &first else {
        panic!("expected a read, got {first:?}");
    };
    // Folder grants are for task access, not writing About you memories (#2449).
    assert_eq!((*kind, *written), ("files", 0));
    assert!(!first.learned());
    assert_eq!(facts(&config), 0);
    let shown = crate::scopes::view(&config, NOON);
    let files = shown.rows.iter().find(|r| r.kind == "files").unwrap();
    assert_eq!(files.granted.len(), 1);
    assert!(files.granted[0].learned.lines.is_empty());

    // The scope was just visited: nothing is due for 10 minutes.
    let next = look(&mut driver, &config, NOON + 60_000, false, false);
    assert_eq!(next, Step::Ticked(TickOutcome::Idle));
    assert!(!next.learned());
}

#[test]
fn a_granted_apps_scope_is_read_once_and_permissions_shows_it() {
    let config = dir("read-apps");
    granted_apps(&config);
    let mut driver = Driver::default();
    let first = look(&mut driver, &config, NOON, false, false);
    let Step::Ticked(TickOutcome::Ran { kind, written, .. }) = &first else {
        panic!("expected a read, got {first:?}");
    };
    assert_eq!((*kind, *written), ("apps", 1));
    assert!(first.learned());
    assert_eq!(facts(&config), 1);
    let shown = crate::scopes::view(&config, NOON);
    let apps = shown.rows.iter().find(|r| r.kind == "apps").unwrap();
    assert_eq!(
        apps.granted[0].learned.lines,
        vec!["Installed app: Zebra Fixture".to_string()]
    );

    // The scope was just read: nothing is due for 10 minutes.
    let next = look(&mut driver, &config, NOON + 60_000, false, false);
    assert_eq!(next, Step::Ticked(TickOutcome::Idle));
    assert!(!next.learned());
}

#[test]
fn each_hold_reads_nothing() {
    let config = dir("holds");
    granted_apps(&config);
    let mut driver = Driver::default();
    assert_eq!(
        look(&mut driver, &config, NOON, true, false),
        Step::Held(Hold::Busy)
    );
    open_chat(&config, &grokhub_agent::scratch::shell_id(true, "1"));
    assert_eq!(
        look(&mut driver, &config, NOON, false, false),
        Step::Held(Hold::Scratch)
    );
    // Back in a plain chat, even with the scratch chat's turn saved last.
    {
        let _config = grokhub_agent::perm::ConfigGuard::set(&*config);
        let say = |role: &str, text: &str| grokhub_agent::InputItem::Message {
            role: role.into(),
            content: vec![grokhub_agent::ContentPart::InputText(text.into())],
        };
        grokhub_agent::record_turn(
            &grokhub_agent::scratch::shell_id(true, "1"),
            HOME,
            "grok-test",
            &[say("user", "try this"), say("assistant", "Done.")],
            &grokhub_agent::Usage::default(),
            "",
            "try this",
        )
        .unwrap();
    }
    open_chat(&config, &grokhub_agent::scratch::shell_id(false, "1"));

    std::fs::write(
        config.join(grokhub_core::desktop_mcp::HALT_STAMP_FILE),
        (NOON - 60_000).to_string(),
    )
    .unwrap();
    assert_eq!(
        look(&mut driver, &config, NOON, false, false),
        Step::Held(Hold::Halted)
    );
    std::fs::remove_file(config.join(grokhub_core::desktop_mcp::HALT_STAMP_FILE)).unwrap();

    write_lease(
        &config,
        &SchedulerLease {
            owner: LeaseOwner::Cabin,
            pid: 99,
            beat_ms: NOON - 1_000,
        },
    )
    .unwrap();
    assert_eq!(
        look(&mut driver, &config, NOON, false, false),
        Step::Held(Hold::CabinOpen)
    );
    std::fs::remove_file(config.join(grokhub_core::scheduler_lease::LEASE_FILE)).unwrap();

    let dirs = dirs(&config);
    let no_clock = driver.step(
        &Cx {
            config_dir: &config,
            pid: PID,
            now: NOON,
            offset_min: None,
            busy: false,
        },
        &Machine {
            power: &Power(false),
            fs: &RealFs,
            probe: &OsProbe,
            dirs: &dirs,
        },
    );
    assert_eq!(no_clock, Step::Held(Hold::NoClock));
    assert_eq!(facts(&config), 0, "a held look reads nothing");

    // Nothing holds now, and the first read happens.
    let read = look(&mut driver, &config, NOON, false, false);
    assert!(read.learned(), "{read:?}");
    assert_eq!(facts(&config), 1);
}

#[test]
fn battery_and_quiet_hours_come_from_the_scheduler() {
    let config = dir("quiet");
    granted_apps(&config);
    let mut driver = Driver::default();
    assert_eq!(
        look(&mut driver, &config, NOON, false, true),
        Step::Ticked(TickOutcome::OnBattery)
    );
    let mut settings = crate::settings::load(&config);
    settings.behavior.quiet_start = "11:00".into();
    settings.behavior.quiet_end = "13:00".into();
    crate::settings::save(&config, &settings).unwrap();
    assert_eq!(
        look(&mut driver, &config, NOON, false, false),
        Step::Ticked(TickOutcome::QuietHours)
    );
    assert_eq!(facts(&config), 0);
    // 13:30 is past quiet hours.
    let later = look(&mut driver, &config, NOON + 90 * 60_000, false, false);
    assert!(later.learned(), "{later:?}");
    assert_eq!(facts(&config), 1);
}

#[test]
fn only_written_facts_count_as_learned() {
    let ran = |written| {
        Step::Ticked(TickOutcome::Ran {
            kind: "files",
            written,
            known: 0,
            stopped: false,
            tables: vec![],
        })
    };
    assert!(ran(2).learned());
    assert!(!ran(0).learned());
    assert!(!Step::Ticked(TickOutcome::Paused("locked".into())).learned());
    assert!(!Step::Held(Hold::Busy).learned());
}
