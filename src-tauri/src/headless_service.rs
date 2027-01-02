//! A login service for `nyx-agent --automations`, so scheduled
//! automations keep firing after the app is closed: a systemd user unit on
//! Linux, a launchd agent on macOS, and a per-user `HKCU\...\Run` entry on
//! Windows (no elevation). Each runs as the signed-in user, never as root,
//! and restarts the run if it stops.
//!
//! `nyx-agent --install-automations` sets it up and starts it now;
//! `--remove-automations` stops and removes it. The open app still takes the
//! jobs over while it runs ([`nyx_core::scheduler_lease`]).

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::AUTOMATIONS_ARG;

/// The systemd unit's file name.
pub const UNIT: &str = "nyx-automations.service";
/// The launchd agent's label (and file name, with `.plist`).
pub const LABEL: &str = "dev.nyxagent.shell.automations";
/// The Windows Run-key / legacy Task Scheduler name.
pub fn task() -> &'static str {
    nyx_core::brand::filled("{product} automations")
}

/// Per-user startup key (no Administrator rights required).
pub const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// The systemd user unit that runs `exe --automations`.
pub fn systemd_unit(exe: &Path) -> String {
    format!(
        "[Unit]\n\
         Description={} scheduled automations (no window)\n\
         After=network-online.target\n\
         \n\
         [Service]\n\
         ExecStart=\"{}\" {AUTOMATIONS_ARG}\n\
         Restart=on-failure\n\
         RestartSec=30\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        nyx_core::brand::product_name(),
        systemd_quoted(&exe.to_string_lossy())
    )
}

/// Inside systemd's double quotes: `\` and `"` are escaped, and `%` (a
/// specifier) is doubled.
fn systemd_quoted(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
}

/// The launchd agent that runs `exe --automations` at login and keeps it up.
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
         \t\t<string>{AUTOMATIONS_ARG}</string>\n\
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

/// Registry Run value for `exe --automations`, quoted so paths with spaces work.
pub fn run_value(exe: &Path) -> String {
    format!("\"{}\" {AUTOMATIONS_ARG}", exe.to_string_lossy())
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

/// Where the unit or agent file goes under `home` (Windows keeps its task
/// in Task Scheduler, so there is no file).
pub fn service_file(home: &Path) -> Option<PathBuf> {
    service_file_in(home, std::env::var_os("XDG_CONFIG_HOME").as_deref())
}

/// [`service_file`] with `XDG_CONFIG_HOME` passed in.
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

/// The program a login service starts. Inside an AppImage the running binary
/// sits in a mount that goes away with the app, so that is the AppImage file.
pub(crate) fn service_exe() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Couldn't find this app: {e}"))?;
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
    Ok(service_exe_from(exe, appimage, appdir.as_deref()))
}

/// `appimage` when it names a file and `exe` runs from inside it. A binary
/// started from another AppImage's terminal inherits both variables.
pub(crate) fn service_exe_from(
    exe: PathBuf,
    appimage: Option<PathBuf>,
    appdir: Option<&Path>,
) -> PathBuf {
    let inside = appdir.is_none_or(|dir| {
        exe.starts_with(dir) || dir.canonicalize().is_ok_and(|real| exe.starts_with(real))
    });
    match appimage {
        Some(path) if inside && path.is_file() => path,
        _ => exe,
    }
}

/// The file a login service for `exe` is written as.
pub(crate) fn service_text(
    exe: &Path,
    plist: fn(&Path) -> String,
    unit: fn(&Path) -> String,
) -> String {
    if cfg!(target_os = "macos") {
        plist(exe)
    } else {
        unit(exe)
    }
}

/// Whether the unit file is there. One an older build pointed into an
/// AppImage mount is rewritten for this app and started.
pub(crate) fn unit_installed(file: &Path, name: &str, unit: fn(&Path) -> String) -> bool {
    if !file.is_file() {
        return false;
    }
    if cfg!(target_os = "linux") && !cfg!(test) {
        if let Ok(exe) = service_exe() {
            if repair_unit(file, &exe, unit) {
                let _ = run("systemctl", &["--user", "daemon-reload"])
                    .and_then(|()| run("systemctl", &["--user", "restart", "--no-block", name]));
            }
        }
    }
    true
}

