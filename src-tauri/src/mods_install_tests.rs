use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use nyx_core::game_profile::Profile;
use nyx_core::mods::{allowlist, Download, ModFile, Source};
use zip::write::{SimpleFileOptions, ZipWriter};

use super::*;

/// The sheet store is one per app; tests that park a sheet take turns.
static SERIAL: Mutex<()> = Mutex::new(());

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("gh-mods-install-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let mut z = ZipWriter::new(File::create(path).unwrap());
    for (name, bytes) in entries {
        z.start_file(*name, SimpleFileOptions::default()).unwrap();
        z.write_all(bytes).unwrap();
    }
    z.finish().unwrap();
}

fn file(id: &str, version: &str, download: Download) -> ModFile {
    ModFile {
        id: id.into(),
        name: format!("Main file {version}"),
        file_name: "better-crops.zip".into(),
        version: version.into(),
        size: 0,
        hash: None,
        download,
        game_versions: Vec::new(),
        deps: vec!["SMAPI".into()],
        primary: true,
        uploaded: 0,
    }
}

/// A Stardew Valley folder with one mod the app didn't put there.
fn stardew(base: &Path) -> Target {
    let game_dir = base.join("Stardew Valley");
    std::fs::create_dir_all(game_dir.join("Mods/Other")).unwrap();
    std::fs::write(game_dir.join("Mods/Other/keep.txt"), b"theirs").unwrap();
    Target {
        layout: layout_for(allowlist::by_id("stardew").unwrap()).unwrap(),
        root: game_dir.clone(),
        game_dir,
        build: None,
        running: Arc::new(|| None),
    }
}

fn plan_zip(
    base: &Path,
    t: &Target,
    entries: &[(&str, &[u8])],
    version: &str,
) -> Result<Sheet, String> {
    let staging = base.join(format!("staging-{version}"));
    plan_at(base, t, &staging, entries, version)
}

fn plan_at(
    base: &Path,
    t: &Target,
    staging: &Path,
    entries: &[(&str, &[u8])],
    version: &str,
) -> Result<Sheet, String> {
    let config = base.join("config");
    let zip = base.join(format!("download-{version}.zip"));
    write_zip(&zip, entries);
    std::fs::create_dir_all(staging).unwrap();
    let entry = allowlist::by_id("stardew").unwrap();
    prepare(
        &config,
        t,
        entry,
        &Profile::default(),
        Source::Nexus,
        ("2100", "Better Crops"),
        &file(
            "7",
            version,
            Download::Direct("https://example.invalid/x".into()),
        ),
        &zip,
        staging,
    )
}

