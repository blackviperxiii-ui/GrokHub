//! Optional headless background service for persistent Fleet links
//! (`nyx-agent --fleet-service`), plus Fleet link & unpair IPC commands.
//!
//! - Cross-platform user login service: systemd user unit on Linux, LaunchAgent
//!   on macOS, and a per-user `HKCU\...\Run` entry on Windows (no elevation).
//! - Coordinates with an open GUI shell via `fleet-lease.json` so the headless
//!   runner yields port 18766 while the window or tray app is running and
//!   resumes automatically when the app closes or after reboot.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use nyx_core::fleet_reconnect::{
    clear_fleet_lease_if_owned, headless_fleet_may_run, read_fleet_lease, write_fleet_lease,
    FleetLease, FleetLeaseOwner, FLEET_LEASE_BEAT_MS,
};
use serde::Serialize;
use tauri::State;

use crate::{hub_join, hub_share, off_main, ShellState};

pub const FLEET_SERVICE_ARG: &str = "--fleet-service";
pub const INSTALL_FLEET_ARG: &str = "--install-fleet-service";
pub const REMOVE_FLEET_ARG: &str = "--remove-fleet-service";

/// The systemd user unit file name.
pub const UNIT: &str = "nyx-fleet.service";
/// The launchd agent label (and `.plist` stem).
pub const LABEL: &str = "dev.nyxagent.shell.fleet";

/// The Windows Run-key / legacy Task Scheduler name.
pub fn task() -> &'static str {
    nyx_core::brand::filled("{product} fleet")
}

/// Per-user startup key (no Administrator rights required).
pub const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// Past the 90 seconds systemd gives a service to stop.
const SERVICE_TIMEOUT: Duration = Duration::from_secs(120);

/// View returned to Settings / Devices for the optional background service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetServiceView {
    /// True when the login service is installed on this OS.
    pub service_installed: bool,
    /// True when closing the window keeps links alive in the tray (default true).
    pub close_to_tray: bool,
    /// Startup legacy plaintext snapshot cleanup error, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_cleanup_error: Option<String>,
}

pub fn systemd_unit(exe: &Path) -> String {
    format!(
        "[Unit]\n\
         Description={} persistent Fleet links (no window)\n\
         After=network-online.target\n\
         \n\
         [Service]\n\
         ExecStart=\"{}\" {FLEET_SERVICE_ARG}\n\
         Restart=on-failure\n\
         RestartSec=15\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        nyx_core::brand::product_name(),
        systemd_quoted(&exe.to_string_lossy())
    )
}

fn systemd_quoted(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
}

pub fn launchd_plist(exe: &Path) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{LABEL}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{}</string>\n\
         \t\t<string>{FLEET_SERVICE_ARG}</string>\n\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>KeepAlive</key>\n\
         \t<dict>\n\
         \t\t<key>SuccessfulExit</key>\n\
         \t\t<false/>\n\
         \t</dict>\n\
         </dict>\n\
         </plist>\n",
        xml_escaped(&exe.to_string_lossy())
    )
}

