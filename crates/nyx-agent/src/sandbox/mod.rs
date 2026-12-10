//! HX-11: model-written shell commands run in a sandbox by default.
//!
//! Writes are allowed only in the workspace, temp folders, `/dev` and the
//! usual tool caches (Landlock on Linux, a Seatbelt profile on macOS, a
//! write-restricted token on Windows). Network goes through the egress
//! proxy, so the egress guard (offline mode, the egress log) sees every host.
//! The gate stays on top and decides first.
//!
//! A command runs outside the sandbox only when it really needs the whole
//! machine: the whole command is one privilege raise (`sudo`, `pkexec`,
//! `doas`, `su`, `run0`, which no-new-privileges would break; the OS
//! password dialog still asks), a package-manager read (`winget list` /
//! `show` / `search` and the same verbs on brew, apt, dnf, pacman, snap,
//! flatpak, scoop, choco) that the Windows sandbox breaks with App Installer
//! `0x8A15…` codes, or the gate classed it hard with no rail (the user
//! approved it on a hard card), which includes a call that sets
//! `outside_sandbox`. A raise inside a longer command (`cd x && sudo y`),
//! with something set or wrapped around it (`PATH=… sudo`, `env sudo`,
//! `exec -a sudo …`), or from a path that is not a system bin folder
//! (`./sudo`) stays in the sandbox, where it fails or was never a raise:
//! nothing rides along on a dialog that never shows.
//!
//! Nyx Agent's config folder stays read-only to commands: it holds the
//! permission policy and the consent ledger, so a command that could write it
//! could loosen its own gate.

pub mod container;
pub mod git_guard;
#[cfg(target_os = "linux")]
pub mod landlock;
#[cfg(unix)]
pub mod mask;
#[cfg(unix)]
pub mod mitm;
pub mod mxc;
pub mod net_allow;
#[cfg(target_os = "linux")]
pub mod netns;
pub mod proxy;
#[cfg(any(target_os = "macos", test))]
pub mod seatbelt;
#[cfg(target_os = "linux")]
pub mod seccomp;
pub mod secrets;
#[cfg(windows)]
pub mod windows;

use std::path::{Path, PathBuf};

use serde_json::Value;

pub const CONFIG_NAME: &str = "shell_sandbox.toml";

/// The call arg that asks to run outside the sandbox. The hard gate classes
/// it as irreversible OS: it is backed up first, or refused with the reason.
pub const OUTSIDE_ARG: &str = "outside_sandbox";

/// `shell_sandbox.toml` in the config folder:
///
/// ```toml
/// enabled = true          # false runs commands as before
/// network_guard = true    # false leaves the proxy variables alone
/// writable = ["~/src/other-repo", "/opt/sdk"]
/// backend = "container"  # opt-in: run in a rootless Podman/Docker container
/// image = "docker.io/library/debian:stable-slim"
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    pub network_guard: bool,
    /// Run an ordinary command without asking when the sandbox fully holds
    /// it (writes, network and secrets). `auto_allow = false` asks as before.
    pub auto_allow: bool,
    pub writable: Vec<PathBuf>,
    /// `backend = "container"`: run in a container ([`container`]) when a
    /// rootless runtime is there. Anything else keeps the host sandbox.
    pub container: bool,
    /// The container image; [`container::DEFAULT_IMAGE`] when unset.
    pub image: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            network_guard: true,
            auto_allow: true,
            writable: Vec::new(),
            container: false,
            image: container::DEFAULT_IMAGE.into(),
        }
    }
}

pub fn settings(config_dir: &Path) -> Settings {
    // The sandbox is the app's, also for an agent's home.
    let config_dir = crate::perm::shared_config_dir(config_dir);
    match std::fs::read_to_string(config_dir.join(CONFIG_NAME)) {
        Ok(text) => parse_file(&text, nyx_core::user_home().as_deref()),
        Err(_) => Settings::default(),
    }
}

