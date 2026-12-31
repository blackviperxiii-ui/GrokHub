use super::*;
use nyx_core::release_verify::ReleaseAsset;

fn v(s: &str) -> Version {
    Version::parse(s).expect("semver")
}

#[test]
fn the_running_version_carries_the_beta_number() {
    assert_eq!(running_version("3.5.0", Channel::Beta, 47), "3.5.0-beta.47");
    assert_eq!(running_version("3.5.0", Channel::Stable, 47), "3.5.0");
    assert!(Version::parse(&version()).is_ok());
}

#[test]
fn only_a_newer_build_is_offered_unless_the_channel_changed() {
    assert!(offer(&v("3.5.0-beta.48"), &v("3.5.0-beta.47"), false));
    assert!(!offer(&v("3.5.0-beta.47"), &v("3.5.0-beta.47"), false));
    assert!(!offer(&v("3.5.0-beta.46"), &v("3.5.0-beta.47"), false));
    // A beta of 3.5.0 is older than 3.5.0 itself.
    assert!(!offer(&v("3.5.0-beta.48"), &v("3.5.0"), false));
    assert!(offer(&v("3.5.0-beta.48"), &v("3.5.0"), true));
    assert!(offer(&v("3.4.9"), &v("3.5.0-beta.48"), true));
    assert!(!offer(&v("3.5.0"), &v("3.5.0"), true));
}

fn release(url: &str) -> Release {
    Release {
        tag: "v3.5.0-beta.48".into(),
        prerelease: true,
        draft: false,
        created: "2026-11-01T03:00:00Z".into(),
        assets: vec![ReleaseAsset {
            name: MANIFEST_NAME.into(),
            url: url.into(),
        }],
    }
}

#[test]
fn the_manifest_comes_only_from_this_repos_releases() {
    let good =
        "https://github.com/blackviperxiii-ui/GrokHub/releases/download/v3.5.0-beta.48/latest.json";
    let renamed =
        "https://github.com/blackviperxiii-ui/Nyx-Agent/releases/download/v3.5.0-beta.48/latest.json";
    assert_eq!(manifest_url(&release(good)), Ok(good.to_string()));
    assert_eq!(manifest_url(&release(renamed)), Ok(renamed.to_string()));
    assert_eq!(
        manifest_url(&release(
            "https://example.org/blackviperxiii-ui/GrokHub/releases/download/v3.5.0-beta.48/latest.json"
        )),
        Err("the update manifest isn't from Nyx Agent's GitHub releases".to_string())
    );
    let mut none = release(good);
    none.assets.clear();
    assert_eq!(
        manifest_url(&none),
        Err("v3.5.0-beta.48 has no update manifest".to_string())
    );
}