fn xml_escaped(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Registry Run value for `exe --fleet-service`, quoted so paths with spaces work.
pub fn run_value(exe: &Path) -> String {
    format!("\"{}\" {FLEET_SERVICE_ARG}", exe.to_string_lossy())
}

/// `reg add` argv that registers the per-user Run entry for `exe`.
pub fn reg_add_args(exe: &Path) -> Vec<String> {
    [
        "add",
        RUN_KEY,
        "/v",
        task(),
        "/t",
        "REG_SZ",
        "/d",
        &run_value(exe),
        "/f",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// `reg delete` argv that removes the per-user Run entry.
pub fn reg_delete_args() -> Vec<String> {
    ["delete", RUN_KEY, "/v", task(), "/f"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

pub fn service_file(home: &Path) -> Option<PathBuf> {
    service_file_in(home, std::env::var_os("XDG_CONFIG_HOME").as_deref())
}

fn service_file_in(home: &Path, xdg_config: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        Some(
            home.join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist")),
        )
    } else if cfg!(windows) {
        None
    } else {
        let config = xdg_config
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        Some(config.join("systemd/user").join(UNIT))
    }
}

pub fn installed() -> Result<bool, String> {
    let home = nyx_core::paths::user_home().ok_or("Couldn't find your home folder.")?;
    match service_file(&home) {
        Some(file) => Ok(crate::headless_service::unit_installed(
            &file,
            UNIT,
            systemd_unit,
        )),
        None => Ok(windows_run_registered() || windows_legacy_task_registered()),
    }
}

pub fn install() -> Result<String, String> {
    let exe = crate::headless_service::service_exe()?;
    let home = nyx_core::paths::user_home().ok_or("Couldn't find your home folder.")?;
    match service_file(&home) {
        Some(file) => {
            let text = crate::headless_service::service_text(&exe, launchd_plist, systemd_unit);
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(&file, text).map_err(|e| e.to_string())?;
            let started = if cfg!(target_os = "macos") {
                run("launchctl", &["load", "-w", &file.to_string_lossy()])
            } else {
                run("systemctl", &["--user", "daemon-reload"])
                    .and_then(|()| run("systemctl", &["--user", "enable", "--now", UNIT]))
            };
            if let Err(why) = started {
                let _ = std::fs::remove_file(&file);
                return Err(why);
            }
            Ok(format!(
                "Fleet links now stay connected when the app is quit ({}).\n",
                file.display()
            ))
        }
        None => {
            install_windows_run(&exe)?;
            Ok(format!(
                "Fleet links now stay connected when the app is quit (startup \"{}\").\n",
                task()
            ))
        }
    }
}

pub fn remove() -> Result<String, String> {
    let home = nyx_core::paths::user_home().ok_or("Couldn't find your home folder.")?;
    match service_file(&home) {
        Some(file) => {
            if cfg!(target_os = "macos") {
                let _ = run("launchctl", &["unload", "-w", &file.to_string_lossy()]);
            } else {
                let _ = run("systemctl", &["--user", "disable", "--now", UNIT]);
            }
            match std::fs::remove_file(&file) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
            if !cfg!(target_os = "macos") {
                let _ = run("systemctl", &["--user", "daemon-reload"]);
            }
        }
        None => {
            remove_windows_run();
        }
    }
    Ok("Fleet links run while the app is open or in the tray.\n".into())
}

fn windows_run_registered() -> bool {
    run("reg", &["query", RUN_KEY, "/v", task()]).is_ok()
}

fn windows_legacy_task_registered() -> bool {
    run("schtasks", &["/Query", "/TN", task()]).is_ok()
}

fn install_windows_run(exe: &Path) -> Result<(), String> {
    let args = reg_add_args(exe);
    run("reg", &args.iter().map(String::as_str).collect::<Vec<_>>())?;
    // Drop any elevated-era Task Scheduler entry so login doesn't start twice.
    let _ = run("schtasks", &["/Delete", "/TN", task(), "/F"]);
    stop_headless_instances();
    spawn_detached_headless(exe)?;
    Ok(())
}

fn remove_windows_run() {
    let args = reg_delete_args();
    let _ = run("reg", &args.iter().map(String::as_str).collect::<Vec<_>>());
    stop_headless_instances();
    let _ = run("schtasks", &["/End", "/TN", task()]);
    let _ = run("schtasks", &["/Delete", "/TN", task(), "/F"]);
}

/// Start `exe --fleet-service` now (hidden / detached) so the toggle works
/// without waiting for the next login.
fn spawn_detached_headless(exe: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        let mut cmd = nyx_core::proc_util::command(exe);
        cmd.arg(FLEET_SERVICE_ARG)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
        cmd.spawn()
            .map(|_| ())
            .map_err(|e| format!("Couldn't start the Fleet background service: {e}"))
    }
    #[cfg(not(windows))]
    {
        let _ = (exe, Stdio::null());
        Err("Background login service isn't available on this OS.".into())
    }
}

/// Stop running `--fleet-service` processes only — never the GUI shell.
fn stop_headless_instances() {
    #[cfg(windows)]
    {
        let script = format!(
            "Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | \
             Where-Object {{ $_.Name -eq 'nyx-agent.exe' -and $_.CommandLine -like '*{arg}*' }} | \
             ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}",
            arg = FLEET_SERVICE_ARG
        );
        let _ = run(
            "powershell",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                &script,
            ],
        );
    }
}

fn run(program: &str, args: &[&str]) -> Result<(), String> {
    let mut cmd = nyx_core::proc_util::command(program);
    cmd.args(args);
    let out = nyx_core::proc_util::output_whole(&mut cmd, SERVICE_TIMEOUT, 1024 * 1024)
        .map_err(|e| format!("Couldn't run {program}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let why = stderr.trim();
        let why = if why.is_empty() { stdout.trim() } else { why };
        let why = if why.is_empty() { "failed." } else { why };
        Err(format!("{program} {}: {why}", args.join(" ")))
    }
}

static SHELL_LEASE_STOP: AtomicBool = AtomicBool::new(false);

/// Start the GUI shell's lease heartbeat so `--fleet-service` yields port 18766
/// while the GUI shell is active (including in the tray).
pub fn start_shell_lease(config_dir: PathBuf) {
    SHELL_LEASE_STOP.store(false, Ordering::SeqCst);
    let pid = std::process::id();
    let _ = write_fleet_lease(
        &config_dir,
        &FleetLease {
            owner: FleetLeaseOwner::Shell,
            pid,
            beat_ms: nyx_core::now_ms(),
        },
    );
    std::thread::spawn(move || {
        // Repairs a unit an older build left pointing into an AppImage mount.
        if cfg!(target_os = "linux") {
            let _ = installed();
        }
        let step = Duration::from_millis(250);
        let beat = Duration::from_millis(FLEET_LEASE_BEAT_MS);
        while !SHELL_LEASE_STOP.load(Ordering::SeqCst) {
            let mut waited = Duration::ZERO;
            while waited < beat && !SHELL_LEASE_STOP.load(Ordering::SeqCst) {
                std::thread::sleep(step.min(beat - waited));
                waited += step;
            }
            if SHELL_LEASE_STOP.load(Ordering::SeqCst) {
                break;
            }
            let _ = write_fleet_lease(
                &config_dir,
                &FleetLease {
                    owner: FleetLeaseOwner::Shell,
                    pid,
                    beat_ms: nyx_core::now_ms(),
                },
            );
        }
    });
}

/// Remove the shell's fleet lease on clean exit or before an update restart.
pub fn release_shell_lease(config_dir: &Path) {
    SHELL_LEASE_STOP.store(true, Ordering::SeqCst);
    clear_fleet_lease_if_owned(config_dir, FleetLeaseOwner::Shell, std::process::id());
}

/// Headless entrypoint for `nyx-agent --fleet-service`: keeps paired Fleet
/// links alive when the GUI window/tray is not running, yielding whenever the
/// GUI shell owns the lease.
pub fn run_fleet_service() -> ! {
    let _ = nyx_core::paths::migrate_startup_dirs();
    let config_dir = nyx_agent::perm::config_dir();
    nyx_agent::harness::use_os_keyring();
    let _ = crate::hub_send::retire_legacy_sync_grants(&config_dir);
    let pid = std::process::id();

    let mut running: Option<(
        Option<nyx_hub::ServerHandle>,
        Arc<AtomicBool>,
        Arc<hub_share::HubShare>,
    )> = None;

    loop {
        let now = nyx_core::now_ms();
        let may_run = headless_fleet_may_run(read_fleet_lease(&config_dir).as_ref(), pid, now);
        if may_run {
            let _ = write_fleet_lease(
                &config_dir,
                &FleetLease {
                    owner: FleetLeaseOwner::Headless,
                    pid,
                    beat_ms: now,
                },
            );
            if running.is_none() {
                let share = Arc::new(hub_share::HubShare::open_headless(&config_dir));
                let srv = match share.resume_stoppable() {
                    Ok(handle) => handle,
                    Err(e) => {
                        eprintln!("fleet-service: couldn't resume hub listener: {e}");
                        None
                    }
                };
                let stop = Arc::new(AtomicBool::new(false));
                hub_join::start_with_stop(
                    config_dir.clone(),
                    Arc::clone(&share),
                    Arc::clone(&stop),
                );
                running = Some((srv, stop, share));
            }
        } else if let Some((srv, stop, share)) = running.take() {
            stop.store(true, Ordering::SeqCst);
            hub_join::notify_wake();
            if let Some(handle) = srv {
                handle.stop();
            }
            nyx_core::stop_advertise();
            share.save();
            clear_fleet_lease_if_owned(&config_dir, FleetLeaseOwner::Headless, pid);
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

#[tauri::command]
pub(crate) async fn get_fleet_links(
    state: State<'_, ShellState>,
) -> Result<Vec<hub_join::FleetLinkView>, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_join::fleet_links(&dir)).await
}

#[tauri::command]
pub(crate) async fn get_sync_recovery_status(
    state: State<'_, ShellState>,
) -> Result<nyx_core::sync_recovery::SyncRecoveryStatus, String> {
    let dir = state.config_dir.clone();
    off_main(move || nyx_core::sync_recovery::load_recovery_status(&dir)).await
}

#[tauri::command]
pub(crate) async fn unpair_fleet_peer(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
    hub_id: String,
) -> Result<Vec<hub_join::FleetLinkView>, String> {
    let dir = state.config_dir.clone();
    let share: Arc<hub_share::HubShare> = Arc::clone(share.inner());
    off_main(move || {
        let local_id = share.fleet().0;
        // A mesh link row is the other computer's own join here: ending it
        // ends that pairing on this hub too, so no access is left behind.
        let mesh = hub_join::is_mesh_link(&dir, &hub_id);
        let links = hub_join::unpair_peer(&dir, &hub_id, &local_id);
        if mesh {
            let _ = share.unpair_peer(&hub_id);
        }
        links
    })
    .await?
}

#[tauri::command]
pub(crate) async fn sync_fleet_peer(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
    hub_id: String,
) -> Result<Vec<hub_join::FleetLinkView>, String> {
    let dir = state.config_dir.clone();
    let local_device_id = share.fleet().0;
    off_main(move || hub_join::sync_now(&dir, &hub_id, &local_device_id)).await?
}

#[tauri::command]
pub(crate) async fn ensure_chat_attachment(
    state: State<'_, ShellState>,
    conversation_id: String,
    name: String,
) -> Result<nyx_core::mesh_chat::BlobFetchStatus, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_join::ensure_chat_attachment(&dir, &conversation_id, &name)).await?
}

#[tauri::command]
pub(crate) async fn list_chat_deferred_attachments(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<Vec<nyx_core::mesh_chat::DeferredAttachment>, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        Ok(hub_join::list_chat_deferred_attachments(
            &dir,
            &conversation_id,
        ))
    })
    .await?
}

