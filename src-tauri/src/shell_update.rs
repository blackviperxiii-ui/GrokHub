//! The shell updates itself (LU-06). Each release carries a `latest.json`
//! that points at the Linux AppImage (and a plain `linux-x86_64` alias), the
//! `.deb`, and the Windows NSIS installer (and a plain `windows-x86_64`
//! alias), each minisign-signed with the
//! release key in `packaging/minisign.pub`. This finds the channel's newest
//! release on GitHub, hands its `latest.json` to `tauri-plugin-updater`, and
//! installs on Restart (or automatically after a deferred print). While Print
//! Lab knows a print is active, auto-install waits; a manual Install may still
//! proceed with an inline warning. AppImage installs, prebuilt user installs
//! under `…/bin` (including Arch/CachyOS), `.deb` under `/usr`, Windows, and
//! macOS `.app` update this way; AUR/`/usr` packages and `--from-source` clone
//! installs don't.
//!
//! The channel is the `channel` receipt in the config folder, which
//! `scripts/install.sh --channel` writes too, so the two are one setting.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nyx_core::release_verify::{
    download_url_ok, find_release_from_apis, releases_apis, Release, RELEASE_PUBKEY,
};
use nyx_core::{Channel, CHANNEL_BETA_SINCE, CHANNEL_RECEIPT};
use semver::Version;
use serde::Serialize;

/// The update manifest each release carries next to its assets.
pub const MANIFEST_NAME: &str = "latest.json";
/// How often the shell looks for an update while it runs.
pub const CHECK_EVERY: Duration = Duration::from_secs(2 * 60 * 60);
/// Emitted with an [`UpdateView`] when a background check finds an update.
pub const UPDATE_EVENT: &str = "update://available";
/// Emitted with an [`UpdatePhase`] as a download runs, finishes, or fails.
pub const PROGRESS_EVENT: &str = "update://progress";
/// The release list is a few hundred KB at most.
const LIST_CAP: u64 = 4 * 1024 * 1024;
/// Why the newest update check failed, for the Updates page. A check that
/// works clears it.
static LAST_CHECK_FAILED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Keep a check's outcome for [`UpdateView::check_failed`]: its error, or
/// nothing once a check works.
#[cfg(any(desktop, test))]
fn record_check<T>(result: &Result<T, String>) {
    // Offline on purpose isn't a failed check, and clears an older one.
    *LAST_CHECK_FAILED.lock().unwrap_or_else(|e| e.into_inner()) = result
        .as_ref()
        .err()
        .filter(|e| !nyx_core::offline::is_refusal(e))
        .cloned();
}

/// Why the newest recorded update check failed, if it did.
pub fn last_check_failed() -> Option<String> {
    LAST_CHECK_FAILED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Where a background shell update stands. Never tied to chat reply busy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UpdatePhase {
    Idle,
    Downloading {
        version: String,
        /// Whole percent when the size is known; null while it isn't.
        pct: Option<u8>,
    },
    Ready {
        version: String,
        /// Set while a known print is active and install is waiting.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    Failed {
        version: Option<String>,
        note: String,
    },
}

/// Whole percent of a download, or none while its size is unknown.
pub fn download_pct(done: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|n| *n > 0)?;
    Some(((done.saturating_mul(100)) / total).min(100) as u8)
}

/// Whether a download percent should go out on [`PROGRESS_EVENT`]. Stores
/// `pct` in `last` when it changed, so a later chunk with the same percent
/// is skipped.
pub fn progress_advanced(last: &mut Option<u8>, pct: Option<u8>) -> bool {
    if *last == pct {
        false
    } else {
        *last = pct;
        true
    }
}

/// `3.5.0-beta.47` on Beta, `3.5.0` on Stable.
pub fn running_version(base: &str, channel: Channel, beta_n: u64) -> String {
    match channel {
        Channel::Beta => format!("{base}-beta.{beta_n}"),
        Channel::Stable => base.to_string(),
    }
}

/// The channel this binary was built for (build.rs).
pub fn build_channel() -> Channel {
    Channel::parse(env!("GROKHUB_SHELL_CHANNEL")).unwrap_or_default()
}

/// This build's version, as Settings → About shows it.
pub fn version() -> String {
    running_version(
        env!("GROKHUB_SHELL_BASE"),
        build_channel(),
        env!("GROKHUB_SHELL_BETA_N").parse().unwrap_or(0),
    )
}

