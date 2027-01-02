// No console window behind the shell in Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // The frame-rate setup can install this binary as the probe (when no
    // bundled probe is found), with CAP_PERFMON on the file. A bare
    // `--fps-probe` only counts flips; every other path drops whatever
    // capabilities the exec gave first, so the shell never runs privileged.
    let mut argv = std::env::args().skip(1);
    if argv.next().as_deref() == Some(nyx_fps_probe::PROBE_ARG) && argv.next().is_none() {
        std::process::exit(nyx_fps_probe::run_probe());
    }
    nyx_fps_probe::drop_privileges();
    // Before `cli_reply`: uninstall scripts add `--version` so that an older
    // build, which doesn't know this flag, prints its version and leaves.
    #[cfg(desktop)]
    if std::env::args().nth(1).as_deref() == Some(WIPE_KEYCHAIN_ARG) {
        finish(
            nyx_agent::keyring_blob::wipe_app_credentials()
                .map(|n| format!("keychain wiped: {n} entries\n")),
        );
    }
    // Before `cli_reply` too: `node --help` is the companion help.
    #[cfg(desktop)]
    if std::env::args().nth(1).as_deref() == Some("node") {
        let args: Vec<String> = std::env::args().collect();
        // Inside an AppImage argv[0] is a mount that goes away on exit.
        let in_appimage = match (std::env::current_exe(), std::env::var_os("APPDIR")) {
            (Ok(exe), Some(dir)) => !dir.is_empty() && exe.starts_with(dir),
            _ => false,
        };
        let program = std::env::var("APPIMAGE")
            .ok()
            .filter(|p| in_appimage && !p.is_empty())
            .unwrap_or_else(|| args[0].clone());
        match nyx_shell::episode::run_node(nyx_shell::episode::hub_exe(), &program, &args[2..]) {
            Ok(code) => std::process::exit(code),
            Err(why) => finish(Err(why)),
        }
    }
    // Print and leave before the single-instance plugin, which would hand
    // these to an already running shell.
    if let Some(text) = cli_reply(std::env::args()) {
        print!("{text}");
        return;
    }
    nyx_shell::startup_timing::mark_process_start();
    #[cfg(desktop)]
    match std::env::args().nth(1).as_deref() {
        Some(nyx_shell::AUTOMATIONS_ARG) => nyx_shell::run_automations(),
        Some(INSTALL_ARG) => finish(nyx_shell::headless_service::install()),
        Some(REMOVE_ARG) => finish(nyx_shell::headless_service::remove()),
        Some(nyx_shell::fleet_service::FLEET_SERVICE_ARG) => {
            nyx_shell::fleet_service::run_fleet_service()
        }
        Some(nyx_shell::fleet_service::INSTALL_FLEET_ARG) => {
            finish(nyx_shell::fleet_service::install())
        }
        Some(nyx_shell::fleet_service::REMOVE_FLEET_ARG) => {
            finish(nyx_shell::fleet_service::remove())
        }
        _ => {}
    }
    nyx_shell::run()
}

/// Delete every credential the app saved in the OS keychain (uninstall).
#[cfg(desktop)]
const WIPE_KEYCHAIN_ARG: &str = "--wipe-keychain";

/// Set up, or remove, the login service that runs automations with the app
/// closed.
#[cfg(desktop)]
const INSTALL_ARG: &str = "--install-automations";
#[cfg(desktop)]
const REMOVE_ARG: &str = "--remove-automations";

/// Print a service step's result and leave: 0 when it worked.
#[cfg(desktop)]
fn finish(done: Result<String, String>) -> ! {
    match done {
        Ok(text) => {
            print!("{text}");
            std::process::exit(0)
        }
        Err(why) => {
            eprintln!("{why}");
            std::process::exit(1)
        }
    }
}

/// `--version` / `-V` and `--help` / `-h`, answered without starting the app.
fn cli_reply(args: impl IntoIterator<Item = String>) -> Option<String> {
    let version = env!("CARGO_PKG_VERSION");
    for arg in args.into_iter().skip(1) {
        match arg.as_str() {
            "--version" | "-V" => return Some(format!("nyx-agent {version}\n")),
            "--help" | "-h" => {
                return Some(format!(
                    "nyx-agent {version}\n\n  \
nyx-agent              open the app\n  \
nyx-agent --autostart  start in the tray (also --agent, --tray)\n  \
nyx-agent --automations  run scheduled automations with no window\n  \
nyx-agent --install-automations  keep automations running with the app closed\n  \
nyx-agent --remove-automations   stop that\n  \
nyx-agent --fleet-service        keep paired Fleet links connected with no window\n  \
nyx-agent --install-fleet-service  keep Fleet links running when the app is quit\n  \
nyx-agent --remove-fleet-service   stop that\n  \
nyx-agent node …       lend this computer to the app on another one (nyx-agent node --help)\n  \
nyx-agent --wipe-keychain  delete every credential the app saved (for uninstalling)\n  \
nyx-agent --version\n\n\
Headless tools (--mcp-self, bench local, --askpass) are in nyx-hub.\n"
                ))
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::cli_reply;

    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn version_and_help_answer_before_the_app_starts() {
        let version = format!("nyx-agent {}\n", env!("CARGO_PKG_VERSION"));
        assert_eq!(
            cli_reply(args(&["nyx-agent", "--version"])),
            Some(version.clone())
        );
        assert_eq!(cli_reply(args(&["nyx-agent", "-V"])), Some(version));
        let help = cli_reply(args(&["nyx-agent", "--help"])).expect("help");
        assert!(
            help.contains("  nyx-agent --autostart  start in the tray (also --agent, --tray)\n"),
            "{help}"
        );
        assert!(
            help.contains("  nyx-agent --automations  run scheduled automations with no window\n"),
            "{help}"
        );
        assert!(
            help.contains(
                "  nyx-agent --install-automations  keep automations running with the app closed\n"
            ),
            "{help}"
        );
        assert!(help.contains("are in nyx-hub."), "{help}");
        assert_eq!(cli_reply(args(&["nyx-agent", "-h"])), Some(help));
        assert_eq!(cli_reply(args(&["nyx-agent"])), None);
        assert_eq!(cli_reply(args(&["nyx-agent", "--autostart"])), None);
        assert_eq!(cli_reply(args(&["nyx-agent", "--automations"])), None);
        assert_eq!(
            cli_reply(args(&["nyx-agent", "--install-automations"])),
            None
        );
        let main = include_str!("main.rs");
        let body = main.split("fn main() {").nth(1).expect("main");
        assert!(
            body.find("cli_reply(").expect("cli_reply")
                < body.find("nyx_shell::run()").expect("run"),
            "--version must answer before the app and its single-instance hand-off start"
        );
    }
}