fn parse_file(text: &str, home: Option<&Path>) -> Settings {
    let file = crate::config_file::parse(
        CONFIG_NAME,
        text,
        &[
            "writable",
            "enabled",
            "network_guard",
            "auto_allow",
            "backend",
            "image",
        ],
    );
    let defaults = Settings::default();
    let writable = file
        .get("writable")
        .map(|value| {
            value
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split(',')
                .map(|s| s.trim().trim_matches(['"', '\'']))
                .filter(|s| !s.is_empty())
                .filter_map(|s| expand_home(s, home))
                .collect()
        })
        .unwrap_or_default();
    Settings {
        enabled: file.flag("enabled", defaults.enabled),
        network_guard: file.flag("network_guard", defaults.network_guard),
        auto_allow: file.flag("auto_allow", defaults.auto_allow),
        writable,
        container: file
            .get("backend")
            .is_some_and(|v| v.trim().trim_matches(['"', '\'']) == "container"),
        image: file
            .get("image")
            .map(|v| v.trim().trim_matches(['"', '\'']).to_string())
            .filter(|v| !v.is_empty() && !v.starts_with('-'))
            .unwrap_or(defaults.image),
    }
}

fn expand_home(raw: &str, home: Option<&Path>) -> Option<PathBuf> {
    if raw == "~" {
        return home.map(Path::to_path_buf);
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home.map(|h| h.join(rest));
    }
    let path = PathBuf::from(raw);
    path.is_absolute().then_some(path)
}

/// How a shell command is confined. `None` from [`plan`] runs it as before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Write access only beneath these (canonical, existing) folders.
    pub writable: Vec<PathBuf>,
    /// `127.0.0.1:port` of the egress proxy, when the network guard is on.
    pub proxy: Option<String>,
    /// Linux, where unprivileged namespaces are allowed: the command's own
    /// namespaces (see [`netns`]). macOS: its Seatbelt profile (see
    /// [`seatbelt`]). Windows 11: its process container (see [`mxc`]). None
    /// elsewhere.
    pub isolation: Option<Isolation>,
    /// Set when the container backend is on and a rootless runtime is there:
    /// the shell runs in it instead, and the host fields above serve the
    /// callers that stay on the host (the PTC Python harness).
    pub container: Option<container::Container>,
}

impl Plan {
    /// Whether the command is fully held: writes confined, the network only
    /// through the proxy and secret folders hidden. Linux needs Landlock and
    /// its own network namespace; macOS its Seatbelt profile with the proxy
    /// port; Windows its process container with the proxy port.
    pub fn enforced(&self) -> bool {
        if self.container.is_some() {
            // Writes only in the mounts, no network at all.
            return true;
        }
        let net = self.isolation.as_ref().is_some_and(|i| i.net_confined);
        #[cfg(target_os = "linux")]
        let writes = landlock::abi().is_some();
        // macOS and Windows have isolation only with their write fence.
        #[cfg(any(target_os = "macos", windows))]
        let writes = true;
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let writes = false;
        net && writes
    }

    /// The port the proxy variables name.
    pub fn proxy_port(&self) -> Option<u16> {
        self.proxy.as_deref()?.rsplit(':').next()?.parse().ok()
    }
}

/// What hides secrets and fences the network in: on Linux the command's own
/// namespaces, on macOS its Seatbelt profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Isolation {
    pub hide: Vec<PathBuf>,
    /// Linux: the proxy's Unix socket and the port the proxy variables name,
    /// for the relay in the command's own network.
    pub bridge: Option<(PathBuf, u16)>,
    /// Only the proxy reaches out: no direct connection, no DNS.
    pub net_confined: bool,
}

/// The plan for a shell tool call (`run_terminal_command` or `monitor`) in
/// `workspace`, from the config folder in effect.
pub fn plan_for_call(tool: &str, args: &Value, workspace: &Path) -> Option<Plan> {
    plan_in(&crate::perm::config_dir(), tool, args, workspace)
}