/// Offer `remote` when it is newer, or when the user switched channels and it
/// is any other version (Beta → Stable may step back to the stable build).
pub fn offer(remote: &Version, running: &Version, switching: bool) -> bool {
    if switching {
        remote != running
    } else {
        remote > running
    }
}

/// The channel the user picked: the receipt, else the one this build is on.
pub fn channel(config_dir: &Path) -> Channel {
    std::fs::read_to_string(config_dir.join(CHANNEL_RECEIPT))
        .ok()
        .filter(|t| !t.trim().is_empty())
        .map(|t| Channel::from_receipt(&t))
        .unwrap_or_else(build_channel)
}

/// Write the shared channel receipt. A switch drops the old Beta auto-off
/// baseline.
pub fn set_channel(config_dir: &Path, channel: Channel) -> Result<(), String> {
    // A catalog saved from the old channel's releases mustn't outlive it.
    let changed = self::channel(config_dir) != channel;
    if changed {
        nyx_core::catalog_update::forget(config_dir);
        nyx_core::store_catalog::forget(config_dir);
    }
    nyx_core::work_file::write_private_atomic(
        &config_dir.join(CHANNEL_RECEIPT),
        channel.receipt().as_bytes(),
    )
    .map_err(|e| format!("channel receipt: {e}"))?;
    let _ = std::fs::remove_file(config_dir.join(CHANNEL_BETA_SINCE));
    #[cfg(desktop)]
    if changed {
        plugin::clear_staged();
        crate::update_defer::clear_deferred(config_dir);
    }
    Ok(())
}

/// Whether this install can replace itself:
/// - the AppImage (`$APPIMAGE` set);
/// - a prebuilt user install under `…/bin` outside `/usr` with no live clone
///   `source` receipt (what `scripts/install.sh` without `--from-source`
///   leaves on Arch/CachyOS and other non-deb hosts), which takes the
///   AppImage artifact;
/// - a `.deb` install under `/usr` (`deb` is the bundle type Tauri stamped
///   into the binary), which the updater replaces with the new `.deb`
///   through pkexec;
/// - the Windows installer;
/// - a macOS `.app`, swapped for the release's `.app.tar.gz`.
///
/// A copy built from a clone (`source` receipt) or the AUR under `/usr`, and
/// phones, can't.
pub fn updatable(
    os: &str,
    appimage: Option<&str>,
    deb: bool,
    exe: &Path,
    config_dir: &Path,
) -> bool {
    match os {
        "linux" => {
            appimage.is_some_and(|p| !p.trim().is_empty())
                || (deb && exe.starts_with("/usr"))
                || user_prebuilt_linux(exe, config_dir)
        }
        "windows" => true,
        "macos" => exe.to_string_lossy().contains(".app/Contents/MacOS/"),
        _ => false,
    }
}

/// A prebuilt user install: the binary sits in a `bin` folder outside `/usr`,
/// and there is no live clone `source` receipt. That is the Arch/CachyOS path
/// from `scripts/install.sh` (AppImage renamed into `~/.local/bin`).
pub fn user_prebuilt_linux(exe: &Path, config_dir: &Path) -> bool {
    let in_bin = exe.parent().and_then(Path::file_name) == Some("bin".as_ref());
    if !in_bin || exe.starts_with("/usr") {
        return false;
    }
    clone_source(config_dir).is_none()
}

/// The clone path `scripts/install.sh --from-source` wrote, when it still
/// names a directory on disk.
fn clone_source(config_dir: &Path) -> Option<String> {
    std::fs::read_to_string(config_dir.join("source"))
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty() && Path::new(t).is_dir())
}