/// Rewrites `file` with `unit(exe)` when its `ExecStart` is inside an
/// AppImage mount or extraction folder. True when it did.
pub(crate) fn repair_unit(file: &Path, exe: &Path, unit: fn(&Path) -> String) -> bool {
    let Ok(text) = std::fs::read_to_string(file) else {
        return false;
    };
    let stale = text
        .lines()
        .filter(|l| l.starts_with("ExecStart="))
        .any(|l| l.contains("/.mount_") || l.contains("/appimage_extracted_"));
    let fixed = unit(exe);
    stale && fixed != text && std::fs::write(file, fixed).is_ok()
}

/// Whether the login service is set up for this user.
pub fn installed() -> Result<bool, String> {
    let home = nyx_core::paths::user_home().ok_or("Couldn't find your home folder.")?;
    match service_file(&home) {
        Some(file) => Ok(unit_installed(&file, UNIT, systemd_unit)),
        None => Ok(windows_run_registered() || windows_legacy_task_registered()),
    }
}

/// Sets the service up for this binary and starts it. The text says what
/// was done.
pub fn install() -> Result<String, String> {
    let exe = service_exe()?;
    let home = nyx_core::paths::user_home().ok_or("Couldn't find your home folder.")?;
    match service_file(&home) {
        Some(file) => {
            let text = service_text(&exe, launchd_plist, systemd_unit);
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
            // A service that couldn't start isn't left to start at a later login.
            if let Err(why) = started {
                let _ = std::fs::remove_file(&file);
                return Err(why);
            }
            Ok(format!(
                "Automations now run with the app closed ({}).\n",
                file.display()
            ))
        }
        None => {
            install_windows_run(&exe)?;
            Ok(format!(
                "Automations now run with the app closed (startup \"{}\").\n",
                task()
            ))
        }
    }
}

/// Stops the service and removes it. Nothing set up is not an error.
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
    Ok("Automations run only while the app is open now.\n".into())
}

/// Past the 90 seconds systemd gives a service to stop.
const SERVICE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

fn windows_run_registered() -> bool {
    run("reg", &["query", RUN_KEY, "/v", task()]).is_ok()
}

fn windows_legacy_task_registered() -> bool {
    run("schtasks", &["/Query", "/TN", task()]).is_ok()
}

fn install_windows_run(exe: &Path) -> Result<(), String> {
    let args = reg_add_args(exe);
    run(
        "reg",
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
    )?;
    // Drop any elevated-era Task Scheduler entry so login doesn't start twice.
    let _ = run("schtasks", &["/Delete", "/TN", task(), "/F"]);
    stop_headless_instances();
    spawn_detached_headless(exe)?;
    Ok(())
}

fn remove_windows_run() {
    let args = reg_delete_args();
    let _ = run(
        "reg",
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    stop_headless_instances();
    let _ = run("schtasks", &["/End", "/TN", task()]);
    let _ = run("schtasks", &["/Delete", "/TN", task(), "/F"]);
}

/// Start `exe --automations` now (hidden / detached) so the toggle works
/// without waiting for the next login.
fn spawn_detached_headless(exe: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        let mut cmd = nyx_core::proc_util::command(exe);
        cmd.arg(AUTOMATIONS_ARG)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
        cmd.spawn()
            .map(|_| ())
            .map_err(|e| format!("Couldn't start the automations background service: {e}"))
    }
    #[cfg(not(windows))]
    {
        let _ = (exe, Stdio::null());
        Err("Background login service isn't available on this OS.".into())
    }
}

