//! LAN hub — same /v1 contract as grokhub --hub — plus the headless tools
//! the desktop shell has no console for (`--mcp-self`, `--mcp-desktop`,
//! `--mcp-cua`, `--mcp-bridge`, `--doctor`, `--oauth`, `--update`, `--askpass`,
//! `bench local`).

use grokhub_core::DEFAULT_PORT;
use grokhub_hub::{askpass_socket, parse_args, Launch};
use std::env;
use std::path::PathBuf;

const STATE_FILE: &str = "hub-state.json";

/// The hub's state lives in the same app folder as everything else
/// (`%APPDATA%\GrokHub` on Windows). Older hubs ignored `%APPDATA%` and wrote
/// under `$HOME/.config/GrokHub`; that copy is brought over once and kept.
fn persist_path() -> PathBuf {
    let path = grokhub_core::paths::config_dir().join(STATE_FILE);
    if grokhub_core::paths::env_config_dir().is_none() {
        let legacy = env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join(".config/GrokHub").join(STATE_FILE));
        adopt_legacy_state(&path, legacy.as_deref());
    }
    path
}

/// Copy `legacy` to `path` when only the old file exists. Never moves or
/// deletes the old one.
fn adopt_legacy_state(path: &std::path::Path, legacy: Option<&std::path::Path>) {
    let Some(legacy) = legacy else { return };
    if legacy == path || path.exists() || !legacy.is_file() {
        return;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::copy(legacy, path) {
        eprintln!("hub: couldn't bring over {}: {e}", legacy.display());
    }
}

/// What `grokhub-hub --help` prints.
fn help_text(version: &str) -> String {
    format!(
        "grokhub-hub {version} — LAN /v1 hub and headless tools\n\n  \
grokhub-hub              listen on GROKHUB_HUB_PORT or :18766 (also --hub)\n  \
grokhub-hub --mcp-self   the agent's skill, connection and automation tools on stdin\n  \
grokhub-hub --mcp-desktop  desktop tools on stdin (Settings switch and hard gate)\n  \
grokhub-hub --mcp-cua    Cua Driver gate on stdin (Linux, cuaDriver flag)\n  \
grokhub-hub --mcp-bridge read-only unsealed memory search and automation status on stdin\n  \
grokhub-hub --doctor [--fix]  auth / memory / hub / security checks\n  \
grokhub-hub --oauth      sign in with Grok (device code) for the desktop app\n  \
grokhub-hub --update     how this install updates (runs nothing)\n  \
grokhub-hub bench local  on-device speed + eval\n  \
grokhub-hub routine run <name> [--dry-run] [--set key=value]  a saved routine, no model\n  \
grokhub-hub routine allow|revoke <name>  let its change steps run unattended, or not\n  \
grokhub-hub routine undo <name>  take back its newest save\n  \
grokhub-hub node <pair|offer|run|wake|status|forget>  lend this device to the app on another computer\n  \
grokhub-hub --askpass <socket>  answer a sudo prompt (the app runs this)\n  \
grokhub-hub --version\n  \
grokhub-hub --help\n"
    )
}

fn main() {
    let args: Vec<String> = env::args().collect();
    // `sudo`'s helper: answer it and leave before anything else starts.
    if let Some(socket) = askpass_socket(&args) {
        std::process::exit(grokhub_agent::sudo_pass::client(socket));
    }
    let launch = parse_args(&args);
    if launch.uses_os_stores() {
        use_os_stores();
    }
    if matches!(launch, Launch::Serve) {
        let _ = grokhub_core::paths::migrate_startup_dirs();
    }
    match launch {
        Launch::Version => {
            println!("{}", env!("CARGO_PKG_VERSION"));
        }
        Launch::Help => {
            eprint!("{}", help_text(env!("CARGO_PKG_VERSION")));
        }
        Launch::McpSelf => {
            let dir = grokhub_core::paths::config_dir();
            std::process::exit(grokhub_agent::self_manage::mcp::run_stdio(&dir));
        }
        Launch::McpDesktop => {
            grokhub_desktop::host::install_standalone();
            std::process::exit(grokhub_desktop::run_stdio());
        }
        Launch::McpCua => {
            grokhub_desktop::host::install_standalone();
            std::process::exit(grokhub_desktop::run_cua_stdio());
        }
        Launch::McpBridge => {
            let dir = grokhub_core::paths::config_dir();
            std::process::exit(grokhub_hub::mcp_bridge::run_stdio(&dir));
        }
        Launch::Doctor { fix } => {
            let dir = grokhub_core::paths::config_dir();
            let (text, ok) =
                grokhub_hub::doctor::report(&grokhub_hub::doctor::gather(&dir, hub_port(), fix));
            print!("{text}");
            std::process::exit(if ok { 0 } else { 1 });
        }
        Launch::OAuth => {
            std::process::exit(grokhub_hub::oauth_cli::run(
                &grokhub_agent::xai_keychain::Keychain,
                &std::thread::sleep,
                &mut std::io::stdout(),
                &mut std::io::stderr(),
            ));
        }
        Launch::Update => {
            use grokhub_hub::update::{advice, install_kind};
            let exe = env::current_exe().unwrap_or_default();
            let appimage = env::var("APPIMAGE").ok();
            let config = grokhub_core::paths::config_dir();
            println!(
                "{}",
                advice(install_kind(
                    env::consts::OS,
                    &exe,
                    appimage.as_deref(),
                    Some(config.as_path()),
                ))
            );
        }
        Launch::BenchLocal => {
            std::process::exit(grokhub_agent::route::local_bench::run_cli());
        }
        Launch::RoutineRun => {
            std::process::exit(grokhub_agent::routine_run::run_cli(
                &args[3..],
                &grokhub_core::paths::config_dir(),
            ));
        }
        Launch::RoutineManage => {
            std::process::exit(grokhub_agent::routine_consent::run_cli(
                &args[2..],
                &grokhub_core::paths::config_dir(),
            ));
        }
        Launch::Node => {
            std::process::exit(grokhub_hub::node_client::run_cli(&args[2..]));
        }
        Launch::Serve => {
            let port = hub_port();
            let banner = format!("grokhub-hub {}", env!("CARGO_PKG_VERSION"));
            if let Err(e) = grokhub_hub::run(port, persist_path(), &banner) {
                eprintln!("hub failed: {e}");
                std::process::exit(1);
            }
        }
    }
}

fn hub_port() -> u16 {
    grokhub_core::brand::env_var_compat("NYX_HUB_PORT", "GROKHUB_HUB_PORT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

/// The same OS keyring and provider vault the apps use, so a token the
/// tools save is one the app can read.
fn use_os_stores() {
    grokhub_agent::harness::use_os_keyring();
    grokhub_agent::route::providers::use_os_vault();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hub-state-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn help_lists_every_tool() {
        let help = help_text("3.5.0");
        assert!(
            help.starts_with("grokhub-hub 3.5.0 — LAN /v1 hub and headless tools\n"),
            "{help}"
        );
        for line in [
            "  grokhub-hub              listen on GROKHUB_HUB_PORT or :18766 (also --hub)\n",
            "  grokhub-hub --mcp-self   the agent's skill, connection and automation tools on stdin\n",
            "  grokhub-hub bench local  on-device speed + eval\n",
            "  grokhub-hub routine run <name> [--dry-run] [--set key=value]  a saved routine, no model\n",
            "  grokhub-hub routine allow|revoke <name>  let its change steps run unattended, or not\n",
            "  grokhub-hub routine undo <name>  take back its newest save\n",
            "  grokhub-hub node <pair|offer|run|wake|status|forget>  lend this device to the app on another computer\n",
            "  grokhub-hub --askpass <socket>  answer a sudo prompt (the app runs this)\n",
            "  grokhub-hub --mcp-desktop  desktop tools on stdin (Settings switch and hard gate)\n",
            "  grokhub-hub --mcp-cua    Cua Driver gate on stdin (Linux, cuaDriver flag)\n",
            "  grokhub-hub --mcp-bridge read-only unsealed memory search and automation status on stdin\n",
            "  grokhub-hub --doctor [--fix]  auth / memory / hub / security checks\n",
            "  grokhub-hub --oauth      sign in with Grok (device code) for the desktop app\n",
            "  grokhub-hub --update     how this install updates (runs nothing)\n",
        ] {
            assert!(help.contains(line), "{line} missing from {help}");
        }
    }

    #[test]
    fn old_hub_state_is_copied_once_and_kept() {
        let root = temp("adopt");
        let legacy = root.join("old/hub-state.json");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, "{\"old\":1}").unwrap();
        let path = root.join("new/hub-state.json");
        adopt_legacy_state(&path, Some(&legacy));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"old\":1}");
        assert_eq!(std::fs::read_to_string(&legacy).unwrap(), "{\"old\":1}");
        std::fs::write(&path, "{\"new\":2}").unwrap();
        adopt_legacy_state(&path, Some(&legacy));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"new\":2}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hub_port_prefers_nyx_and_falls_back_to_grokhub() {
        let prev_new = std::env::var_os("NYX_HUB_PORT");
        let prev_old = std::env::var_os("GROKHUB_HUB_PORT");
        unsafe {
            std::env::remove_var("NYX_HUB_PORT");
            std::env::remove_var("GROKHUB_HUB_PORT");
        }
        assert_eq!(hub_port(), DEFAULT_PORT);

        unsafe { std::env::set_var("GROKHUB_HUB_PORT", "19001") };
        assert_eq!(hub_port(), 19001);

        unsafe { std::env::set_var("NYX_HUB_PORT", "19002") };
        assert_eq!(hub_port(), 19002);

        unsafe {
            match prev_new {
                Some(v) => std::env::set_var("NYX_HUB_PORT", v),
                None => std::env::remove_var("NYX_HUB_PORT"),
            }
            match prev_old {
                Some(v) => std::env::set_var("GROKHUB_HUB_PORT", v),
                None => std::env::remove_var("GROKHUB_HUB_PORT"),
            }
        }
    }
}