/// The `latest.json` platform key this install must take, when the stamped
/// bundle type can't be trusted to pick it. `None` leaves the plugin to use
/// the stamped bundle type (`.deb` under `/usr`, macOS `.app`).
///
/// - Windows: always the NSIS installer. release.yml bundles with
///   `--no-binary-patching` to keep the Authenticode signature, so the exe
///   carries no bundle type and the plugin would look up only
///   `windows-x86_64`. The plugin installs by the downloaded file's bytes, not
///   by the key, so forcing the key is safe for stamped builds too.
/// - Linux: the AppImage entry for a running AppImage or a prebuilt user
///   install, never `linux-x86_64-deb`.
///
/// `arch` is `std::env::consts::ARCH` (`x86_64` or `aarch64`). Any other
/// value returns `None`.
pub fn manifest_target(
    os: &str,
    appimage: Option<&str>,
    exe: &Path,
    config_dir: &Path,
    arch: &str,
) -> Option<&'static str> {
    match (os, arch) {
        ("windows", "x86_64") => Some("windows-x86_64-nsis"),
        ("windows", "aarch64") => Some("windows-aarch64-nsis"),
        ("linux", "x86_64")
            if appimage.is_some_and(|p| !p.trim().is_empty())
                || user_prebuilt_linux(exe, config_dir) =>
        {
            Some("linux-x86_64-appimage")
        }
        ("linux", "aarch64")
            if appimage.is_some_and(|p| !p.trim().is_empty())
                || user_prebuilt_linux(exe, config_dir) =>
        {
            Some("linux-aarch64-appimage")
        }
        _ => None,
    }
}

/// The file to copy before install so a failed start can roll back.
/// `$APPIMAGE` when that path is a file; otherwise the running exe for a
/// prebuilt user install under `…/bin`.
pub fn rollback_target(appimage: Option<&Path>, exe: &Path, config_dir: &Path) -> Option<PathBuf> {
    if let Some(path) = appimage.filter(|p| p.is_file()) {
        return Some(path.to_path_buf());
    }
    if user_prebuilt_linux(exe, config_dir) && exe.is_file() {
        Some(exe.to_path_buf())
    } else {
        None
    }
}

/// Whether Tauri's bundler stamped this binary as the `.deb` build.
pub fn deb_bundle() -> bool {
    matches!(
        tauri::utils::platform::bundle_type(),
        Some(tauri::utils::config::BundleType::Deb)
    )
}

/// Why this install doesn't update itself, for the Updates panel. The note
/// names the clone only when `scripts/install.sh`'s `source` receipt points
/// at one and this binary sits in a user's `bin` folder outside `/usr`: a copy
/// under `/usr` may be a package (root's receipts aren't the user's), and one
/// run from a build folder isn't installed at all. The note never guesses the
/// install's options, since sudo and `--prefix` aren't recorded.
pub fn not_updatable_note(os: &str, config_dir: &Path, channel: Channel, exe: &Path) -> String {
    let ch = channel.as_str();
    if os != "linux" {
        return "This build doesn't update itself yet.".to_string();
    }
    let in_bin = exe.parent().and_then(Path::file_name) == Some("bin".as_ref());
    let clone = clone_source(config_dir).filter(|_| in_bin && !exe.starts_with("/usr"));
    match clone {
        Some(clone) => format!(
            "Built from the clone in {clone}: to update it, run scripts/install.sh --from-source --channel {ch} there with the options you installed it with."
        ),
        None => format!(
            "This copy updates outside the app: use your package manager for an AUR install, or run scripts/install.sh --from-source --channel {ch} again in the clone you built it from."
        ),
    }
}

/// Why a link from outside this repo's release downloads was refused.
fn not_ours(what: &str) -> String {
    format!(
        "the update {what} isn't from {}'s GitHub releases",
        nyx_core::brand::product_name()
    )
}

/// The release's `latest.json` link, only from this repo's release downloads.
pub fn manifest_url(release: &Release) -> Result<String, String> {
    let asset = release
        .asset(MANIFEST_NAME)
        .ok_or_else(|| format!("{} has no update manifest", release.tag))?;
    if !download_url_ok(&asset.url, MANIFEST_NAME) {
        return Err(not_ours("manifest"));
    }
    Ok(asset.url.clone())
}

/// The updater's public key: the minisign key file, base64 as the plugin wants.
pub fn updater_pubkey() -> Option<String> {
    use base64::Engine as _;
    RELEASE_PUBKEY.map(|pk| base64::engine::general_purpose::STANDARD.encode(pk.trim_end()))
}