fn files_under(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(root: &Path, d: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                out.push(
                    p.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn install_writes_exactly_the_planned_files_and_uninstall_puts_the_folder_back() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let base = temp("roundtrip");
    let t = stardew(&base);
    let config = base.join("config");
    let sheet = plan_zip(
        &base,
        &t,
        &[
            ("BetterCrops/manifest.json", b"{}"),
            ("BetterCrops/BetterCrops.dll", b"dll"),
        ],
        "1.0.0",
    )
    .unwrap();
    let view = park(sheet);
    assert_eq!(view.title, "Install Better Crops 1.0.0?");
    assert_eq!(view.primary, "Install");
    assert_eq!(
        view.lists,
        vec![SheetList {
            title: "Adds (2)".into(),
            rows: vec![
                "Mods/BetterCrops/BetterCrops.dll".into(),
                "Mods/BetterCrops/manifest.json".into(),
            ],
        }]
    );
    // The sheet is only shown: nothing is in the game folder yet.
    assert_eq!(files_under(&t.game_dir), vec!["Mods/Other/keep.txt"]);

    let done = confirm(&config, view.token).unwrap();
    assert_eq!(
        done,
        "Better Crops 1.0.0 is in. Uninstall puts every file back."
    );
    assert_eq!(
        files_under(&t.game_dir),
        vec![
            "Mods/BetterCrops/BetterCrops.dll",
            "Mods/BetterCrops/manifest.json",
            "Mods/Other/keep.txt",
        ]
    );
    // The token was used up.
    assert!(confirm(&config, view.token).is_err());

    let ours = engine::installed(&config, Some("stardew"));
    assert_eq!(ours.len(), 1);
    assert_eq!(ours[0].mod_key, "nexus:2100");
    assert_eq!(ours[0].version, "1.0.0");

    let remove = remove_sheet(&config, "stardew", "nexus:2100", None, Arc::new(|| None)).unwrap();
    let view = park(remove);
    assert_eq!(view.title, "Uninstall Better Crops?");
    assert_eq!(view.lists[0].title, "Deletes (2)");
    assert_eq!(files_under(&t.game_dir).len(), 3);
    let done = confirm(&config, view.token).unwrap();
    assert_eq!(done, "Better Crops is out; the folder is as it was.");
    assert_eq!(files_under(&t.game_dir), vec!["Mods/Other/keep.txt"]);
    assert!(engine::installed(&config, Some("stardew")).is_empty());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_new_version_is_an_update_and_replaces_the_old_files() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let base = temp("update");
    let t = stardew(&base);
    let config = base.join("config");
    let v1 = park(plan_zip(&base, &t, &[("BetterCrops/a.json", b"1")], "1.0.0").unwrap());
    confirm(&config, v1.token).unwrap();
    let v2 = park(plan_zip(&base, &t, &[("BetterCrops/b.json", b"2")], "1.1.0").unwrap());
    assert_eq!(v2.title, "Update Better Crops 1.1.0?");
    assert_eq!(v2.primary, "Update");
    assert_eq!(v2.lists[0].title, "The installed version comes out first");
    confirm(&config, v2.token).unwrap();
    assert_eq!(
        files_under(&t.game_dir),
        vec!["Mods/BetterCrops/b.json", "Mods/Other/keep.txt"]
    );
    assert_eq!(
        engine::installed(&config, Some("stardew"))[0].version,
        "1.1.0"
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn reparking_two_sheets_for_the_same_mod_keeps_the_new_staging() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let base = temp("repark");
    let t = stardew(&base);
    let config = base.join("config");
    let key = mod_key(Source::Nexus, "2100");

    let first_staging = staging_for(&config, &key);
    let first = plan_at(
        &base,
        &t,
        &first_staging,
        &[("BetterCrops/a.json", b"1")],
        "1.0.0",
    )
    .unwrap();
    park(first);
    assert!(first_staging.is_dir());

    let second_staging = staging_for(&config, &key);
    let second = plan_at(
        &base,
        &t,
        &second_staging,
        &[("BetterCrops/b.json", b"2")],
        "1.1.0",
    )
    .unwrap();
    let view = park(second);
    assert!(
        second_staging.is_dir(),
        "re-parking the same mod deleted the new staging"
    );
    let done = confirm(&config, view.token).unwrap();
    assert_eq!(
        done,
        "Better Crops 1.1.0 is in. Uninstall puts every file back."
    );
    assert_eq!(
        files_under(&t.game_dir),
        vec!["Mods/BetterCrops/b.json", "Mods/Other/keep.txt"]
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_failed_replan_does_not_wipe_the_parked_staging() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let base = temp("failed-replan");
    let t = stardew(&base);
    let config = base.join("config");
    let key = mod_key(Source::Nexus, "2100");

    let parked = staging_for(&config, &key);
    let sheet = plan_at(&base, &t, &parked, &[("BetterCrops/a.json", b"1")], "1.0.0").unwrap();
    let view = park(sheet);
    assert!(parked.join("files").is_dir());

    // `plan_job` wipes only its own staging path when a later plan fails.
    let next = staging_for(&config, &key);
    let _ = std::fs::remove_dir_all(&next);
    assert!(
        parked.is_dir() && parked.join("files").is_dir(),
        "a failed re-plan deleted the parked staging"
    );
    cancel(view.token);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn cancel_writes_nothing_and_drops_the_staged_files() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let base = temp("cancel");
    let t = stardew(&base);
    let view = park(plan_zip(&base, &t, &[("BetterCrops/a.json", b"1")], "1.0.0").unwrap());
    assert!(base.join("staging-1.0.0").is_dir());
    cancel(view.token);
    assert!(!base.join("staging-1.0.0").exists());
    assert_eq!(
        confirm(&base.join("config"), view.token),
        Err("That sheet is gone. Start again.".into())
    );
    assert_eq!(files_under(&t.game_dir), vec!["Mods/Other/keep.txt"]);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn an_anti_cheat_file_is_refused() {
    let base = temp("anticheat");
    let t = stardew(&base);
    let err = match plan_zip(&base, &t, &[("NoEAC/EasyAntiCheat/x.dll", b"x")], "1.0.0") {
        Err(e) => e,
        Ok(_) => panic!("an anti-cheat file was planned"),
    };
    assert!(err.starts_with("Nyx Agent won't install this:"), "{err}");
    assert!(err.contains("can get the account banned"), "{err}");
    assert_eq!(files_under(&t.game_dir), vec!["Mods/Other/keep.txt"]);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_path_that_climbs_out_of_the_archive_is_refused() {
    let base = temp("traversal");
    let t = stardew(&base);
    assert!(plan_zip(&base, &t, &[("../x", b"x")], "1.0.0").is_err());
    assert!(!base.join("x").exists());
    assert!(!base.join("staging-1.0.0/x").exists());
    assert_eq!(files_under(&t.game_dir), vec!["Mods/Other/keep.txt"]);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn the_pickup_finds_the_browser_download() {
    let base = temp("pickup");
    std::fs::write(base.join("better-crops.zip"), b"zipbytes").unwrap();
    std::fs::write(base.join("unrelated.zip"), b"zipbytes").unwrap();
    let p = Pickup {
        game: "stardew".into(),
        key: "nexus:2100".into(),
        file_name: "better-crops.zip".into(),
        size: 8,
        since: SystemTime::now() - Duration::from_secs(60),
    };
    assert_eq!(
        find_download(&base, &p),
        Some(base.join("better-crops.zip"))
    );
    let wrong_size = Pickup {
        size: 9,
        ..p.clone()
    };
    assert_eq!(find_download(&base, &wrong_size), None);
    let later = Pickup {
        since: SystemTime::now() + Duration::from_secs(3600),
        ..p
    };
    assert_eq!(find_download(&base, &later), None);
    let _ = std::fs::remove_dir_all(&base);
}

fn manifest(key: &str, version: &str) -> Manifest {
    Manifest {
        game: "stardew".into(),
        mod_key: key.into(),
        name: "Better Crops".into(),
        version: version.into(),
        state: nyx_core::mods::install::State::Installed,
        root: PathBuf::from("game"),
        files: Vec::new(),
        dirs: vec!["Mods/BetterCrops".into()],
        build: None,
        at: 0,
        offline_only: None,
    }
}

#[test]
fn each_file_offers_what_the_cabin_offers() {
    let direct = file(
        "7",
        "1.1.0",
        Download::Direct("https://cdn.invalid/a.zip".into()),
    );
    let browser = file(
        "8",
        "1.1.0",
        Download::Browser("https://site.invalid/f/8".into()),
    );
    let steam = file("9", "1.1.0", Download::Steam(42));
    let key = "nexus:2100";
    assert_eq!(offer(&direct, key, &[], false), Offer::Install);
    assert_eq!(offer(&direct, key, &[], true), Offer::Blocked);
    assert_eq!(
        offer(&browser, key, &[], false),
        Offer::Browser {
            url: "https://site.invalid/f/8".into()
        }
    );
    assert_eq!(
        offer(&steam, key, &[], true),
        Offer::Steam {
            url: nyx_core::mods::workshop::item_url("42")
        }
    );
    let old = [manifest(key, "1.0.0")];
    assert_eq!(
        offer(&direct, key, &old, false),
        Offer::Update {
            was: "1.0.0".into()
        }
    );
    let same = [manifest(key, "1.1.0")];
    assert_eq!(offer(&direct, key, &same, false), Offer::Installed);
    let json = serde_json::to_value(Offer::Update {
        was: "1.0.0".into(),
    })
    .unwrap();
    assert_eq!(json, serde_json::json!({"kind": "update", "was": "1.0.0"}));
}

#[test]
fn the_drawer_lists_files_with_their_line_and_what_the_main_file_needs() {
    let mut f = file(
        "7",
        "1.1.0",
        Download::Browser("https://site.invalid/f/7".into()),
    );
    f.size = 4_200_000;
    let p = Pickup {
        game: "stardew".into(),
        key: "nexus:2100".into(),
        file_name: "better-crops.zip".into(),
        size: 0,
        since: SystemTime::now(),
    };
    let (rows, needs) = drawer_rows(
        &[f.clone()],
        ("stardew", "nexus:2100"),
        &[],
        false,
        Some(&p),
    );
    assert_eq!(rows[0].name, "Main file 1.1.0");
    assert_eq!(rows[0].line, "1.1.0 · 4.2 MB · download on the site");
    assert!(rows[0].waiting);
    // The same Nexus id in another game is another mod: it isn't waiting.
    let (other, _) = drawer_rows(&[f], ("skyrimse", "nexus:2100"), &[], false, Some(&p));
    assert!(!other[0].waiting);
    assert_eq!(needs, vec!["SMAPI".to_string()]);
    assert_eq!(size_label(880_000), "880 KB");
}

#[test]
fn installed_lists_ours_once_and_keeps_the_rest() {
    let view = installed_view(
        vec![
            manifest("nexus:2100", "1.0.0"),
            manifest("modrinth:AANobbMI", "0.6.0"),
            manifest("unknown:99", "0.1.0"),
            manifest("malformed", "0.1.0"),
        ],
        vec![
            OtherRow {
                name: "BetterCrops".into(),
                detail: "addon".into(),
                link: None,
            },
            OtherRow {
                name: "Workshop item 5".into(),
                detail: "1.0 MB, from Steam Workshop".into(),
                link: Some("https://steamcommunity.com/sharedfiles/filedetails/?id=5".into()),
            },
        ],
    );
    assert_eq!(view.ours[0].key, "nexus:2100");
    assert_eq!(view.ours[0].source, Some("nexus"));
    assert_eq!(view.ours[0].source_label, Some("Nexus Mods"));
    assert_eq!(view.ours[0].mod_id.as_deref(), Some("2100"));
    assert_eq!(view.ours[0].version, "1.0.0");

    assert_eq!(view.ours[1].source, Some("modrinth"));
    assert_eq!(view.ours[1].source_label, Some("Modrinth"));
    assert_eq!(view.ours[1].mod_id.as_deref(), Some("AANobbMI"));

    assert_eq!(view.ours[2].source, None);
    assert_eq!(view.ours[2].source_label, None);
    assert_eq!(view.ours[2].mod_id, None);

    assert_eq!(view.ours[3].source, None);
    assert_eq!(view.ours[3].mod_id, None);

    assert_eq!(view.others.len(), 1);
    assert_eq!(view.others[0].name, "Workshop item 5");
}

#[test]
fn split_mod_key_roundtrips_all_sources_and_rejects_bad_keys() {
    for src in Source::ALL {
        let key = mod_key(src, "mod-42:v1");
        assert_eq!(split_mod_key(&key), Some((src, "mod-42:v1")));
    }
    assert_eq!(split_mod_key("nexus:"), None);
    assert_eq!(split_mod_key(":2100"), None);
    assert_eq!(split_mod_key("bogus:2100"), None);
    assert_eq!(split_mod_key("2100"), None);
}

#[test]
fn a_running_game_must_close_first() {
    let base = temp("running");
    std::fs::write(base.join("StardewValley.exe"), b"").unwrap();
    let procs = vec![("stardewvalley.exe".to_string(), String::new())];
    assert_eq!(
        running_line(&procs, "Stardew Valley", Some(413150), &base, false),
        Some("Close Stardew Valley first.".into())
    );
    let idle = vec![("bash".to_string(), "bash".to_string())];
    assert_eq!(
        running_line(&idle, "Stardew Valley", Some(413150), &base, false),
        None
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn games_the_app_does_not_write_say_why() {
    let rimworld = allowlist::by_id("rimworld").unwrap();
    assert_eq!(
        layout_for(rimworld).err(),
        Some("Steam installs Workshop items: subscribe in Steam.".into())
    );
}

/// Answers Modrinth and Nexus with canned bodies.
struct Canned;

impl nyx_core::mods::Fetch for Canned {
    fn send(&self, req: &Request) -> Result<nyx_core::mods::Reply, SourceError> {
        let fixture = |name: &str| {
            std::fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../crates/nyx-core/tests/fixtures/mods")
                    .join(name),
            )
            .unwrap()
        };
        let build = |id: &str, loader: &str, game: &str| {
            serde_json::json!({
                "id": id, "name": id, "version_number": "1.0", "loaders": [loader],
                "game_versions": [game],
                "files": [{ "url": "https://cdn.modrinth.com/x.jar", "filename": format!("{id}.jar"), "primary": true, "size": 2000 }],
            })
        };
        let body = if req.url.contains("/version") {
            serde_json::json!([
                build("neo", "neoforge", "1.21.1"),
                build("fab", "fabric", "1.20.1")
            ])
            .to_string()
        } else if req.url.contains("/v2/project/") {
            fixture("modrinth_project.json")
        } else if req.body.as_deref().is_some_and(|b| b.contains("modFiles")) {
            fixture("nexus_files.json").replace(
                "SkyUI_5_2_SE-12604-5-2SE.7z",
                "be/db/9d/bedb9d00-0000-4000-8000-000000000000",
            )
        } else {
            fixture("nexus_search.json")
        };
        Ok(nyx_core::mods::Reply::ok(&body))
    }
}

fn canned(dir: &Path) -> ModClient {
    ModClient::new(Box::new(Canned), dir, nyx_core::mods::Keys::default())
}

fn game(id: &str) -> ModGame {
    ModGame {
        entry: allowlist::by_id(id).unwrap(),
        last_played: 0,
        playtime_min: 0,
        installs: Vec::new(),
    }
}

#[test]
fn minecraft_offers_only_files_for_its_loader_and_version() {
    let base = temp("minecraft");
    let c = canned(&base);
    let mc = base.join(".minecraft");
    std::fs::create_dir_all(mc.join("versions").join("fabric-loader-0.15.11-1.20.1")).unwrap();
    let which = ("minecraft", Source::Modrinth, "AANobbMI");
    let got = offered(&c, which, Some(&mc), 0).unwrap();
    let (mut rows, _) = drawer_rows(&got.files, ("minecraft", "k"), &[], false, None);
    label_rows(&mut rows, &got);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "fab");
    assert_eq!(rows[0].line, "1.0 · 2 KB · Fabric · Minecraft 1.20.1");

    let entry = game("minecraft").entry;
    let ask = |dir: &Path| {
        crate::mods_agent::prepare_request_for(
            &c,
            game("minecraft"),
            Source::Modrinth,
            ("AANobbMI", None),
            false,
            None,
            Some(dir),
            0,
        )
    };
    let (text, r) = ask(&mc).unwrap();
    assert_eq!(r.f.id, "fab");
    assert!(
        text.contains("File fab.jar, 2 KB, Fabric · Minecraft 1.20.1, from Modrinth"),
        "{text}"
    );
    let detail = |dir: &Path| {
        crate::mods_agent::detail_text_for(
            &c,
            entry,
            Source::Modrinth,
            "AANobbMI",
            false,
            Some(dir),
            0,
        )
        .unwrap()
    };
    let text = detail(&mc);
    assert!(
        text.contains("- file fab: fab 1.0, 2 KB, Fabric · Minecraft 1.20.1;"),
        "{text}"
    );
    assert!(!text.contains("file neo"), "{text}");

    let other = base.join("other");
    std::fs::create_dir_all(other.join("versions").join("1.12.2-forge-14.23.5.2860")).unwrap();
    let why = "This mod has no file for Forge 1.12.2.";
    assert_eq!(ask(&other).unwrap_err(), why);
    assert!(detail(&other).ends_with(&format!("Files: {why}")));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_storage_key_is_shown_by_the_files_name() {
    let base = temp("storage-key");
    let (text, r) = crate::mods_agent::prepare_request(
        &canned(&base),
        game("skyrimse"),
        Source::Nexus,
        ("12604", Some("100")),
        false,
        None,
        0,
    )
    .unwrap();
    assert!(
        r.f.file_name.starts_with("be/db/9d/"),
        "pickup keeps the key"
    );
    assert!(text.contains("? File SkyUI main, 2.4 MB, from "), "{text}");
    let v = requested_view((1, &r), &[], None, None);
    assert!(
        v.line.starts_with("SkyUI main · 5.2SE · 2.4 MB"),
        "{}",
        v.line
    );

    let p = Pickup {
        game: "skyrimse".into(),
        key: "nexus:12604".into(),
        file_name: r.f.file_name.clone(),
        size: r.f.size,
        since: SystemTime::now(),
    };
    assert_eq!(
        missing_download(&p, Some(&r.f), "SkyUI"),
        "SkyUI main isn't in Downloads yet. Let the download finish, then try again."
    );
    assert_eq!(
        missing_download(&p, None, "SkyUI"),
        "SkyUI isn't in Downloads yet. Let the download finish, then try again."
    );
    let plain = Pickup {
        file_name: "better-crops.zip".into(),
        ..p
    };
    assert_eq!(
        missing_download(&plain, None, "SkyUI"),
        "better-crops.zip isn't in Downloads yet. Let the download finish, then try again."
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(not(windows))]
#[test]
fn the_install_sheet_turns_on_a_plugin_in_the_proton_prefix() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let base = temp("plugins");
    let config = base.join("config");
    let apps = base.join("steamapps");
    let game_dir = apps.join("common").join("Skyrim Special Edition");
    std::fs::create_dir_all(game_dir.join("Data")).unwrap();
    let t = Target {
        layout: Layout::Data,
        root: game_dir.join("Data"),
        game_dir,
        build: None,
        running: Arc::new(|| None),
    };
    let zip = base.join("sky.zip");
    write_zip(&zip, &[("BetterSky.esp", b"plugin")]);
    let plan = || {
        let staging = base.join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        prepare(
            &config,
            &t,
            allowlist::by_id("skyrimse").unwrap(),
            &Profile::default(),
            Source::Nexus,
            ("1", "Better Sky"),
            &file(
                "7",
                "1.0",
                Download::Browser("https://example.invalid".into()),
            ),
            &zip,
            &staging,
        )
        .unwrap()
    };
    let early = plan().view(1);
    assert!(
        early
            .notes
            .iter()
            .any(|n| n.contains("Start the game once")),
        "{:?}",
        early.notes
    );

    let local = apps.join("compatdata/489830/pfx/drive_c/users/steamuser/AppData/Local");
    std::fs::create_dir_all(&local).unwrap();
    let list = local.join("Skyrim Special Edition").join("Plugins.txt");
    let view = park(plan());
    assert_eq!(
        view.lists[1],
        SheetList {
            title: "Turns on in the game's plugin list (1)".into(),
            rows: vec!["BetterSky.esp".into()],
        }
    );
    assert!(!list.exists());
    confirm(&config, view.token).unwrap();
    assert_eq!(
        std::fs::read_to_string(&list).unwrap(),
        "*BetterSky.esp\r\n"
    );
    let view = park(remove_sheet(&config, "skyrimse", "nexus:1", None, Arc::new(|| None)).unwrap());
    confirm(&config, view.token).unwrap();
    assert!(!list.exists());
    let _ = std::fs::remove_dir_all(&base);
}