/// Whether the gate may run this shell call without asking: auto-allow is on
/// and the sandbox will fully hold it (see [`Plan::enforced`]). A call that
/// asks to run outside the sandbox, or is one privilege raise, never
/// qualifies.
pub fn auto_allows(config_dir: &Path, tool: &str, args: &Value, workspace: &Path) -> bool {
    settings(config_dir).auto_allow
        && plan_in(config_dir, tool, args, workspace).is_some_and(|plan| plan.enforced())
}

pub fn plan_in(config_dir: &Path, tool: &str, args: &Value, workspace: &Path) -> Option<Plan> {
    plan_with(config_dir, tool, args, workspace, container::detect)
}

/// [`plan_in`] with the container runtime from `runtime`, asked only when
/// the settings pick the container backend.
fn plan_with(
    config_dir: &Path,
    tool: &str,
    args: &Value,
    workspace: &Path,
    runtime: impl FnOnce() -> Option<container::Runtime>,
) -> Option<Plan> {
    let settings = settings(config_dir);
    if !settings.enabled || runs_outside(tool, args) {
        return None;
    }
    let home = nyx_core::user_home();
    let writable = writable_roots(workspace, home.as_deref(), config_dir, &settings.writable);
    let proxy = if settings.network_guard {
        proxy::address(config_dir).ok()
    } else {
        None
    };
    let isolation = isolation(config_dir, workspace, home.as_deref(), proxy.as_deref());
    let container = settings.container.then(runtime).flatten().map(|runtime| {
        // The same fence as the host: no mount that holds the config
        // folder, and the secrets the host hides covered.
        let hidden = secrets::hidden(home.as_deref(), config_dir, workspace);
        let (mounts, hide) = container::layout(workspace, &settings.writable, &hidden, config_dir);
        container::Container {
            runtime,
            image: settings.image.clone(),
            mounts,
            hide,
            egress: proxy
                .as_deref()
                .and_then(|addr| container_egress(config_dir, addr)),
        }
    });
    Some(Plan {
        writable,
        proxy,
        isolation,
        container,
    })
}

/// The container's way out through the egress proxy at `addr`: its Unix
/// bridge, the port the variables name, and the same variables and token
/// stand-ins [`apply`] gives a host command. None when the bridge can't
/// start: the container then has no network.
#[cfg(unix)]
fn container_egress(config_dir: &Path, addr: &str) -> Option<container::Egress> {
    let port = addr.rsplit(':').next()?.parse().ok()?;
    let socket = proxy::unix_bridge(config_dir).ok()?;
    let mut env: Vec<(String, String)> = proxy::env(addr)
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    env.extend(mask::session().command_env());
    let mut files = Vec::new();
    if let Some(mitm) = mitm::session() {
        env.extend(
            mitm.command_env()
                .into_iter()
                .map(|(k, v)| (k.to_string(), v)),
        );
        files.push(mitm.bundle().to_path_buf());
    }
    Some(container::Egress {
        socket,
        port,
        env,
        files,
    })
}

#[cfg(not(unix))]
fn container_egress(_: &Path, _: &str) -> Option<container::Egress> {
    None
}

#[cfg(target_os = "linux")]
fn isolation(
    config_dir: &Path,
    workspace: &Path,
    home: Option<&Path>,
    proxy: Option<&str>,
) -> Option<Isolation> {
    if !netns::available() {
        return None;
    }
    let bridge = proxy.and_then(|addr| {
        let port = addr.rsplit(':').next()?.parse().ok()?;
        Some((proxy::unix_bridge(config_dir).ok()?, port))
    });
    // The network guard is on but the bridge can't start: no namespace, so
    // the command isn't cut off; the proxy variables still apply.
    if proxy.is_some() && bridge.is_none() {
        return None;
    }
    let net_confined = bridge.is_some();
    Some(Isolation {
        hide: secrets::hidden(home, config_dir, workspace),
        bridge,
        net_confined,
    })
}