/// The newest release on `channel`, read from GitHub behind the egress guard.
/// Tries GrokHub first, then Nyx-Agent, so updates survive the repo rename.
pub fn find_release(config_dir: &Path, channel: Channel) -> Result<Release, String> {
    let urls = releases_apis(channel);
    find_release_from_apis(channel, &urls, |url| {
        nyx_agent::harness::guard_quiet(config_dir, &nyx_agent::harness::EgressReq::new(url, &[]))?;
        // Do not follow redirects: try the next repo name instead.
        let agent = nyx_core::http::agent(nyx_core::http::Opts {
            connect: Duration::from_secs(20),
            overall: Some(Duration::from_secs(60)),
            public_only: true,
            redirects: 0,
            ..Default::default()
        });
        let resp = agent
            .get(url)
            .header("user-agent", nyx_agent::USER_AGENT)
            .header("accept", "application/vnd.github+json")
            .call()
            .map_err(|e| match e.status() {
                Some(code) => format!("HTTP {code}"),
                None => "couldn't reach GitHub".to_string(),
            })?;
        let status = resp.status();
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {status}"));
        }
        let mut body = Vec::new();
        resp.into_reader()
            .take(LIST_CAP + 1)
            .read_to_end(&mut body)
            .map_err(|e| e.to_string())?;
        if body.len() as u64 > LIST_CAP {
            return Err("the release list is too large".into());
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    })
}

/// What Settings → About → Updates shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateView {
    pub version: String,
    pub channel: &'static str,
    pub updatable: bool,
    /// Why it can't update itself, when it can't.
    pub note: Option<String>,
    /// The version a check found, ready to install.
    pub available: Option<String>,
    /// Set when the last update was rolled back because it didn't stay up.
    pub rolled_back: Option<String>,
    /// Lasting previous signed version kept for go-back (Windows / macOS).
    pub previous_version: Option<String>,
    /// Why the newest update check failed, until one works.
    pub check_failed: Option<String>,
}

impl UpdateView {
    pub fn now(config_dir: &Path) -> Self {
        let os = std::env::consts::OS;
        let appimage = std::env::var("APPIMAGE").ok();
        let exe = std::env::current_exe().unwrap_or_default();
        let updatable = updatable(os, appimage.as_deref(), deb_bundle(), &exe, config_dir);
        let channel = channel(config_dir);
        Self {
            version: version(),
            channel: channel.as_str(),
            updatable,
            note: (!updatable).then(|| not_updatable_note(os, config_dir, channel, &exe)),
            available: None,
            #[cfg(desktop)]
            rolled_back: crate::update_rollback::rolled_back_note(config_dir),
            #[cfg(not(desktop))]
            rolled_back: None,
            #[cfg(desktop)]
            previous_version: crate::update_rollback::previous_version(config_dir),
            #[cfg(not(desktop))]
            previous_version: None,
            check_failed: last_check_failed(),
        }
    }
}

/// Left by an update the user chose to install. Both Tauri's restart and the
/// Windows installer relaunch with the original arguments, which may include
/// `--autostart` from the login that started the session.
#[cfg(any(desktop, test))]
const UPDATE_RESTART_FILE: &str = "update-restart-visible";

/// A cancelled installer must not change a much later login start.
#[cfg(any(desktop, test))]
const UPDATE_RESTART_MAX_AGE: Duration = Duration::from_secs(30 * 60);

#[cfg(any(desktop, test))]
fn mark_update_restart(config_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(config_dir)?;
    std::fs::write(config_dir.join(UPDATE_RESTART_FILE), b"visible")
}

#[cfg(any(desktop, test))]
fn clear_update_restart(config_dir: &Path) {
    let _ = std::fs::remove_file(config_dir.join(UPDATE_RESTART_FILE));
}

/// Consume the update marker once. Only a fresh update restart overrides the
/// normal login behavior; later OS-login starts stay in the tray.
#[cfg(any(desktop, test))]
pub(crate) fn window_starts_hidden<S: AsRef<str>>(
    config_dir: &Path,
    args: impl IntoIterator<Item = S>,
    close_to_tray: bool,
) -> bool {
    if take_update_restart(config_dir) {
        return false;
    }
    #[cfg(desktop)]
    {
        crate::os_extras::starts_hidden(args, close_to_tray)
    }
    #[cfg(not(desktop))]
    {
        let _ = (args, close_to_tray);
        false
    }
}

#[cfg(any(desktop, test))]
pub(crate) fn take_update_restart(config_dir: &Path) -> bool {
    let path = config_dir.join(UPDATE_RESTART_FILE);
    let Ok(meta) = std::fs::metadata(&path) else {
        return false;
    };
    let fresh = meta
        .modified()
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_none_or(|age| age <= UPDATE_RESTART_MAX_AGE);
    std::fs::remove_file(&path).is_ok() && fresh
}

