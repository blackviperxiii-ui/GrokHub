//! Optional headless background service for persistent Fleet links
//! (`nyx-agent --fleet-service`), plus Fleet link & unpair IPC commands.
//!
//! - Cross-platform user login service: systemd user unit on Linux, LaunchAgent
//!   on macOS, and a limited-rights logon task on Windows.
//! - Coordinates with an open GUI shell via `fleet-lease.json` so the headless
//!   runner yields port 18766 while the window or tray app is running and
//!   resumes automatically when the app closes or after reboot.

use std::path::{Path, PathBuf};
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

/// The Windows Task Scheduler task name.
pub fn task() -> &'static str {
    nyx_core::brand::filled("{product} fleet")
}

/// View returned to Settings / Devices for the optional background service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetServiceView {
    /// True when the login service is installed on this OS.
    pub service_installed: bool,
    /// True when closing the window keeps links alive in the tray (default true).
    pub close_to_tray: bool,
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

pub fn schtasks_create(exe: &Path) -> Vec<String> {
    [
        "/Create",
        "/TN",
        task(),
        "/TR",
        &format!("\"{}\" {FLEET_SERVICE_ARG}", exe.to_string_lossy()),
        "/SC",
        "ONLOGON",
        "/RL",
        "LIMITED",
        "/F",
    ]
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
        Some(file) => Ok(file.is_file()),
        None => Ok(run("schtasks", &["/Query", "/TN", task()]).is_ok()),
    }
}

pub fn install() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Couldn't find this app: {e}"))?;
    let home = nyx_core::paths::user_home().ok_or("Couldn't find your home folder.")?;
    match service_file(&home) {
        Some(file) => {
            let text = if cfg!(target_os = "macos") {
                launchd_plist(&exe)
            } else {
                systemd_unit(&exe)
            };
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
            let args = schtasks_create(&exe);
            run(
                "schtasks",
                &args.iter().map(String::as_str).collect::<Vec<_>>(),
            )?;
            run("schtasks", &["/Run", "/TN", task()])?;
            Ok(format!(
                "Fleet links now stay connected when the app is quit (task \"{}\").\n",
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
            let _ = run("schtasks", &["/End", "/TN", task()]);
            let _ = run("schtasks", &["/Delete", "/TN", task(), "/F"]);
        }
    }
    Ok("Fleet links run while the app is open or in the tray.\n".into())
}

fn run(program: &str, args: &[&str]) -> Result<(), String> {
    let mut cmd = nyx_core::proc_util::command(program);
    cmd.args(args);
    nyx_core::proc_util::hide_windows_console(&mut cmd);
    nyx_core::proc_util::output_within(&mut cmd, Duration::from_secs(10), 64 * 1024)
        .map(|_| ())
        .ok_or_else(|| format!("{program} {} failed.", args.join(" ")))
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
) -> Result<FleetServiceView, String> {
    let close_to_tray = state
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .close_to_tray;
    off_main(move || FleetServiceView {
        service_installed: installed().unwrap_or(false),
        close_to_tray,
    })
    .await
}

#[tauri::command]
pub(crate) async fn set_fleet_service(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<FleetServiceView, String> {
    let close_to_tray = state
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .close_to_tray;
    off_main(move || {
        if on {
            install()?;
        } else {
            remove()?;
        }
        Ok(FleetServiceView {
            service_installed: installed().unwrap_or(false),
            close_to_tray,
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
    fn windows_task_runs_fleet_service_with_limited_rights() {
        let args = schtasks_create(Path::new(r"C:\Program Files\Nyx\nyx-agent.exe"));
        assert_eq!(
            args,
            [
                "/Create",
                "/TN",
                format!("{} fleet", nyx_core::brand::product_name()).as_str(),
                "/TR",
                r#""C:\Program Files\Nyx\nyx-agent.exe" --fleet-service"#,
                "/SC",
                "ONLOGON",
                "/RL",
                "LIMITED",
                "/F",
            ]
        );
    }
}