#[tauri::command]
pub(crate) async fn unpair_share_peer(
    share: State<'_, Arc<hub_share::HubShare>>,
    peer_id: String,
) -> Result<hub_share::ShareView, String> {
    let share = Arc::clone(&share);
    off_main(move || share.unpair_peer(&peer_id)).await?
}

#[tauri::command]
pub(crate) async fn get_fleet_service(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<FleetServiceView, String> {
    let close_to_tray = state
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .close_to_tray;
    let snapshot_cleanup_error = share.snapshot_cleanup_error();
    off_main(move || FleetServiceView {
        service_installed: installed().unwrap_or(false),
        close_to_tray,
        snapshot_cleanup_error,
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_sync_personal_locations(
    state: State<'_, ShellState>,
) -> Result<bool, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        Ok(nyx_core::app_json::bool_or(
            &dir,
            nyx_core::app_json::SYNC_PERSONAL_LOCATIONS_KEY,
            false,
        ))
    })
    .await?
}

#[tauri::command]
pub(crate) async fn set_sync_personal_locations(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<bool, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        nyx_core::app_json::patch(
            &dir,
            &[(
                nyx_core::app_json::SYNC_PERSONAL_LOCATIONS_KEY,
                serde_json::Value::Bool(on),
            )],
        )?;
        let _ = nyx_core::sync_settings::set_category_enabled(
            &dir,
            nyx_core::sync_settings::SyncCategory::SavedLocations,
            on,
        );
        hub_join::emit_sync_status(&dir, true);
        Ok(on)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn set_fleet_service(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
    on: bool,
) -> Result<FleetServiceView, String> {
    let close_to_tray = state
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .close_to_tray;
    let snapshot_cleanup_error = share.snapshot_cleanup_error();
    off_main(move || {
        if on {
            install()?;
        } else {
            remove()?;
        }
        Ok(FleetServiceView {
            service_installed: installed().unwrap_or(false),
            close_to_tray,
            snapshot_cleanup_error,
        })
    })
    .await?
}

#[tauri::command]
pub(crate) async fn retry_snapshot_cleanup(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<FleetServiceView, String> {
    let close_to_tray = state
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .close_to_tray;
    let share = Arc::clone(&share);
    off_main(move || {
        share.retry_snapshot_cleanup()?;
        Ok(FleetServiceView {
            service_installed: installed().unwrap_or(false),
            close_to_tray,
            snapshot_cleanup_error: share.snapshot_cleanup_error(),
        })
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_unit_runs_fleet_service_headless() {
        let unit = systemd_unit(Path::new("/home/user/Apps/Nyx/nyx-agent"));
        assert!(unit.contains("ExecStart=\"/home/user/Apps/Nyx/nyx-agent\" --fleet-service\n"));
        assert!(unit.contains("Restart=on-failure\n"));
    }

    #[test]
    fn launchd_plist_runs_fleet_service() {
        let plist = launchd_plist(Path::new("/Applications/Nyx.app/Contents/MacOS/nyx-agent"));
        assert!(plist.contains("<string>dev.nyxagent.shell.fleet</string>"));
        assert!(plist.contains("<string>--fleet-service</string>"));
    }

    #[test]
    fn windows_run_value_quotes_paths_with_spaces() {
        let exe = Path::new(r"C:\Users\example\AppData\Local\Nyx Agent\nyx-agent.exe");
        assert_eq!(
            run_value(exe),
            r#""C:\Users\example\AppData\Local\Nyx Agent\nyx-agent.exe" --fleet-service"#
        );
        let args = reg_add_args(exe);
        assert_eq!(
            args,
            [
                "add",
                RUN_KEY,
                "/v",
                format!("{} fleet", nyx_core::brand::product_name()).as_str(),
                "/t",
                "REG_SZ",
                "/d",
                r#""C:\Users\example\AppData\Local\Nyx Agent\nyx-agent.exe" --fleet-service"#,
                "/f",
            ]
        );
        assert_eq!(
            reg_delete_args(),
            [
                "delete",
                RUN_KEY,
                "/v",
                format!("{} fleet", nyx_core::brand::product_name()).as_str(),
                "/f",
            ]
        );
    }

    #[test]
    fn windows_run_key_is_per_user_hkcu() {
        assert_eq!(
            RUN_KEY,
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run"
        );
        assert!(task().ends_with(" fleet"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_appimage_unit_starts_the_appimage_file() {
        let dir = std::env::temp_dir().join(format!("svc--fleet-service-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("Nyx.AppImage");
        std::fs::write(&image, "image").unwrap();
        let mount = dir.join(".mount_nyxabc");
        let mounted = mount.join("usr").join("bin").join("nyx-agent");
        let exe = crate::headless_service::service_exe_from(
            mounted.clone(),
            Some(image.clone()),
            Some(&mount),
        );
        let want = format!("ExecStart=\"{}\" --fleet-service\n", image.display());
        assert!(systemd_unit(&exe).contains(&want), "{}", systemd_unit(&exe));

        // A unit an older build wrote is repaired once.
        let file = dir.join(UNIT);
        std::fs::write(&file, systemd_unit(&mounted)).unwrap();
        assert!(crate::headless_service::repair_unit(
            &file,
            &exe,
            systemd_unit
        ));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            systemd_unit(&image)
        );
        assert!(!crate::headless_service::repair_unit(
            &file,
            &exe,
            systemd_unit
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
