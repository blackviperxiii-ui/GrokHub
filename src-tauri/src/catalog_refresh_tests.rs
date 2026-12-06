use super::*;
use std::cell::RefCell;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-shell-catalog-{name}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// A release that ships no catalog: nothing is downloaded from it.
fn bare_release() -> Release {
    Release {
        tag: "v9.9.9-beta.1".into(),
        prerelease: true,
        draft: false,
        created: String::new(),
        assets: Vec::new(),
    }
}

fn no_download(url: &str, _cap: u64) -> Result<Vec<u8>, String> {
    panic!("nothing may be downloaded, asked for {url}")
}

fn stamp_in(dir: &Path) -> String {
    std::fs::read_to_string(cu::dir(dir).join("checked_ms")).unwrap_or_default()
}

#[test]
fn a_look_runs_once_a_day_on_the_saved_channel() {
    let dir = temp_dir("daily");
    crate::shell_update::set_channel(&dir, Channel::Beta).expect("channel");
    let asked = RefCell::new(Vec::new());
    let find = |_: &Path, channel: Channel| {
        asked.borrow_mut().push(channel);
        Ok(bare_release())
    };
    let now = 1_000_000;
    assert_eq!(run(&dir, now, &find, &mut no_download), Ok(None));
    assert_eq!(*asked.borrow(), vec![Channel::Beta]);
    assert_eq!(stamp_in(&dir), now.to_string());

    let never =
        |_: &Path, _: Channel| -> Result<Release, String> { panic!("a second look the same day") };
    assert_eq!(
        run(&dir, now + cu::CHECK_EVERY_MS - 1, &never, &mut no_download),
        Ok(None)
    );
    assert_eq!(
        run(&dir, now + cu::CHECK_EVERY_MS, &find, &mut no_download),
        Ok(None)
    );
    assert_eq!(*asked.borrow(), vec![Channel::Beta, Channel::Beta]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_lookup_still_waits_a_day() {
    let dir = temp_dir("failed");
    let offline = |_: &Path, _: Channel| -> Result<Release, String> {
        Err("couldn't reach GitHub".to_string())
    };
    let now = 5_000;
    assert_eq!(
        run(&dir, now, &offline, &mut no_download),
        Err("couldn't reach GitHub".to_string())
    );
    assert!(!cu::due(&dir, now + 1));
    assert!(!cu::dir(&dir).join(cu::FILE).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The live download only dials GitHub's release hosts over HTTPS.
#[test]
fn downloads_go_only_to_githubs_release_hosts() {
    let dir = temp_dir("hosts");
    for (url, why) in [
        (
            "http://github.com/blackviperxiii-ui/GrokHub/releases/download/v1/local_catalog.toml",
            "local_catalog.toml: model catalog download must use HTTPS",
        ),
        (
            "https://example.com/local_catalog.toml",
            "local_catalog.toml: model catalog download host example.com is not on the allowlist",
        ),
        (
            "https://127.0.0.1/local_catalog.toml",
            "local_catalog.toml: model catalog download host 127.0.0.1 is not on the allowlist",
        ),
        (
            "https://localhost/local_catalog.toml",
            "local_catalog.toml: model catalog download host localhost is not allowed",
        ),
    ] {
        assert_eq!(
            download(&dir, url, cu::MAX_BYTES),
            Err(why.to_string()),
            "{url}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn offline_only_skips_the_look_without_counting_it() {
    let dir = temp_dir("offline");
    let _offline = nyx_core::offline::force_for_thread(true);
    let never = |_: &Path, _: Channel| -> Result<Release, String> {
        panic!("no lookup while Offline only is on")
    };
    assert_eq!(run(&dir, 7_000, &never, &mut no_download), Ok(None));
    assert!(
        cu::due(&dir, 7_000),
        "the look runs once Offline only is off"
    );
    drop(_offline);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_new_update_channel_drops_the_old_channels_catalog() {
    let dir = temp_dir("switch");
    crate::shell_update::set_channel(&dir, Channel::Beta).expect("beta");
    std::fs::create_dir_all(cu::dir(&dir)).expect("catalog dir");
    std::fs::write(cu::dir(&dir).join(cu::FILE), "version = 99").expect("saved");
    cu::stamp(&dir, 9_000);
    // The same channel again keeps it.
    crate::shell_update::set_channel(&dir, Channel::Beta).expect("beta again");
    assert!(cu::dir(&dir).join(cu::FILE).exists());
    crate::shell_update::set_channel(&dir, Channel::Stable).expect("stable");
    assert!(!cu::dir(&dir).join(cu::FILE).exists());
    assert!(cu::due(&dir, 9_001), "the new channel is looked at at once");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn at_start_a_catalog_from_another_channel_is_dropped() {
    let dir = temp_dir("tidy");
    crate::shell_update::set_channel(&dir, Channel::Stable).expect("stable");
    std::fs::create_dir_all(cu::dir(&dir)).expect("catalog dir");
    std::fs::write(cu::dir(&dir).join(cu::FILE), "version = 99").expect("saved");
    std::fs::write(cu::dir(&dir).join("channel"), "beta").expect("its channel");
    tidy(&dir);
    assert!(!cu::dir(&dir).join(cu::FILE).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn running_guard_resets_running_even_when_tick_panics() {
    RUNNING.store(false, Ordering::SeqCst);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tick_with(|| panic!("simulated panic in catalog_refresh::tick"));
    }));
    assert!(panicked.is_err());
    assert!(
        !RUNNING.load(Ordering::SeqCst),
        "RunningGuard must reset RUNNING on panic"
    );

    let mut ran_after = false;
    tick_with(|| ran_after = true);
    assert!(ran_after, "tick must run again after a panicked tick");
    assert!(!RUNNING.load(Ordering::SeqCst));
}

const TEST_STORE_PUB: &str = include_str!("../../crates/nyx-core/data/test_store_catalog/test.pub");
const TEST_STORE_JSON: &str =
    include_str!("../../crates/nyx-core/data/test_store_catalog/store_catalog.json");
const TEST_STORE_SUMS: &str =
    include_str!("../../crates/nyx-core/data/test_store_catalog/SHA256SUMS");
const TEST_STORE_SIG: &str =
    include_str!("../../crates/nyx-core/data/test_store_catalog/SHA256SUMS.minisig");

fn store_release() -> Release {
    use nyx_core::release_verify::ReleaseAsset;
    let base = "https://github.com/blackviperxiii-ui/GrokHub/releases/download/v9.9.9-beta.1";
    Release {
        tag: "v9.9.9-beta.1".into(),
        prerelease: true,
        draft: false,
        created: String::new(),
        assets: vec![
            ReleaseAsset {
                name: sc::STORE_CATALOG_FILE.into(),
                url: format!("{base}/{}", sc::STORE_CATALOG_FILE),
            },
            ReleaseAsset {
                name: "SHA256SUMS".into(),
                url: format!("{base}/SHA256SUMS"),
            },
            ReleaseAsset {
                name: "SHA256SUMS.minisig".into(),
                url: format!("{base}/SHA256SUMS.minisig"),
            },
        ],
    }
}

#[test]
fn store_catalog_refresh_waits_for_ac_and_idle_then_adopts_signed_once_per_day() {
    let dir = temp_dir("store-daily");
    crate::shell_update::set_channel(&dir, Channel::Beta).expect("channel");
    let never = |_: &Path, _: Channel| -> Result<Release, String> {
        panic!("store lookup must wait for AC + idle")
    };
    let now = 2_000_000;

    // On battery: skipped without stamping due.
    assert_eq!(
        run_store_with(
            &dir,
            now,
            false,
            Some(STORE_IDLE_MIN_SECS),
            TEST_STORE_PUB,
            &never,
            &mut no_download,
        ),
        Ok(None)
    );
    assert!(sc::due(&dir, now));

    // Active desktop (< STORE_IDLE_MIN_SECS): skipped without stamping due.
    assert_eq!(
        run_store_with(
            &dir,
            now,
            true,
            Some(STORE_IDLE_MIN_SECS - 1),
            TEST_STORE_PUB,
            &never,
            &mut no_download,
        ),
        Ok(None)
    );
    assert!(sc::due(&dir, now));

    // Idle on AC: downloads, verifies minisign + SHA-256 + SPDX, and saves v99.
    let find = |_: &Path, _: Channel| Ok(store_release());
    let base = "https://github.com/blackviperxiii-ui/GrokHub/releases/download/v9.9.9-beta.1";
    let mut get = |url: &str, _cap: u64| -> Result<Vec<u8>, String> {
        if url == format!("{base}/{}", sc::STORE_CATALOG_FILE) {
            Ok(TEST_STORE_JSON.as_bytes().to_vec())
        } else if url == format!("{base}/SHA256SUMS") {
            Ok(TEST_STORE_SUMS.as_bytes().to_vec())
        } else if url == format!("{base}/SHA256SUMS.minisig") {
            Ok(TEST_STORE_SIG.as_bytes().to_vec())
        } else {
            Err(format!("unexpected url {url}"))
        }
    };
    assert_eq!(
        run_store_with(
            &dir,
            now,
            true,
            Some(STORE_IDLE_MIN_SECS),
            TEST_STORE_PUB,
            &find,
            &mut get,
        ),
        Ok(Some(99))
    );
    assert_eq!(
        sc::saved_with(&dir, TEST_STORE_PUB, 1).map(|c| c.version),
        Some(99)
    );

    // Same 24h window: skipped without another lookup.
    assert_eq!(
        run_store_with(
            &dir,
            now + sc::STORE_CHECK_EVERY_MS - 1,
            true,
            Some(STORE_IDLE_MIN_SECS),
            TEST_STORE_PUB,
            &never,
            &mut no_download,
        ),
        Ok(None)
    );

    // Next day with tampered payload fails closed and keeps v99 intact.
    let mut tampered = |url: &str, _cap: u64| -> Result<Vec<u8>, String> {
        if url == format!("{base}/{}", sc::STORE_CATALOG_FILE) {
            Ok(b"{\"version\":100}".to_vec())
        } else if url == format!("{base}/SHA256SUMS") {
            Ok(TEST_STORE_SUMS.as_bytes().to_vec())
        } else if url == format!("{base}/SHA256SUMS.minisig") {
            Ok(TEST_STORE_SIG.as_bytes().to_vec())
        } else {
            Err(format!("unexpected url {url}"))
        }
    };
    assert!(run_store_with(
        &dir,
        now + sc::STORE_CHECK_EVERY_MS,
        true,
        None,
        TEST_STORE_PUB,
        &find,
        &mut tampered,
    )
    .is_err());
    assert_eq!(
        sc::saved_with(&dir, TEST_STORE_PUB, 1).map(|c| c.version),
        Some(99)
    );

    // Switching channels drops the saved store catalog too.
    crate::shell_update::set_channel(&dir, Channel::Stable).expect("stable");
    assert!(!sc::dir(&dir).join(sc::STORE_CATALOG_FILE).exists());
    let _ = std::fs::remove_dir_all(&dir);
}