/// The updater plugin's side: check the channel's `latest.json` and install
/// what it offers. Desktop only; phones never build the plugin.
#[cfg(desktop)]
pub mod plugin {
    use super::*;
    use std::sync::Mutex;
    use tauri::{AppHandle, Emitter};
    use tauri_plugin_updater::{Update, UpdaterExt};

    /// Bytes verified for a version, waiting for the user's Restart tap.
    struct Staged {
        update: Update,
        bytes: Vec<u8>,
    }

    static STAGED: Mutex<Option<Staged>> = Mutex::new(None);
    static PHASE: Mutex<UpdatePhase> = Mutex::new(UpdatePhase::Idle);
    static DOWNLOAD_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    /// Bumped by [`clear_staged`] so an in-flight download of the previous
    /// channel cannot commit its bytes or overwrite [`PHASE`].
    static STAGED_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn epoch_now() -> u64 {
        STAGED_EPOCH.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn epoch_holds(epoch: u64) -> bool {
        epoch_now() == epoch
    }

    /// Current staged-package generation. Tests capture this, then call
    /// [`clear_staged`], and expect it to change.
    #[cfg(test)]
    pub(crate) fn staged_epoch() -> u64 {
        epoch_now()
    }

    /// Whether `epoch` is still the generation [`download`] captured.
    #[cfg(test)]
    pub(crate) fn staged_epoch_holds(epoch: u64) -> bool {
        epoch_holds(epoch)
    }

    struct DownloadGuard;

    impl DownloadGuard {
        fn claim() -> Option<Self> {
            (!DOWNLOAD_BUSY.swap(true, std::sync::atomic::Ordering::SeqCst)).then_some(Self)
        }
    }

    impl Drop for DownloadGuard {
        fn drop(&mut self) {
            DOWNLOAD_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Clear any staged package and return to idle (used when switching channels).
    /// Increments [`STAGED_EPOCH`] first so a download that started on the
    /// previous channel discards its bytes.
    pub fn clear_staged() {
        let mut staged = STAGED.lock().unwrap_or_else(|e| e.into_inner());
        let mut phase = PHASE.lock().unwrap_or_else(|e| e.into_inner());
        STAGED_EPOCH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *staged = None;
        *phase = UpdatePhase::Idle;
    }

    fn staged_version() -> Option<String> {
        STAGED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|s| s.update.version.clone())
    }

    fn downloading() -> bool {
        DOWNLOAD_BUSY.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// What the chat strip and Updates page show right now.
    pub fn phase() -> UpdatePhase {
        PHASE.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_phase(app: &AppHandle, next: UpdatePhase) {
        {
            let mut slot = PHASE.lock().unwrap_or_else(|e| e.into_inner());
            *slot = next.clone();
        }
        let _ = app.emit(PROGRESS_EVENT, &next);
    }

    /// Like [`set_phase`], but only while `epoch` is still current. Holds the
    /// phase lock across the check so [`clear_staged`] cannot land Idle and
    /// then lose it to a stale download.
    fn set_phase_for(app: &AppHandle, epoch: u64, next: UpdatePhase) -> bool {
        {
            let mut slot = PHASE.lock().unwrap_or_else(|e| e.into_inner());
            if !epoch_holds(epoch) {
                return false;
            }
            *slot = next.clone();
        }
        let _ = app.emit(PROGRESS_EVENT, &next);
        true
    }

    /// The update the channel's newest release offers this build, if any.
    /// Remembers a failure for [`UpdateView::check_failed`] and clears it on
    /// success, so a background check that fails still shows somewhere.
    /// Offline on purpose isn't a failed check, so it clears the record.
    pub async fn check(app: &AppHandle, config_dir: &Path) -> Result<Option<Update>, String> {
        let epoch = epoch_now();
        let result = match nyx_core::offline::refuse() {
            Ok(()) => check_once(app, config_dir).await,
            Err(e) => Err(e),
        };
        record_check(&result);
        if let Ok(found) = &result {
            let offered = found.as_ref().map(|u| u.version.clone());
            if epoch_holds(epoch) {
                forget_stale_deferral(app, config_dir, epoch, offered.as_deref());
            }
            crate::home_updates::note_app_update(offered);
        }
        result
    }

    fn forget_stale_deferral(
        app: &AppHandle,
        config_dir: &Path,
        epoch: u64,
        offered: Option<&str>,
    ) {
        let staged = staged_version();
        if !crate::update_defer::forget_stale(config_dir, offered, staged.as_deref()) {
            return;
        }
        if let UpdatePhase::Ready {
            version,
            note: Some(note),
        } = phase()
        {
            if note == crate::update_defer::DEFER_NOTE {
                set_phase_for(
                    app,
                    epoch,
                    UpdatePhase::Ready {
                        version,
                        note: None,
                    },
                );
            }
        }
    }

    /// What a failed plugin check tells the user. A release with no entry
    /// for this computer (a per-merge beta has no macOS one) isn't an error
    /// worth its plugin wording.
    pub(crate) fn check_error_text(e: tauri_plugin_updater::Error) -> String {
        match e {
            tauri_plugin_updater::Error::TargetsNotFound(_)
            | tauri_plugin_updater::Error::TargetNotFound(_) => {
                "that release has no update for this computer yet".to_string()
            }
            e => e.to_string(),
        }
    }

    async fn check_once(app: &AppHandle, config_dir: &Path) -> Result<Option<Update>, String> {
        let ch = channel(config_dir);
        let dir = config_dir.to_path_buf();
        let release = tauri::async_runtime::spawn_blocking(move || find_release(&dir, ch))
            .await
            .map_err(|e| e.to_string())??;
        let url = manifest_url(&release)?;
        let running =
            Version::parse(&version()).map_err(|e| format!("this build's version: {e}"))?;
        let switching = ch != build_channel();
        let pubkey = updater_pubkey().ok_or("this build has no release key")?;
        let handle = app.clone();
        let appimage = std::env::var("APPIMAGE").ok();
        let exe = std::env::current_exe().unwrap_or_default();
        let mut builder = app
            .updater_builder()
            // Windows exits inside the install; run the app's quit steps first.
            .on_before_exit(move || crate::before_update_exit(&handle))
            .endpoints(vec![url
                .parse()
                .map_err(|_| "bad manifest link".to_string())?])
            .map_err(|e| e.to_string())?
            .pubkey(pubkey)
            .timeout(Duration::from_secs(300))
            .version_comparator(move |_bundle, remote| offer(&remote.version, &running, switching));
        // Windows takes the NSIS entry even unstamped; AppImage and prebuilt
        // user installs (Arch/CachyOS) take the AppImage entry, not
        // linux-x86_64-deb.
        let os = std::env::consts::OS;
        if let Some(target) = manifest_target(
            os,
            appimage.as_deref(),
            &exe,
            config_dir,
            std::env::consts::ARCH,
        ) {
            builder = builder.target(target);
        }
        let updater = builder.build().map_err(|e| e.to_string())?;
        let update = updater.check().await.map_err(check_error_text)?;
        if let Some(u) = &update {
            let link = u.download_url.as_str();
            let name = link.rsplit('/').next().unwrap_or_default();
            if !download_url_ok(link, name) {
                return Err(not_ours("download"));
            }
            nyx_agent::harness::guard_quiet(
                config_dir,
                &nyx_agent::harness::EgressReq::new(link, &[]),
            )?;
        }
        Ok(update)
    }

    /// Download and verify the offered update in the background. Does not
    /// install or restart: the chat stays free, and [`apply`] waits for a
    /// Restart tap. Progress goes out on [`PROGRESS_EVENT`].
    pub async fn download(app: &AppHandle, config_dir: &Path) -> Result<(), String> {
        download_only(app, config_dir, None).await
    }

    /// [`download`], staging nothing when `only` names another version.
    async fn download_only(
        app: &AppHandle,
        config_dir: &Path,
        only: Option<&str>,
    ) -> Result<(), String> {
        let Some(_busy) = DownloadGuard::claim() else {
            return Err("an update is already downloading".into());
        };
        if matches!(phase(), UpdatePhase::Downloading { .. }) {
            return Err("an update is already downloading".into());
        }
        let epoch = epoch_now();
        let update = check(app, config_dir)
            .await?
            .ok_or("no update to download")?;
        if !epoch_holds(epoch) {
            return Ok(());
        }
        let version = update.version.clone();
        if only.is_some_and(|only| only != version) {
            return Ok(());
        }
        // Drop any earlier ready package so Retry always fetches fresh bytes.
        {
            let mut staged = STAGED.lock().unwrap_or_else(|e| e.into_inner());
            if !epoch_holds(epoch) {
                return Ok(());
            }
            *staged = None;
        }
        if !set_phase_for(
            app,
            epoch,
            UpdatePhase::Downloading {
                version: version.clone(),
                pct: None,
            },
        ) {
            return Ok(());
        }

        let progress_app = app.clone();
        let progress_version = version.clone();
        let mut done = 0u64;
        // The opening Downloading emit already showed `pct: None`.
        let mut last_pct: Option<u8> = None;
        let bytes = update
            .download(
                |chunk, total| {
                    if !epoch_holds(epoch) {
                        return;
                    }
                    done = done.saturating_add(chunk as u64);
                    let pct = download_pct(done, total);
                    if !progress_advanced(&mut last_pct, pct) {
                        return;
                    }
                    set_phase_for(
                        &progress_app,
                        epoch,
                        UpdatePhase::Downloading {
                            version: progress_version.clone(),
                            pct,
                        },
                    );
                },
                || {},
            )
            .await;

        if !epoch_holds(epoch) {
            return Ok(());
        }
        match bytes {
            Ok(bytes) => {
                {
                    let mut staged = STAGED.lock().unwrap_or_else(|e| e.into_inner());
                    if !epoch_holds(epoch) {
                        return Ok(());
                    }
                    *staged = Some(Staged { update, bytes });
                }
                let note = ready_note_for(config_dir, &version, epoch, only.is_some());
                if !set_phase_for(
                    app,
                    epoch,
                    UpdatePhase::Ready {
                        version,
                        note,
                    },
                ) {
                    return Ok(());
                }
                Ok(())
            }
            Err(e) => {
                let note = format!("Couldn't download the update: {e}");
                if !set_phase_for(
                    app,
                    epoch,
                    UpdatePhase::Failed {
                        version: Some(version),
                        note: note.clone(),
                    },
                ) {
                    return Ok(());
                }
                Err(note)
            }
        }
    }

    /// Install the staged package and restart into it. On Windows the plugin
    /// starts the installer and exits after [`crate::before_update_exit`].
    /// Never called from download alone.
    ///
    /// `force` is true for a manual Restart / Install tap (warns but proceeds
    /// while a print is active). Auto install after a deferred print must pass
    /// `force: false` so a still-busy printer keeps the package staged.
    pub async fn apply(app: &AppHandle, config_dir: &Path, force: bool) -> Result<(), String> {
        apply_only(app, config_dir, force, None).await
    }

    /// [`apply`], installing nothing when `only` names another version.
    async fn apply_only(
        app: &AppHandle,
        config_dir: &Path,
        force: bool,
        only: Option<&str>,
    ) -> Result<(), String> {
        let epoch = epoch_now();
        let version_hint =
            staged_version().ok_or_else(|| "no update ready to restart into".to_string())?;
        if only.is_some_and(|only| only != version_hint) {
            return Ok(());
        }
        let busy = crate::update_defer::any_print_busy(config_dir);
        let plan = crate::update_defer::plan_apply(busy, force);
        {
            let _phase = PHASE.lock().unwrap_or_else(|e| e.into_inner());
            if !epoch_holds(epoch) {
                return Ok(());
            }
            crate::update_defer::record_plan(config_dir, &version_hint, &plan);
        }
        match plan {
            crate::update_defer::ApplyPlan::Defer { note } => {
                set_phase(
                    app,
                    UpdatePhase::Ready {
                        version: version_hint,
                        note: Some(note.to_string()),
                    },
                );
                return Ok(());
            }
            crate::update_defer::ApplyPlan::Proceed { warn } => {
                if let Some(warn) = warn {
                    // Keep Ready visible with the warning until install restarts.
                    set_phase(
                        app,
                        UpdatePhase::Ready {
                            version: version_hint.clone(),
                            note: Some(warn.to_string()),
                        },
                    );
                }
            }
        }

        let staged = {
            let mut slot = STAGED.lock().unwrap_or_else(|e| e.into_inner());
            if only.is_some() && slot.as_ref().map(|s| s.update.version.as_str()) != only {
                return Ok(());
            }
            slot.take()
        }
        .ok_or_else(|| "no update ready to restart into".to_string())?;
        let remote = staged.update.version.clone();
        let from = version();
        // Keep a signed copy of the previous version so a bad update can be
        // rolled back (crate::update_rollback). Without the copy the update
        // still installs.
        let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
        let exe = std::env::current_exe().unwrap_or_default();
        let os = std::env::consts::OS;
        match os {
            "linux" => {
                if let Some(target) = rollback_target(appimage.as_deref(), &exe, config_dir) {
                    if let Err(e) =
                        crate::update_rollback::prepare(config_dir, &target, &from, &remote)
                    {
                        eprintln!("update rollback prepare failed: {e}");
                        crate::update_rollback::abandon(config_dir);
                    }
                }
            }
            "windows" => {
                if let Err(e) =
                    crate::update_rollback::prepare_windows(config_dir, &exe, &from, &remote)
                {
                    eprintln!("update rollback prepare failed: {e}");
                    crate::update_rollback::abandon(config_dir);
                }
                // Must save before install: Windows exits inside the installer.
                if let Err(e) = crate::update_rollback::save_windows_candidate(
                    config_dir,
                    &remote,
                    &staged.bytes,
                    Some(staged.update.signature.as_str()),
                ) {
                    eprintln!("update rollback candidate save failed: {e}");
                }
            }
            "macos" => {
                if let Some(app_bundle) = crate::update_rollback::mac_app_bundle(&exe) {
                    if let Err(e) =
                        crate::update_rollback::prepare_mac(config_dir, &app_bundle, &from, &remote)
                    {
                        eprintln!("update rollback prepare failed: {e}");
                        crate::update_rollback::abandon(config_dir);
                    }
                } else {
                    eprintln!("update rollback prepare failed: not running from a .app");
                }
            }
            _ => {}
        }
        // Windows exits inside install, so record the visible restart first.
        if let Err(e) = mark_update_restart(config_dir) {
            eprintln!("update restart marker failed: {e}");
        }
        if let Err(e) = staged.update.install(staged.bytes) {
            clear_update_restart(config_dir);
            crate::update_rollback::abandon(config_dir);
            let note = format!("Couldn't install the update: {e}");
            set_phase(
                app,
                UpdatePhase::Failed {
                    version: Some(remote),
                    note: note.clone(),
                },
            );
            return Err(note);
        }
        crate::update_defer::clear_deferred(config_dir);
        set_phase(app, UpdatePhase::Idle);
        app.restart()
    }

    /// Install a print-deferred update once every known print is idle. Runs
    /// beside the release checks for as long as the app does.
    pub async fn watch_deferred(app: AppHandle, config_dir: PathBuf, at_launch: Duration) {
        let host = DeferredHost {
            app,
            dir: config_dir.clone(),
        };
        crate::update_defer::watch(&config_dir, &host, at_launch).await;
    }

    struct DeferredHost {
        app: AppHandle,
        dir: PathBuf,
    }

    impl crate::update_defer::Host for DeferredHost {
        async fn sleep(&self, wait: Duration) {
            tokio::time::sleep(wait).await;
        }

        async fn print_busy(&self) -> bool {
            let dir = self.dir.clone();
            tauri::async_runtime::spawn_blocking(move || crate::update_defer::any_print_busy(&dir))
                .await
                .unwrap_or(true)
        }

        fn downloading(&self) -> bool {
            downloading()
        }

        fn staged(&self) -> Option<String> {
            staged_version()
        }

        async fn check(&self) -> Result<Option<String>, String> {
            Ok(check(&self.app, &self.dir).await?.map(|u| u.version))
        }

        async fn download(&self, version: &str) -> Result<(), String> {
            download_only(&self.app, &self.dir, Some(version)).await
        }

        async fn install(&self, version: &str) -> Result<(), String> {
            apply_only(&self.app, &self.dir, false, Some(version)).await
        }
    }

    fn ready_note_for(
        config_dir: &Path,
        version: &str,
        epoch: u64,
        refetched: bool,
    ) -> Option<String> {
        let busy = crate::update_defer::any_print_busy(config_dir);
        let _phase = PHASE.lock().unwrap_or_else(|e| e.into_inner());
        if !epoch_holds(epoch) {
            return None;
        }
        crate::update_defer::record_staged(config_dir, version, busy, refetched).map(str::to_string)
    }
}

#[cfg(test)]
#[path = "shell_update_tests.rs"]
mod tests;