#[test]
fn the_appimage_the_deb_the_mac_app_and_the_windows_installer_update_themselves() {
    let dir = std::env::temp_dir().join(format!("shell-update-updatable-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let clone = dir.join("my-clone");
    std::fs::create_dir_all(&clone).expect("clone");

    let bin = Path::new("/home/user/.local/bin/grokhub-shell");
    let usr = Path::new("/usr/bin/grokhub-shell");
    // Prebuilt user install (no clone receipt): AppImage path, including Arch.
    assert!(updatable("linux", None, false, bin, &dir));
    assert!(updatable("linux", Some(""), false, bin, &dir));
    assert!(updatable(
        "linux",
        Some("/home/user/Apps/loadout.AppImage"),
        false,
        bin,
        &dir
    ));
    // The .deb build, where the package put it.
    assert!(updatable("linux", None, true, usr, &dir));
    // A .deb-stamped binary copied somewhere else isn't the package's unless
    // it's a prebuilt user install (no clone receipt).
    assert!(updatable("linux", None, true, bin, &dir));
    // An AUR or clone build under /usr isn't stamped .deb.
    assert!(!updatable("linux", None, false, usr, &dir));
    // A from-source user install keeps the clone receipt and does not
    // replace itself with the AppImage.
    std::fs::write(dir.join("source"), format!("{}\n", clone.display())).expect("receipt");
    assert!(!updatable("linux", None, false, bin, &dir));
    assert!(!updatable("linux", Some(""), false, bin, &dir));
    // $APPIMAGE still wins even with a receipt (the running file is the AppImage).
    assert!(updatable(
        "linux",
        Some("/home/user/.local/bin/grokhub-shell"),
        false,
        bin,
        &dir
    ));
    assert_eq!(
        manifest_target("linux", None, bin, &dir, "x86_64"),
        None,
        "clone install must not force the AppImage target"
    );
    let _ = std::fs::remove_file(dir.join("source"));
    assert_eq!(
        manifest_target("linux", None, bin, &dir, "x86_64"),
        Some("linux-x86_64-appimage")
    );
    assert_eq!(
        manifest_target(
            "linux",
            Some("/home/user/Apps/loadout.AppImage"),
            bin,
            &dir,
            "x86_64"
        ),
        Some("linux-x86_64-appimage")
    );
    assert_eq!(manifest_target("linux", None, usr, &dir, "x86_64"), None);
    assert!(updatable(
        "windows",
        None,
        false,
        Path::new(r"C:\Users\user\AppData\Local\GrokHub Shell\grokhub-shell.exe"),
        &dir
    ));
    assert!(updatable(
        "macos",
        None,
        false,
        Path::new("/Applications/GrokHub Shell.app/Contents/MacOS/grokhub-shell"),
        &dir
    ));
    assert!(!updatable(
        "macos",
        None,
        false,
        Path::new("/Users/user/src/target/release/grokhub-shell"),
        &dir
    ));
    assert!(!updatable("android", None, false, bin, &dir));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unstamped_windows_build_takes_the_nsis_entry() {
    // release.yml bundles Windows with --no-binary-patching, so the exe has no
    // bundle type; the key must not depend on one, or on $APPIMAGE or a
    // clone receipt.
    let dir = std::env::temp_dir().join(format!("shell-update-win-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let exe = Path::new("C:/Users/user/AppData/Local/Nyx Agent/nyx-agent.exe");
    assert_eq!(
        manifest_target("windows", None, exe, &dir, "x86_64"),
        Some("windows-x86_64-nsis")
    );
    assert_eq!(
        manifest_target(
            "windows",
            Some("/home/user/Apps/loadout.AppImage"),
            exe,
            &dir,
            "x86_64"
        ),
        Some("windows-x86_64-nsis")
    );
    std::fs::write(dir.join("source"), format!("{}\n", dir.display())).expect("receipt");
    assert_eq!(
        manifest_target("windows", None, exe, &dir, "x86_64"),
        Some("windows-x86_64-nsis")
    );
    // macOS keeps the stamped bundle type.
    assert_eq!(manifest_target("macos", None, exe, &dir, "x86_64"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_check_shows_on_the_updates_view_until_one_works() {
    let dir = std::env::temp_dir().join(format!("shell-update-failed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    record_check::<()>(&Err(
        "that release has no update for this computer yet".into()
    ));
    assert_eq!(
        UpdateView::now(&dir).check_failed.as_deref(),
        Some("that release has no update for this computer yet")
    );
    record_check(&Ok(()));
    assert_eq!(UpdateView::now(&dir).check_failed, None);
    record_check::<()>(&Err("the server said 500".into()));
    record_check::<()>(&Err(nyx_core::offline::OFFLINE_MSG.to_string()));
    assert_eq!(
        UpdateView::now(&dir).check_failed,
        None,
        "offline isn't a failed check"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(desktop)]
#[test]
fn the_updates_view_names_a_kept_previous_windows_installer() {
    let dir = std::env::temp_dir().join(format!("shell-update-prev-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("bin")).expect("dir");
    assert_eq!(UpdateView::now(&dir).previous_version, None);
    crate::update_rollback::save_windows_candidate(&dir, "3.5.0-beta.9", b"installer", None)
        .expect("candidate");
    crate::update_rollback::prepare_windows(
        &dir,
        &dir.join("bin/nyx-agent.exe"),
        "3.5.0-beta.9",
        "3.5.0-beta.10",
    )
    .expect("prepare");
    assert_eq!(
        UpdateView::now(&dir).previous_version.as_deref(),
        Some("3.5.0-beta.9")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(desktop)]
#[test]
fn a_release_with_no_entry_for_this_computer_reads_plainly() {
    use tauri_plugin_updater::Error;
    assert_eq!(
        plugin::check_error_text(Error::TargetNotFound("windows-x86_64-nsis".into())),
        "that release has no update for this computer yet"
    );
    assert_eq!(
        plugin::check_error_text(Error::TargetsNotFound(vec![
            "windows-x86_64-nsis".into(),
            "windows-x86_64".into(),
        ])),
        "that release has no update for this computer yet"
    );
}

#[test]
fn a_build_that_cant_update_itself_says_how_to_update_it() {
    let dir = std::env::temp_dir().join(format!("shell-update-note-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let clone = dir.join("my-clone");
    std::fs::create_dir_all(&clone).expect("dir");
    let note = |os: &str, channel: Channel, exe: &str| {
        not_updatable_note(os, &dir, channel, Path::new(exe))
    };
    let outside = "This copy updates outside the app: use your package manager for an AUR install, or run scripts/install.sh --from-source --channel beta again in the clone you built it from.";
    let not_yet = "This build doesn't update itself yet.";
    // No receipt: nothing says where this copy came from.
    assert_eq!(
        note(
            "linux",
            Channel::Beta,
            "/home/user/.local/bin/grokhub-shell"
        ),
        outside
    );
    assert_eq!(
        note("linux", Channel::Beta, "/usr/bin/grokhub-shell"),
        outside
    );
    std::fs::write(dir.join("source"), format!("{}\n", clone.display())).expect("receipt");
    let shown = clone.display();
    for exe in [
        "/home/user/.local/bin/grokhub-shell",
        "/opt/loadout/bin/grokhub-shell",
    ] {
        assert_eq!(
            note("linux", Channel::Stable, exe),
            format!(
                "Built from the clone in {shown}: to update it, run scripts/install.sh --from-source --channel stable there with the options you installed it with."
            ),
            "{exe}"
        );
    }
    // A user receipt doesn't describe a copy under /usr (a package, or a sudo
    // install whose receipt went to root) or a dev build in a target folder.
    for exe in [
        "/usr/bin/grokhub-shell",
        "/usr/local/bin/grokhub-shell",
        "/home/user/GrokHub/src-tauri/target/debug/grokhub-shell",
    ] {
        assert_eq!(note("linux", Channel::Beta, exe), outside, "{exe}");
    }
    // A receipt whose clone is gone no longer describes this install.
    std::fs::remove_dir_all(&clone).expect("rm clone");
    assert_eq!(
        note(
            "linux",
            Channel::Beta,
            "/home/user/.local/bin/grokhub-shell"
        ),
        outside
    );
    assert_eq!(
        note("android", Channel::Stable, "/data/app/grokhub-shell"),
        not_yet
    );
    assert_eq!(
        note(
            "macos",
            Channel::Stable,
            "/Applications/Loadout.app/Contents/MacOS/grokhub-shell"
        ),
        not_yet
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_receipt_is_shared_and_a_switch_drops_the_baseline() {
    let dir = std::env::temp_dir().join(format!("shell-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(channel(&dir), build_channel());
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join(CHANNEL_BETA_SINCE), "x").expect("baseline");
    set_channel(&dir, Channel::Beta).expect("write");
    assert_eq!(
        std::fs::read_to_string(dir.join(CHANNEL_RECEIPT)).expect("read"),
        "beta\n"
    );
    assert!(!dir.join(CHANNEL_BETA_SINCE).exists());
    assert_eq!(channel(&dir), Channel::Beta);
    set_channel(&dir, Channel::Stable).expect("write");
    assert_eq!(channel(&dir), Channel::Stable);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The receipt is replaced whole, and a save that can't finish (a folder is in
/// the way) says so and cleans up its temp file.
#[test]
fn a_channel_write_leaves_no_temp_file() {
    let dir = std::env::temp_dir().join(format!("shell-update-tmp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let names = || -> Vec<String> {
        std::fs::read_dir(&dir)
            .expect("dir")
            .map(|e| e.expect("entry").file_name().into_string().expect("utf8"))
            .collect()
    };
    set_channel(&dir, Channel::Beta).expect("write");
    assert_eq!(names(), [CHANNEL_RECEIPT]);
    std::fs::remove_file(dir.join(CHANNEL_RECEIPT)).expect("remove");
    std::fs::create_dir(dir.join(CHANNEL_RECEIPT)).expect("block");
    let err = set_channel(&dir, Channel::Beta).expect_err("blocked");
    assert!(err.starts_with("channel receipt: "), "{err}");
    assert_eq!(names(), [CHANNEL_RECEIPT]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_updater_key_is_the_release_key_in_base64() {
    use base64::Engine as _;
    let b64 = updater_pubkey().expect("a key ships");
    let text = String::from_utf8(
        base64::engine::general_purpose::STANDARD
            .decode(&b64)
            .expect("base64"),
    )
    .expect("utf8");
    assert_eq!(
        text.lines().next(),
        Some("untrusted comment: minisign public key 31AA83C3CB171678")
    );
}

// A throwaway minisign key pair (secret never kept) proves the plugin's
// check: the signature over the bytes verifies, one flipped byte fails.
const TEST_PUB: &str = "untrusted comment: minisign public key CB53A10AE47051AE\nRWSuUXDkCqFTy8aCWU95WxgzjtEf7hIRvFsHGNTsMnUNJM52KlpBfGYS\n";
const TEST_SUMS: &str = "a82d46432d0f6baa57ebb1b0e8a03307df6724580cc316c763e61ae1bfe8cccf  grokhub-linux-v9.9.9.tar.gz\n8e527193e30f66d04ad8a6f13d97f4d577a00dec5a936ccb968ea06ac332399f  grokhub-windows-v9.9.9.zip\n";
const TEST_SIG: &str = "untrusted comment: signature from minisign secret key\nRUSuUXDkCqFTywkM99kAdB59lHEjxXHCvwXejm2aIWEwZkvY8ryGGeQv1kP/DwbWoUiK6t0Ap4T2qIpC5ZvQ19xwurPwtbqKlgc=\ntrusted comment: grokhub v9.9.9 SHA256SUMS\noH4W8+yEHIBuwIbbjoh4i8fO4uZeWygt/BAkA1j6j+BIo9Yh2zTrjYEWrsRDRkBOp3OcE50kjKj9uZIDUDCnAw==\n";

#[test]
fn a_minisign_signature_verifies_the_way_the_updater_reads_it() {
    let pk = minisign_verify::PublicKey::decode(TEST_PUB.trim()).expect("key");
    let sig = minisign_verify::Signature::decode(TEST_SIG.trim()).expect("sig");
    assert!(pk.verify(TEST_SUMS.as_bytes(), &sig, true).is_ok());
    let mut tampered = TEST_SUMS.as_bytes().to_vec();
    tampered[0] ^= 1;
    assert!(pk.verify(&tampered, &sig, true).is_err());
}

#[test]
fn download_pct_is_none_until_the_size_is_known() {
    assert_eq!(download_pct(0, None), None);
    assert_eq!(download_pct(50, Some(0)), None);
    assert_eq!(download_pct(50, Some(200)), Some(25));
    assert_eq!(download_pct(200, Some(200)), Some(100));
    assert_eq!(download_pct(250, Some(200)), Some(100));
}

#[test]
fn download_progress_emits_only_when_the_percent_changes() {
    let mut last = None;
    let samples = [None, None, Some(0), Some(0), Some(1), Some(1), Some(100)];
    let mut emitted = Vec::new();
    for pct in samples {
        if progress_advanced(&mut last, pct) {
            emitted.push(pct);
        }
    }
    assert_eq!(emitted, vec![Some(0), Some(1), Some(100)]);
}

#[test]
fn manifest_target_picks_nsis_and_appimage_keys_for_x86_64_and_aarch64() {
    let dir = std::env::temp_dir().join(format!("shell-update-arch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let bin = Path::new("/home/user/.local/bin/grokhub-shell");
    let win = Path::new("C:/Users/user/AppData/Local/Nyx Agent/nyx-agent.exe");
    assert_eq!(
        manifest_target("windows", None, win, &dir, "x86_64"),
        Some("windows-x86_64-nsis")
    );
    assert_eq!(
        manifest_target("windows", None, win, &dir, "aarch64"),
        Some("windows-aarch64-nsis")
    );
    assert_eq!(manifest_target("windows", None, win, &dir, "x86"), None);
    assert_eq!(
        manifest_target("linux", None, bin, &dir, "x86_64"),
        Some("linux-x86_64-appimage")
    );
    assert_eq!(
        manifest_target("linux", None, bin, &dir, "aarch64"),
        Some("linux-aarch64-appimage")
    );
    assert_eq!(
        manifest_target(
            "linux",
            Some("/home/user/Apps/loadout.AppImage"),
            bin,
            &dir,
            "aarch64"
        ),
        Some("linux-aarch64-appimage")
    );
    assert_eq!(manifest_target("linux", None, bin, &dir, "arm"), None);
    assert_eq!(
        manifest_target(
            "linux",
            None,
            Path::new("/usr/bin/grokhub-shell"),
            &dir,
            "aarch64"
        ),
        None
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rollback_target_uses_appimage_or_a_prebuilt_user_install() {
    let dir = std::env::temp_dir().join(format!("shell-update-rollback-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("bin");
    let exe = bin_dir.join("grokhub-shell");
    std::fs::write(&exe, b"prebuilt").expect("exe");
    let appimage = dir.join("Nyx.AppImage");
    std::fs::write(&appimage, b"appimage").expect("appimage");
    let config = dir.join("config");
    std::fs::create_dir_all(&config).expect("config");

    assert_eq!(
        rollback_target(Some(appimage.as_path()), &exe, &config),
        Some(appimage.clone())
    );
    assert_eq!(rollback_target(None, &exe, &config), Some(exe.clone()));
    assert_eq!(
        rollback_target(Some(Path::new("")), &exe, &config),
        Some(exe.clone()),
        "an empty APPIMAGE path falls through to the user install"
    );

    let clone = dir.join("my-clone");
    std::fs::create_dir_all(&clone).expect("clone");
    std::fs::write(config.join("source"), format!("{}\n", clone.display())).expect("receipt");
    assert_eq!(rollback_target(None, &exe, &config), None);
    assert_eq!(
        rollback_target(Some(appimage.as_path()), &exe, &config),
        Some(appimage)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(desktop)]
#[test]
fn clear_staged_invalidates_the_download_epoch() {
    plugin::clear_staged();
    let epoch = plugin::staged_epoch();
    assert!(plugin::staged_epoch_holds(epoch));
    assert_eq!(plugin::phase(), UpdatePhase::Idle);
    plugin::clear_staged();
    assert!(!plugin::staged_epoch_holds(epoch));
    assert_ne!(plugin::staged_epoch(), epoch);
    assert_eq!(plugin::phase(), UpdatePhase::Idle);
}

#[cfg(desktop)]
#[test]
fn an_update_restart_shows_the_window_once_and_login_still_starts_in_the_tray() {
    let dir = std::env::temp_dir().join(format!("shell-update-visible-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let manual = ["/usr/bin/nyx-agent"];
    assert!(!window_starts_hidden(&dir, manual, true));

    for flag in ["--autostart", "--agent", "--tray"] {
        let login = ["/usr/bin/nyx-agent", flag];
        assert!(window_starts_hidden(&dir, login, true));
        assert!(!window_starts_hidden(&dir, login, false));

        mark_update_restart(&dir).unwrap();
        assert!(!window_starts_hidden(&dir, login, true));
        assert!(!dir.join(UPDATE_RESTART_FILE).exists());

        // The next OS-login start has no update marker.
        assert!(window_starts_hidden(&dir, login, true));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(desktop)]
#[test]
fn a_failed_or_expired_update_restart_keeps_the_next_login_start_in_the_tray() {
    let dir = std::env::temp_dir().join(format!("shell-update-expired-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let login = ["/usr/bin/nyx-agent", "--autostart"];

    mark_update_restart(&dir).unwrap();
    clear_update_restart(&dir);
    assert!(window_starts_hidden(&dir, login, true));

    mark_update_restart(&dir).unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(dir.join(UPDATE_RESTART_FILE))
        .unwrap();
    file.set_modified(
        std::time::SystemTime::now() - UPDATE_RESTART_MAX_AGE - Duration::from_secs(60),
    )
    .unwrap();
    drop(file);
    assert!(window_starts_hidden(&dir, login, true));
    assert!(!dir.join(UPDATE_RESTART_FILE).exists());
    let _ = std::fs::remove_dir_all(&dir);
}