#[cfg(target_os = "macos")]
fn isolation(
    config_dir: &Path,
    workspace: &Path,
    home: Option<&Path>,
    proxy: Option<&str>,
) -> Option<Isolation> {
    seatbelt::available().then(|| Isolation {
        hide: secrets::hidden(home, config_dir, workspace),
        bridge: None,
        net_confined: proxy
            .and_then(|a| a.rsplit(':').next()?.parse::<u16>().ok())
            .is_some(),
    })
}

#[cfg(windows)]
fn isolation(
    config_dir: &Path,
    workspace: &Path,
    home: Option<&Path>,
    proxy: Option<&str>,
) -> Option<Isolation> {
    mxc::available().then(|| Isolation {
        hide: secrets::hidden(home, config_dir, workspace),
        bridge: None,
        net_confined: proxy
            .and_then(|a| a.rsplit(':').next()?.parse::<u16>().ok())
            .is_some(),
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn isolation(_: &Path, _: &Path, _: Option<&Path>, _: Option<&str>) -> Option<Isolation> {
    None
}

/// The note for a host the proxy refused.
const PROXY_ONLY: &str = "[sandbox] The proxy only lets sandboxed commands reach package registries, code hosts, model hosts and hosts your WebFetch allow rules name. For another host, rerun with outside_sandbox.";

/// The note for a privilege raise that ran inside the sandbox, because it
/// was not a command of its own (see [`raises_privileges`]).
const RAISE_ALONE: &str = "[sandbox] sudo (or pkexec, doas, su, run0) can't raise privileges inside the sandbox. It runs outside only as a command of its own that starts with it, with nothing set, wrapped or chained around it (`sudo apt update`). Run it that way (the password dialog asks), or rerun with outside_sandbox.";

/// After a failed sandboxed command: when a privilege raise was refused, a
/// note to run it on its own; when the output reads like a connection that
/// had no way out (SSH, a raw socket, a host service), a note that only the
/// HTTP proxy reaches out and how to get the whole machine. None otherwise.
pub fn network_note(plan: Option<&Plan>, failed: bool, output: &str) -> Option<&'static str> {
    // How sudo, pkexec and doas report a raise that no-new-privileges (or a
    // nosuid user namespace) refused.
    const NO_RAISE: &[&str] = &[
        "\"no new privileges\" flag is set",
        "effective uid is not 0",
        "must be setuid root",
        "not installed setuid",
    ];
    // The proxy's refusal, as curl, git, pip and the like report it.
    const REFUSED: &[&str] = &[
        "not on the sandbox's network list",
        "CONNECT tunnel failed, response 403",
        "HTTP code 403 from proxy",
        "Tunnel connection failed: 403",
        "403 Forbidden",
    ];
    const SIGNS: &[&str] = &[
        "Could not resolve host",
        "Could not resolve hostname",
        "Temporary failure in name resolution",
        "Name or service not known",
        "Network is unreachable",
        "Connection refused",
        "ssh: connect to host",
        // curl, and macOS, where a fenced-in connect fails with EPERM.
        "Failed to connect to",
        "connect: Operation not permitted",
        "nodename nor servname provided",
    ];
    let plan = plan.filter(|_| failed)?;
    if NO_RAISE.iter().any(|s| output.contains(s)) {
        return Some(RAISE_ALONE);
    }
    if let Some(c) = &plan.container {
        if c.egress.is_some() {
            if REFUSED.iter().any(|s| output.contains(s)) {
                return Some(PROXY_ONLY);
            }
            return SIGNS.iter().any(|s| output.contains(s)).then_some(
                "[sandbox] This command ran in a container whose only way out is HTTP(S) through the proxy, so SSH, DNS lookups, raw sockets and services on this computer don't reach. If it needs them, rerun with outside_sandbox.",
            );
        }
        return SIGNS.iter().any(|s| output.contains(s)).then_some(
            "[sandbox] This command ran in a container with no network, so nothing it starts can reach a host. If it needs the network, rerun with outside_sandbox.",
        );
    }
    if plan.proxy.is_some() && REFUSED.iter().any(|s| output.contains(s)) {
        return Some(PROXY_ONLY);
    }
    let isolated = plan.isolation.as_ref().is_some_and(|i| i.net_confined);
    (isolated && SIGNS.iter().any(|s| output.contains(s))).then_some(
        "[sandbox] This command's network is fenced in: only HTTP(S) through the proxy gets out, so SSH, DNS lookups, raw sockets and host services such as Docker or an SSH agent don't. If it needs them, rerun with outside_sandbox.",
    )
}

/// One line on how commands are confined on this machine, for the doctor
/// and the docs.
pub fn status(config_dir: &Path) -> String {
    let settings = settings(config_dir);
    if !settings.enabled {
        return "Shell sandbox: off (shell_sandbox.toml)".into();
    }
    if let Some(runtime) = settings.container.then(container::detect).flatten() {
        let name = match runtime.kind {
            container::Kind::Podman => "Podman",
            container::Kind::Docker => "Docker",
        };
        let net = if settings.network_guard {
            "network only through the egress proxy (needs perl in the image)"
        } else {
            "no network (network_guard = false)"
        };
        return format!(
            "Shell sandbox: container ({name}, {}); writes only in the workspace and writable folders; {net}; nothing else of this computer visible",
            settings.image
        );
    }
    #[cfg(target_os = "linux")]
    {
        let writes = if landlock::abi().is_some() {
            "writes confined (Landlock)"
        } else {
            "writes not confined (no Landlock on this kernel)"
        };
        let (net, reads) = if netns::available() {
            let net = if settings.network_guard {
                "network only through the egress proxy (own namespace)"
            } else {
                "network open (network_guard = false)"
            };
            (net, "secret folders hidden")
        } else {
            let net = if settings.network_guard {
                "network through the proxy variables only (this system doesn't allow unprivileged namespaces)"
            } else {
                "network open (network_guard = false)"
            };
            (net, "reads open")
        };
        format!(
            "Shell sandbox: {writes}; {net}; {reads}{}",
            masked_clause(settings.network_guard)
        )
    }
    #[cfg(windows)]
    {
        if mxc::available() {
            let net = if settings.network_guard {
                "network only through the egress proxy (process container)"
            } else {
                "network open (network_guard = false)"
            };
            return format!(
                "Shell sandbox: writes confined (Windows process container); {net}; secret folders hidden"
            );
        }
        let net = if settings.network_guard {
            "network through the proxy variables only"
        } else {
            "network open (network_guard = false)"
        };
        format!("Shell sandbox: writes confined (restricted token); {net}; reads open (no process container on this Windows)")
    }
    #[cfg(target_os = "macos")]
    {
        if !seatbelt::available() {
            return format!(
                "Shell sandbox: proxy variables only (sandbox-exec is off or missing){}",
                masked_clause(settings.network_guard)
            );
        }
        let net = if settings.network_guard {
            "network only through the egress proxy (Seatbelt)"
        } else {
            "network open (network_guard = false)"
        };
        format!(
            "Shell sandbox: writes confined (Seatbelt); {net}; secret folders hidden{}",
            masked_clause(settings.network_guard)
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        format!(
            "Shell sandbox: proxy variables only on this system{}",
            masked_clause(settings.network_guard)
        )
    }
}

/// How many of the app's tokens commands see only as stand-ins.
#[cfg(unix)]
fn masked_clause(network_guard: bool) -> String {
    let n = mask::session().command_env().len();
    match (network_guard, n) {
        (false, _) | (_, 0) => String::new(),
        (true, 1) => "; 1 token masked".into(),
        (true, n) => format!("; {n} tokens masked"),
    }
}

/// Whether this call runs on the whole machine: the whole command raises
/// privileges, it is a package-manager read that fails under the Windows
/// sandbox, or the gate classed it hard and it has no rail (so the user
/// approved it on a card). A hard step its rail let run had no card, so it
/// stays in the sandbox. Package-manager reads skip the sandbox with no
/// hard card and no backup prompt.
pub fn runs_outside(tool: &str, args: &Value) -> bool {
    let command = args.get("command").and_then(Value::as_str).unwrap_or("");
    if raises_privileges(command) || package_manager_read(command) {
        return true;
    }
    let arguments = args.to_string();
    matches!(
        crate::harness::classify(tool, &arguments),
        crate::harness::HardHit::Class(_)
    ) && !crate::harness::runs_on_rail(tool, &arguments)
}

/// Package managers whose list / show / search (and close peers) need the
/// host: winget under the Windows sandbox exits `0x8A15…`, and the other
/// managers read system state the sandbox hides.
const PACKAGE_MANAGER_READS: &[(&str, &[&str])] = &[
    ("winget", &["list", "show", "search"]),
    ("brew", &["list", "info", "search"]),
    ("apt", &["list", "search", "show", "policy"]),
    ("apt-get", &["search", "show", "policy"]),
    ("dnf", &["list", "search", "info"]),
    ("yum", &["list", "search", "info"]),
    ("snap", &["list", "find", "info"]),
    ("flatpak", &["list", "search", "info"]),
    ("scoop", &["list", "search", "info"]),
    ("choco", &["list", "search", "info"]),
];

/// pacman query / search flags that only read (no install).
const PACMAN_READ_FLAGS: &[&str] = &["-ss", "-qs", "-si", "-qi", "-sl", "-ql", "-qo", "-qk"];

/// Whether `command` is a package-manager read (list / show / search and
/// peers). True even when wrapped (`powershell -Command "winget list"`).
pub fn package_manager_read(command: &str) -> bool {
    package_manager_verb_match(command, PACKAGE_MANAGER_READS, PACMAN_READ_FLAGS)
}

/// Install / uninstall / upgrade (and peers) for the same managers as
/// [`package_manager_read`]. A mixed script that both lists and uninstalls
/// matches here so the outside-sandbox hard step stays on.
const PACKAGE_MANAGER_WRITES: &[(&str, &[&str])] = &[
    ("winget", &["install", "uninstall", "upgrade", "remove"]),
    (
        "brew",
        &["install", "uninstall", "reinstall", "upgrade", "remove"],
    ),
    (
        "apt",
        &[
            "install",
            "remove",
            "purge",
            "upgrade",
            "dist-upgrade",
            "full-upgrade",
        ],
    ),
    (
        "apt-get",
        &["install", "remove", "purge", "upgrade", "dist-upgrade"],
    ),
    ("dnf", &["install", "remove", "erase", "upgrade", "update"]),
    ("yum", &["install", "remove", "erase", "upgrade", "update"]),
    ("snap", &["install", "remove", "refresh"]),
    ("flatpak", &["install", "uninstall", "remove", "update"]),
    ("scoop", &["install", "uninstall", "update"]),
    ("choco", &["install", "uninstall", "upgrade"]),
];

/// pacman flags that change packages (install / remove / upgrade). Exact
/// tokens only — `-Ss` is a read and must not match `-S`.
const PACMAN_WRITE_FLAGS: &[&str] = &[
    "-s", "-sy", "-syy", "-syu", "-syyu", "-su", "-r", "-rn", "-rs", "-rd", "-u",
];

/// Whether `command` installs, uninstalls, or upgrades via a package manager.
pub fn package_manager_write(command: &str) -> bool {
    package_manager_verb_match(command, PACKAGE_MANAGER_WRITES, PACMAN_WRITE_FLAGS)
}

fn package_manager_verb_match(
    command: &str,
    table: &[(&str, &[&str])],
    pacman_flags: &[&str],
) -> bool {
    let words = package_manager_words(command);
    let mut i = 0;
    while i < words.len() {
        let name = package_manager_leaf(&words[i]);
        if name == "pacman" {
            if words[i + 1..]
                .iter()
                .map(|w| package_manager_leaf(w))
                .any(|f| pacman_flags.iter().any(|p| f == *p))
            {
                return true;
            }
            i += 1;
            continue;
        }
        if let Some((_, verbs)) = table.iter().find(|(m, _)| *m == name) {
            if let Some(verb) = words[i + 1..]
                .iter()
                .map(|w| package_manager_leaf(w))
                .find(|w| !w.is_empty() && !w.starts_with('-') && !w.starts_with('/'))
            {
                if verbs.iter().any(|v| *v == verb) {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn package_manager_leaf(w: &str) -> String {
    let w = w.rsplit(['/', '\\']).next().unwrap_or(w);
    let w = w
        .strip_suffix(".exe")
        .or_else(|| w.strip_suffix(".cmd"))
        .or_else(|| w.strip_suffix(".bat"))
        .unwrap_or(w);
    w.to_ascii_lowercase()
}

/// Shell-ish words for package-manager detection: splits on whitespace and
/// common separators, drops quotes. A quoted script
/// (`powershell -Command "winget list"`) is split again so `winget` and
/// `list` stay separate tokens.
fn package_manager_words(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let push = |out: &mut Vec<String>, cur: &mut String| {
        if cur.is_empty() {
            return;
        }
        // Quoted scripts keep spaces until here; flatten so nested
        // `winget list` is still two words.
        for part in cur.split_whitespace() {
            out.push(part.to_string());
        }
        cur.clear();
    };
    for c in command.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => {
                quote = None;
                push(&mut out, &mut cur);
            }
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => quote = Some(c),
            (None, c) if c.is_whitespace() || matches!(c, ';' | '|' | '&' | '\n' | '\r' | '`') => {
                push(&mut out, &mut cur);
            }
            (None, c) => cur.push(c),
        }
    }
    push(&mut out, &mut cur);
    out
}

/// Heads that raise privileges; no-new-privileges would make them fail.
const PRIVILEGE_HEADS: &[&str] = &["sudo", "pkexec", "doas", "su", "run0"];

/// Whether the whole command is one program run through a privilege raise
/// (`sudo apt update`): one plain command, with no other command, command
/// substitution or file redirect beside it and nothing set or wrapped
/// around it ([`crate::perm::bare_command`]: no `PATH=…`, `env`, `exec -a`
/// or `nohup` before it), whose head is the system's own privilege program:
/// a bare name or one straight in a system bin folder, never `./sudo` or
/// `/tmp/sudo`. Only then does the password dialog stand for all of it.
pub fn raises_privileges(command: &str) -> bool {
    let Some(words) = crate::perm::bare_command(command) else {
        return false;
    };
    let Some(head) = words.first() else {
        return false;
    };
    // Windows names are case-blind and may end in `.exe`; elsewhere `SUDO`
    // is another program.
    let name = if cfg!(windows) {
        crate::perm::program_name(head)
    } else {
        head.rsplit('/').next().unwrap_or(head).to_string()
    };
    PRIVILEGE_HEADS.contains(&name.as_str()) && crate::perm::trusted_head(head)
}

/// Folders the tool caches write to, under the home folder. Only the data
/// parts: a tool's `bin`, its config (cargo's config file,
/// `~/.m2/settings.xml`) and `~/.gradle/init.d` stay read-only, since code a
/// sandboxed command left there would later run outside the sandbox.
pub const CACHE_DIRS: &[&str] = &[
    ".cache",
    ".cargo/registry",
    ".cargo/git",
    ".rustup/downloads",
    ".rustup/tmp",
    ".npm/_cacache",
    ".npm/_logs",
    ".pnpm-store",
    ".yarn/berry/cache",
    ".bun/install/cache",
    "go/pkg/mod",
    ".gradle/caches",
    ".gradle/daemon",
    ".m2/repository",
    ".nuget/packages",
    ".local/share/pnpm/store",
    // Windows homes keep the caches under AppData\Local.
    "AppData/Local/npm-cache",
    "AppData/Local/pip/Cache",
    "AppData/Local/go-build",
    "AppData/Local/Yarn/Cache",
    "AppData/Local/pnpm/store",
    "AppData/Local/NuGet",
    // macOS homes keep them under Library.
    "Library/Caches",
    "Library/Developer/Xcode/DerivedData",
];

/// The writable roots, canonical and existing. A root that holds the config
/// folder is dropped (it would expose the permission policy), except the
/// workspace itself, without which no work gets done.
pub fn writable_roots(
    workspace: &Path,
    home: Option<&Path>,
    config_dir: &Path,
    extra: &[PathBuf],
) -> Vec<PathBuf> {
    let config = config_dir
        .canonicalize()
        .unwrap_or_else(|_| config_dir.to_path_buf());
    #[cfg(not(windows))]
    let mut wanted: Vec<PathBuf> = vec![
        std::env::temp_dir(),
        PathBuf::from("/tmp"),
        PathBuf::from("/var/tmp"),
        PathBuf::from("/dev"),
    ];
    #[cfg(windows)]
    let mut wanted: Vec<PathBuf> = {
        let ws_temp = windows::workspace_temp_dir(workspace);
        let _ = std::fs::create_dir_all(&ws_temp);
        vec![ws_temp]
    };
    if let Some(home) = home {
        for dir in CACHE_DIRS {
            let path = home.join(dir);
            // A tool that is installed gets its data folder made up front, so
            // its first sandboxed build doesn't fail on a missing folder. Only
            // when the folder just above it is there (`~/.cargo` for
            // `~/.cargo/registry`), so no folder appears for a tool that isn't.
            if dir.contains('/') && !path.exists() && path.parent().is_some_and(Path::is_dir) {
                let _ = std::fs::create_dir_all(&path);
            }
            wanted.push(path);
        }
    }
    wanted.extend(extra.iter().cloned());
    let mut out: Vec<PathBuf> = Vec::new();
    if let Ok(ws) = workspace.canonicalize() {
        out.push(ws);
    }
    for path in wanted {
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        if config.starts_with(&path) || out.contains(&path) {
            continue;
        }
        out.push(path);
    }
    out
}

/// Apply a plan to a command before it is spawned: the proxy variables, and
/// on Linux, in the child just before exec, the namespaces (with the relay),
/// the seccomp filter and the Landlock ruleset, in that order: the relay
/// needs the Unix socket the filter then refuses. Called after any other
/// `pre_exec` (so `setsid` runs first).
#[cfg(unix)]
pub fn apply(cmd: &mut std::process::Command, plan: &Plan) -> Result<(), String> {
    // The container holds the command; the runtime's client itself must
    // write its own state, so no host confinement goes on it.
    if plan.container.is_some() {
        return Ok(());
    }
    if let Some(addr) = &plan.proxy {
        for key in proxy::UNSET {
            cmd.env_remove(key);
        }
        cmd.envs(proxy::env(addr));
        // Tokens reach the command only as stand-ins; the proxy puts the
        // real one back for its own hosts.
        cmd.envs(mask::session().command_env());
        if let Some(mitm) = mitm::session() {
            cmd.envs(mitm.command_env());
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        let setup = match &plan.isolation {
            Some(iso) => Some(netns::Setup::new(
                &iso.hide,
                iso.bridge
                    .as_ref()
                    .map(|(sock, port)| (sock.as_path(), *port)),
            )?),
            None => None,
        };
        let filter = if plan.isolation.as_ref().is_some_and(|i| i.bridge.is_some()) {
            seccomp::program()
        } else {
            Vec::new()
        };
        // No Landlock on this kernel: writes are not confined.
        let ruleset = landlock::ruleset(&plan.writable).ok();
        if setup.is_none() && filter.is_empty() && ruleset.is_none() {
            return Ok(());
        }
        // SAFETY: enter, install and restrict_self only make async-signal-safe
        // syscalls; the closure owns the ruleset fd while `cmd` lives.
        unsafe {
            cmd.pre_exec(move || {
                if let Some(setup) = &setup {
                    netns::enter(setup)?;
                }
                seccomp::install(&filter)?;
                if let Some(ruleset) = &ruleset {
                    landlock::restrict_self(ruleset.as_raw_fd())?;
                }
                Ok(())
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