/// Stop running `--automations` processes only — never the GUI shell.
fn stop_headless_instances() {
    #[cfg(windows)]
    {
        let script = format!(
            "Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | \
             Where-Object {{ $_.Name -eq 'nyx-agent.exe' -and $_.CommandLine -like '*{arg}*' }} | \
             ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}",
            arg = AUTOMATIONS_ARG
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systemd_unit_runs_the_app_headless_and_restarts_it() {
        assert_eq!(
            systemd_unit(Path::new("/home/user/Apps/My App 100%/nyx-agent")),
            format!(
                "[Unit]\n\
                 Description={} scheduled automations (no window)\n\
                 After=network-online.target\n\
                 \n\
                 [Service]\n\
                 ExecStart=\"/home/user/Apps/My App 100%%/nyx-agent\" --automations\n\
                 Restart=on-failure\n\
                 RestartSec=30\n\
                 \n\
                 [Install]\n\
                 WantedBy=default.target\n",
                nyx_core::brand::product_name()
            )
        );
        assert_eq!(systemd_quoted(r#"a"b\c"#), r#"a\"b\\c"#);
    }

    #[test]
    fn the_launchd_agent_names_the_app_and_the_flag() {
        let plist = launchd_plist(Path::new("/Applications/A&B.app/Contents/MacOS/nyx-agent"));
        assert!(plist.contains("\t<string>dev.nyxagent.shell.automations</string>\n"));
        assert!(plist.contains(
            "\t\t<string>/Applications/A&amp;B.app/Contents/MacOS/nyx-agent</string>\n\t\t<string>--automations</string>\n"
        ));
        assert!(plist.contains("\t<key>RunAtLoad</key>\n\t<true/>\n"));
    }

    #[test]
    fn windows_run_value_quotes_paths_with_spaces() {
        let exe = Path::new(r"C:\Users\example\AppData\Local\Nyx Agent\nyx-agent.exe");
        assert_eq!(
            run_value(exe),
            r#""C:\Users\example\AppData\Local\Nyx Agent\nyx-agent.exe" --automations"#
        );
        assert_eq!(
            reg_add_args(exe),
            [
                "add",
                RUN_KEY,
                "/v",
                format!("{} automations", nyx_core::brand::product_name()).as_str(),
                "/t",
                "REG_SZ",
                "/d",
                r#""C:\Users\example\AppData\Local\Nyx Agent\nyx-agent.exe" --automations"#,
                "/f",
            ]
        );
        assert_eq!(
            reg_delete_args(),
            [
                "delete",
                RUN_KEY,
                "/v",
                format!("{} automations", nyx_core::brand::product_name()).as_str(),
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
        assert!(task().ends_with(" automations"));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn on_linux_the_unit_goes_in_the_user_systemd_folder() {
        let home = Path::new("/home/user");
        assert_eq!(
            service_file_in(home, None),
            Some(PathBuf::from(
                "/home/user/.config/systemd/user/nyx-automations.service"
            ))
        );
        assert_eq!(
            service_file_in(home, Some(std::ffi::OsStr::new(""))),
            service_file_in(home, None)
        );
        assert_eq!(
            service_file_in(home, Some(std::ffi::OsStr::new("/home/user/cfg"))),
            Some(PathBuf::from(
                "/home/user/cfg/systemd/user/nyx-automations.service"
            ))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_appimage_unit_starts_the_appimage_file() {
        let dir = std::env::temp_dir().join(format!("svc--automations-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("Nyx.AppImage");
        std::fs::write(&image, "image").unwrap();
        let mount = dir.join(".mount_nyxabc");
        let mounted = mount.join("usr").join("bin").join("nyx-agent");
        let exe = service_exe_from(mounted.clone(), Some(image.clone()), Some(&mount));
        let want = format!("ExecStart=\"{}\" --automations\n", image.display());
        assert!(systemd_unit(&exe).contains(&want), "{}", systemd_unit(&exe));

        // A unit an older build wrote is repaired once.
        let file = dir.join(UNIT);
        std::fs::write(&file, systemd_unit(&mounted)).unwrap();
        assert!(repair_unit(&file, &exe, systemd_unit));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            systemd_unit(&image)
        );
        assert!(!repair_unit(&file, &exe, systemd_unit));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_plain_binary_keeps_its_own_path() {
        let dir = std::env::temp_dir().join(format!("svc-plain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let other = dir.join("Other.AppImage");
        std::fs::write(&other, "image").unwrap();
        let exe = PathBuf::from("/usr/bin/nyx-agent");
        let pick = |image: Option<PathBuf>, appdir: Option<&Path>| {
            service_exe_from(exe.clone(), image, appdir)
        };
        assert_eq!(pick(None, None), exe);
        assert_eq!(pick(Some(dir.join("gone.AppImage")), None), exe);
        assert_eq!(pick(Some(other), Some(&dir.join(".mount_other"))), exe);
        let file = dir.join(UNIT);
        std::fs::write(&file, systemd_unit(Path::new("/opt/nyx/nyx-agent"))).unwrap();
        assert!(!repair_unit(&file, &exe, systemd_unit));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
