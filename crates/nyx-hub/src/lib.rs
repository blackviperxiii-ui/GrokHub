//! In-process LAN hub. The native app embeds this. `grokhub-hub` CLI is a thin main.

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

mod a2a_route;
pub mod code_task;
pub mod doctor;
pub mod mcp_bridge;
pub mod mesh_link;
pub mod node_client;
pub mod node_host;
pub mod oauth_cli;
mod server;
pub mod sync_cli;
pub mod tls;
pub mod update;

pub use a2a_route::{A2aDoor, PeerAsk, PeerTurns};
pub use server::{
    serve, serve_background, serve_background_compute, serve_background_tls,
    serve_background_tls_with_sync, serve_background_tls_with_sync_keys, serve_background_with,
    serve_lan, serve_lan_stoppable, serve_lan_stoppable_with_dir, serve_lan_with,
    serve_lan_with_dir, serve_with_dir, ServerHandle, SyncKeyBackend,
};
pub use tls::Cert;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    /// The LAN hub (also `--hub`, the cabin's name for it).
    Serve,
    Version,
    Help,
    /// The agent's skill, connection and automation tools on stdio.
    McpSelf,
    /// `grokhub-hub bench local`: on-device speed and eval.
    BenchLocal,
    /// `grokhub-hub routine run <name> [--dry-run] [--set key=value]…`:
    /// a saved routine's steps, with no model.
    RoutineRun,
    /// `grokhub-hub routine allow|revoke|undo <name>`: consent for a
    /// routine's change steps on unattended runs, or undo its newest save.
    RoutineManage,
    /// The desktop tools on stdio, behind the same switch and hard gate.
    McpDesktop,
    /// The Cua Driver gate proxy on stdio (Linux, `cuaDriver` flag).
    McpCua,
    /// Read-only unsealed AMR + automation status for local IDE MCP clients.
    McpBridge,
    /// Auth, memory, hub and security checks; exits 1 on any ERR.
    /// `fix`: apply safe permission repairs before reporting.
    Doctor {
        fix: bool,
    },
    /// Says how this install updates. Runs nothing.
    Update,
    /// Sign in with Grok (device code) into the shell's keychain entry.
    OAuth,
    /// `grokhub-hub node pair|offer|run|wake|status|forget`: this device as
    /// a companion of the app on another computer.
    Node,
    /// `nyx-hub code-task`: withdrawn. Still parsed so it exits with an error
    /// and never falls through to serving the hub.
    CodeTask,
    /// `nyx-hub sync`: sync with paired devices over the encrypted E2EE mesh.
    Sync,
}

impl Launch {
    /// Launches that read or write what the app keeps sealed with the OS
    /// keyring and the provider vault: tokens, learned data and routine
    /// consent. Without them a seal can't be made or opened.
    pub fn uses_os_stores(self) -> bool {
        matches!(
            self,
            Launch::McpSelf
                | Launch::McpDesktop
                | Launch::McpCua
                | Launch::OAuth
                | Launch::BenchLocal
                | Launch::RoutineRun
                | Launch::RoutineManage
                | Launch::Node
                | Launch::Sync
                | Launch::Doctor { .. }
        )
    }
}

/// `grokhub-hub --askpass <socket> [prompt]`: `sudo` runs this through the
/// helper script the app writes.
pub fn askpass_socket(args: &[String]) -> Option<&str> {
    match args {
        [_, flag, socket, ..] if flag == "--askpass" => Some(socket),
        _ => None,
    }
}

pub fn parse_args(args: &[String]) -> Launch {
    if args.get(1).map(String::as_str) == Some("sync") {
        return Launch::Sync;
    }
    if args.get(1).map(String::as_str) == Some("node") {
        return Launch::Node;
    }
    if args.get(1).map(String::as_str) == Some("code-task") {
        return Launch::CodeTask;
    }
    if args.get(1).map(String::as_str) == Some("bench")
        && args.get(2).map(String::as_str) == Some("local")
    {
        return Launch::BenchLocal;
    }
    if args.get(1).map(String::as_str) == Some("routine")
        && args.get(2).map(String::as_str) == Some("run")
    {
        return Launch::RoutineRun;
    }
    if args.get(1).map(String::as_str) == Some("routine")
        && matches!(
            args.get(2).map(String::as_str),
            Some("allow" | "revoke" | "undo")
        )
    {
        return Launch::RoutineManage;
    }
    for a in args.iter().skip(1) {
        match a.as_str() {
            "--version" | "-V" => return Launch::Version,
            "-h" | "--help" => return Launch::Help,
            "--mcp-self" => return Launch::McpSelf,
            "--mcp-desktop" => return Launch::McpDesktop,
            "--mcp-cua" => return Launch::McpCua,
            "--mcp-bridge" => return Launch::McpBridge,
            "--doctor" => {
                let fix = args.iter().skip(1).any(|a| a == "--fix");
                return Launch::Doctor { fix };
            }
            "--update" => return Launch::Update,
            "--oauth" => return Launch::OAuth,
            _ => {}
        }
    }
    Launch::Serve
}

use nyx_core::{
    load_hub_state, now_ms, save_hub_state, start_hub_rotates_pair, HubState, HUB_KIND,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn boot_state(mut state: HubState, port: u16) -> HubState {
    state.port = port;
    state.sharing = true;
    tick_running_pair(&mut state, now_ms());
    state
}

fn tick_running_pair(state: &mut HubState, now: u64) -> bool {
    if start_hub_rotates_pair(state.pair.as_ref().map(|p| p.expires_at), now) {
        state.rotate_pair();
        true
    } else {
        false
    }
}

/// Shared hub bootstrap for `grokhub --hub` and `grokhub-hub`.
pub fn run(port: u16, path: PathBuf, banner: &str) -> Result<(), String> {
    let purge = nyx_core::state::purge_legacy_hub_snapshots(&path);
    let needs_purge_retry = Arc::new(std::sync::atomic::AtomicBool::new(!purge.failed.is_empty()));
    if let Some(err) = purge.failed.first() {
        eprintln!("hub: {err}");
    }
    let state = load_hub_state(&path).unwrap_or_else(HubState::empty);
    let state = boot_state(state, port);
    eprintln!("{banner} on :{port}  kind {HUB_KIND}");
    let shared = Arc::new(Mutex::new(state));
    {
        let st = shared.clone();
        let path = path.clone();
        let retry = needs_purge_retry.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            if retry.load(std::sync::atomic::Ordering::Relaxed) {
                let res = nyx_core::state::purge_legacy_hub_snapshots(&path);
                if res.failed.is_empty() {
                    retry.store(false, std::sync::atomic::Ordering::Relaxed);
                }
            }
            if let Ok(mut g) = st.lock() {
                tick_running_pair(&mut g, now_ms());
                let _ = save_hub_state(&path, &g);
            }
        });
    }
    let dir = path
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(nyx_core::paths::config_dir);
    serve_with_dir(shared, port, &dir).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_hub_rotates_expired_and_does_not_print_the_code() {
        let src = include_str!("lib.rs");
        let run = src
            .split("pub fn run(")
            .nth(1)
            .and_then(|s| s.split("#[cfg(test)]").next())
            .expect("run");
        assert!(
            run.contains("boot_state") && src.contains("start_hub_rotates_pair"),
            "an expired leftover pair must rotate when grokhub-hub starts: {run}"
        );
        assert!(
            !run.contains("pair {code}"),
            "journal must not print the live pair code: {run}"
        );
        let mut st = HubState::empty();
        st.rotate_pair();
        st.pair.as_mut().unwrap().expires_at = 1;
        let old = st.pair.as_ref().unwrap().code.clone();
        let booted = boot_state(st, 18766);
        assert_ne!(
            booted.pair.as_ref().map(|p| p.code.as_str()),
            Some(old.as_str()),
            "expired leftover must not stay the live code"
        );
        let mut live = HubState::empty();
        let code = live.rotate_pair().code;
        let kept = boot_state(live, 18766);
        assert_eq!(
            kept.pair.as_ref().map(|p| p.code.as_str()),
            Some(code.as_str())
        );
    }

    #[test]
    fn standalone_hub_mints_again_after_ttl_not_only_at_boot() {
        let src = include_str!("lib.rs");
        let persist = src
            .split("pub fn run(")
            .nth(1)
            .and_then(|s| s.split("#[cfg(test)]").next())
            .and_then(|s| s.split("thread::spawn").nth(1))
            .expect("persist");
        assert!(
            persist.contains("tick_running_pair") || persist.contains("start_hub_rotates_pair"),
            "long-lived grokhub-hub must mint after PAIR_TTL, not only at boot: {persist}"
        );
        let mut dead = HubState::empty();
        dead.rotate_pair();
        dead.pair.as_mut().unwrap().expires_at = 1;
        let old = dead.pair.as_ref().unwrap().code.clone();
        assert!(tick_running_pair(&mut dead, now_ms()));
        assert_ne!(
            dead.pair.as_ref().map(|p| p.code.as_str()),
            Some(old.as_str()),
            "expired pair must not stay the live code across persist ticks"
        );
        let mut live = HubState::empty();
        let code = live.rotate_pair().code;
        assert!(!tick_running_pair(&mut live, now_ms()));
        assert_eq!(
            live.pair.as_ref().map(|p| p.code.as_str()),
            Some(code.as_str())
        );
    }

    #[test]
    fn standalone_hub_version_and_help_must_not_bind() {
        let main = include_str!("main.rs");
        let before_run = main.split("nyx_hub::run(").next().expect("run");
        assert!(
            before_run.contains("--version") && before_run.contains("Launch::Version"),
            "grokhub-hub --version must print and exit before bind: {before_run}"
        );
        assert!(
            (before_run.contains("--help") || before_run.contains("\"-h\""))
                && before_run.contains("Launch::Help"),
            "grokhub-hub --help must print usage before bind: {before_run}"
        );
        assert_eq!(parse_args(&["grokhub-hub".into()]), Launch::Serve);
        assert_eq!(
            parse_args(&["grokhub-hub".into(), "--version".into()]),
            Launch::Version
        );
        assert_eq!(
            parse_args(&["grokhub-hub".into(), "-V".into()]),
            Launch::Version
        );
        assert_eq!(
            parse_args(&["grokhub-hub".into(), "--help".into()]),
            Launch::Help
        );
        assert_eq!(
            parse_args(&["grokhub-hub".into(), "-h".into()]),
            Launch::Help
        );
    }

    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn headless_tool_flags() {
        assert_eq!(parse_args(&args(&["nyx-hub", "--hub"])), Launch::Serve);
        assert_eq!(
            parse_args(&args(&["nyx-hub", "--mcp-self"])),
            Launch::McpSelf
        );
        assert_eq!(
            parse_args(&args(&["nyx-hub", "--hub", "--mcp-self"])),
            Launch::McpSelf
        );
        assert_eq!(
            parse_args(&args(&["nyx-hub", "bench", "local"])),
            Launch::BenchLocal
        );
        assert_eq!(parse_args(&args(&["nyx-hub", "bench"])), Launch::Serve);
        assert_eq!(
            parse_args(&args(&["nyx-hub", "routine", "run", "x", "--help"])),
            Launch::RoutineRun
        );
        assert_eq!(
            parse_args(&args(&["nyx-hub", "routine", "allow", "x"])),
            Launch::RoutineManage
        );
        assert_eq!(
            parse_args(&args(&["nyx-hub", "routine", "revoke", "x"])),
            Launch::RoutineManage
        );
        assert_eq!(
            parse_args(&args(&["nyx-hub", "routine", "undo", "x"])),
            Launch::RoutineManage
        );
        assert_eq!(parse_args(&args(&["nyx-hub", "routine"])), Launch::Serve);
        assert_eq!(parse_args(&args(&["nyx-hub", "node", "run"])), Launch::Node);
        assert_eq!(
            parse_args(&args(&[
                "nyx-hub",
                "code-task",
                "--repo",
                "/tmp/r",
                "--branch",
                "feat/x",
                "--spec",
                "s.md"
            ])),
            Launch::CodeTask
        );
        assert!(!parse_args(&args(&["nyx-hub", "code-task"])).uses_os_stores());
        assert_eq!(parse_args(&args(&["nyx-hub", "sync"])), Launch::Sync);
        assert!(Launch::Sync.uses_os_stores());
        // Allow seals its grant with the keyring key, so the CLI needs the
        // keyring like a routine run does.
        assert!(parse_args(&args(&["nyx-hub", "routine", "allow", "x"])).uses_os_stores());
        assert!(parse_args(&args(&["nyx-hub", "routine", "run", "x"])).uses_os_stores());
        assert!(!Launch::Serve.uses_os_stores());
        assert!(!Launch::McpBridge.uses_os_stores());
        assert!(Launch::Doctor { fix: false }.uses_os_stores());
        assert!(Launch::Doctor { fix: true }.uses_os_stores());
        assert_eq!(
            parse_args(&args(&["nyx-hub", "--version", "--mcp-self"])),
            Launch::Version
        );
        assert_eq!(
            askpass_socket(&args(&["nyx-hub", "--askpass", "/x"])),
            Some("/x")
        );
        assert_eq!(
            askpass_socket(&args(&[
                "nyx-hub",
                "--askpass",
                "/run/user/1000/grokhub-askpass-9/s",
                "[sudo] password for j: "
            ])),
            Some("/run/user/1000/grokhub-askpass-9/s")
        );
        assert_eq!(askpass_socket(&args(&["nyx-hub", "--askpass"])), None);
        assert_eq!(
            parse_args(&args(&["nyx-hub", "--mcp-desktop"])),
            Launch::McpDesktop
        );
        assert_eq!(parse_args(&args(&["nyx-hub", "--mcp-cua"])), Launch::McpCua);
        assert_eq!(
            parse_args(&args(&["nyx-hub", "--mcp-bridge"])),
            Launch::McpBridge
        );
        assert_eq!(
            parse_args(&args(&["nyx-hub", "--doctor"])),
            Launch::Doctor { fix: false }
        );
        assert_eq!(
            parse_args(&args(&["nyx-hub", "--doctor", "--fix"])),
            Launch::Doctor { fix: true }
        );
        assert_eq!(parse_args(&args(&["nyx-hub", "--oauth"])), Launch::OAuth);
        assert_eq!(parse_args(&args(&["nyx-hub", "--update"])), Launch::Update);
        assert_eq!(
            parse_args(&args(&["nyx-hub", "--help", "--doctor"])),
            Launch::Help
        );
        assert_eq!(
            askpass_socket(&args(&["nyx-hub", "--hub", "--askpass", "/x"])),
            None
        );
    }
}
