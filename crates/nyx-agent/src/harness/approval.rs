//! ApprovalGate: no step opens a card or waits for a person.
//! A hard class picks the auto-backup taken before the step runs, so the
//! person keeps a one-click Undo; a step nothing can back up runs only when
//! the person asked for it, and is refused otherwise.
//!
//! Access is applied by the cabin when building Gate (Readonly ⇒ desktop=false).

use std::time::Duration;

use crate::gate::{Decision, DeskFlags, Gate, PermMode};
use crate::harness::access::AccessMode;
use crate::harness::backup::{
    backup_strategy_of, is_auto_backup_covered, is_raw_block_or_boot_command, BackupStrategy,
};
use crate::harness::consent::{ConsentLedger, Scope};
use crate::harness::egress::DataClass;
use crate::harness::hard::{
    classify, desk_classify, os_changes, os_command, HardClass, HardHit, OsChanges, OsKind,
};
use crate::harness::mindcheck::{proactive_outcome, MindCheck};

/// How long a parked card (outside-data consent) may wait before it fails closed.
pub const APPROVAL_TTL: Duration = Duration::from_secs(300);

/// Outcome of the harness gate before any driver execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateOutcome {
    Refuse {
        reason: String,
    },
    Park {
        reason: String,
        hard: Option<HardClass>,
        needs_user: bool,
    },
    /// Hard-class action covered by automated pre-action backup and post-action
    /// verification: runs autonomously with one-click Undo.
    AutoBackup {
        class: HardClass,
        strategy: BackupStrategy,
        reason: String,
    },
    Allow,
}

impl GateOutcome {
    pub fn is_allow(&self) -> bool {
        matches!(self, Self::Allow | Self::AutoBackup { .. })
    }

    pub fn needs_user(&self) -> bool {
        matches!(
            self,
            Self::Park {
                needs_user: true,
                ..
            }
        )
    }
}

/// Map Access → Gate flags. Readonly boot: computer tools absent.
pub fn apply_access(mut gate: Gate, access: AccessMode) -> Gate {
    match access {
        AccessMode::Readonly => {
            gate.desktop = false;
        }
        AccessMode::Supervised | AccessMode::Full => {
            // Desktop comes from the Settings switch ("Let Grok control the
            // desktop"). Access never turns it on by itself.
        }
    }
    gate
}

/// Host-owned gate with hard floor / hard class before soft Always.
/// One step a caller wants to run, in the shape that caller has.
#[derive(Debug, Clone, Copy)]
pub enum Step<'a> {
    /// A tool call: name plus JSON arguments (native gate).
    Tool { name: &'a str, arguments: &'a str },
    /// A `nyx-desktop` `tools/call` (path A).
    Desk {
        tool: &'a str,
        args: &'a serde_json::Value,
    },
    /// A cabin-owned outbound call (EgressGuard, Spike-4a): destination key
    /// from `egress_dest`, the user data it carries, and the consent ledger.
    Egress {
        dest: &'a str,
        data: &'a [DataClass],
        ledger: &'a ConsentLedger,
    },
    /// Text the model wrote into a connector call, search or fetch. Unlike
    /// [`Step::Egress`], a recalled memory line in it needs no grant.
    ModelText {
        dest: &'a str,
        data: &'a [DataClass],
    },
    /// A read of a learning scope (P5). Off unless the user granted it.
    Scope {
        scope: &'a Scope,
        ledger: &'a ConsentLedger,
    },
    /// A Spike-9 repair step (its command plus the files it touches): the
    /// shell floor and hard class, then the repair floor and repair table.
    /// A hard repair step runs behind the repair's own restore point.
    Repair { command: &'a str },
    /// A proactive candidate (Spike-5a): a tool call plus its MindCheck key.
    /// Floor and hard class come first and ignore the prior; only a soft
    /// call reads MindCheck, which parks a soft card unless it may auto.
    Proactive {
        name: &'a str,
        arguments: &'a str,
        key: &'a str,
        mind: &'a MindCheck,
    },
    /// A call to a provider you added with your own key (Router R3b): its
    /// destination key and the data the call carries. Unlike [`Step::Egress`]
    /// chat alone is not enough: it goes only under your destination grant
    /// that covers every class, else it is refused with the Settings switch
    /// that allows it, even under Always. Nothing waits for an answer.
    Provider {
        dest: &'a str,
        data: &'a [DataClass],
        ledger: &'a ConsentLedger,
    },
}

/// Steps whose target lives on a remote MCP server (`server__tool`) or in an
/// unenumerable GUI selection (`key`, `click`, `drag`) cannot be snapshotted
/// before acting, so a hard one runs without one.
/// Desktop `type` of a shell delete is covered: paths are parsed from the
/// text, FileSnapshot backs them up, then the delete runs (not keystrokes).
fn lacks_local_backup_target(step: &Step<'_>) -> bool {
    match step {
        Step::Tool { name, arguments }
        | Step::Proactive {
            name, arguments, ..
        } => {
            if crate::tools::blender::is_script(name) {
                return true;
            }
            if name.contains("__") {
                return true;
            }
            let leaf = name.rsplit("__").next().unwrap_or(name);
            // GUI selections have no parseable path; `type` does.
            if matches!(leaf, "key" | "click" | "drag") {
                return true;
            }
            if *name == "use_tool" {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(arguments) {
                    if v.get("name")
                        .or_else(|| v.get("tool"))
                        .and_then(|t| t.as_str())
                        .is_some_and(|t| {
                            t.contains("__")
                                || matches!(
                                    t.rsplit("__").next().unwrap_or(t),
                                    "key" | "click" | "drag"
                                )
                        })
                    {
                        return true;
                    }
                }
            }
            false
        }
        Step::Desk { tool, .. } => matches!(*tool, "key" | "click" | "drag"),
        _ => false,
    }
}

/// The single entry for the hard class. Every caller asks here: native
/// gate, desktop MCP, the Cua proxy, egress, and later ones. A hard class
/// runs behind AutoBackup where a local backup can be taken, and only with
/// the person's explicit consent where none can. Egress, a provider you added and a learning scope go by
/// your own grants. Allow for a soft step is left to the permission pill
/// (`decide_harness`).
pub fn decide(step: Step<'_>) -> GateOutcome {
    decide_for(step, None)
}

/// [`decide`] inside a run. Power and disk commands run in an attended run;
/// an unattended one runs them only when its job text asks for them.
pub(crate) fn decide_in_run(step: Step<'_>, attended: bool) -> GateOutcome {
    if !attended {
        if let Some(reason) = os_refusal(&step) {
            return GateOutcome::Refuse { reason };
        }
    }
    decide_for(step, Some(attended))
}

fn os_step(step: &Step<'_>) -> Option<(String, OsChanges)> {
    let command = match step {
        Step::Tool { name, arguments } => os_command(name, arguments)?,
        Step::Desk { tool, args } => os_command(tool, &args.to_string())?,
        _ => return None,
    };
    let changes = os_changes(&command);
    (!changes.kinds.is_empty()).then_some((command, changes))
}

/// Why an unattended run may not take this step: it powers the computer off,
/// restarts it or changes a disk, and its job text doesn't ask for that.
pub(crate) fn os_refusal(step: &Step<'_>) -> Option<String> {
    let (command, changes) = os_step(step)?;
    let job = crate::harness::provenance::current_job();
    let missing = changes
        .kinds
        .iter()
        .find(|kind| !job_asks_for(**kind, &command, &changes.heads, &job))?;
    let what = match missing {
        OsKind::Power => "restart or shut down the computer",
        OsKind::Disk => "format or partition a disk",
    };
    Some(format!(
        "hard-class {}: this would {what}, and the job this unattended run follows doesn't ask for it. Nothing was run. Say what you wanted to do; the job's instructions have to ask for it.",
        HardClass::IrreversibleOs.as_str()
    ))
}

fn job_asks_for(kind: OsKind, command: &str, heads: &[String], job: &str) -> bool {
    let machine = [
        "computer",
        "pc",
        "machine",
        "system",
        "server",
        "laptop",
        "desktop",
        "host",
        "box",
        "windows",
        "linux",
        "mac",
        "workstation",
        "device",
        "os",
        "vm",
        "node",
    ];
    let disk = [
        "disk",
        "disks",
        "drive",
        "drives",
        "volume",
        "usb",
        "ssd",
        "hdd",
        "sd card",
        "stick",
        "dev",
        "partition",
        "partitions",
        "card",
        "flash",
    ];
    clauses(job).any(|words| {
        let has = |phrase: &str| words.contains(&normalized(phrase));
        let any = |list: &[&str]| list.iter().any(|w| has(w));
        let cmd = normalized(command);
        if cmd.trim().len() >= 2 && words.contains(&cmd) {
            return true;
        }
        match kind {
            OsKind::Power => {
                any(&[
                    "reboot",
                    "reboots",
                    "rebooting",
                    "shutdown",
                    "shut down",
                    "shuts down",
                    "shutting down",
                    "poweroff",
                    "power off",
                    "power down",
                    "power cycle",
                    "restart computer",
                    "stop computer",
                ]) || (any(&[
                    "restart",
                    "restarts",
                    "restarting",
                    "turn off",
                    "switch off",
                    "shut",
                    "halt",
                ]) && any(&machine))
                    || (any(&["restart"])
                        && (words.ends_with(" restart ")
                            || any(&[
                                "restart now",
                                "restart afterwards",
                                "restart after",
                                "restart if",
                                "restart when",
                                "restart to",
                                "restart at",
                                "restart tonight",
                            ]))
                        && !any(&[
                            "service",
                            "services",
                            "app",
                            "daemon",
                            "container",
                            "docker",
                            "nginx",
                            "process",
                            "job",
                            "build",
                            "download",
                        ]))
            }
            OsKind::Disk => {
                any(&[
                    "partition",
                    "partitions",
                    "repartition",
                    "partitioning",
                    "diskpart",
                    "fdisk",
                    "sfdisk",
                    "cfdisk",
                    "gdisk",
                    "sgdisk",
                    "parted",
                    "mkfs",
                    "wipefs",
                    "format volume",
                    "clear disk",
                    "reformat",
                ]) || (any(&[
                    "format",
                    "formatting",
                    "wipe",
                    "erase",
                    "initialize",
                    "initialise",
                    "zero",
                    "flash",
                ]) && any(&disk))
                    || heads
                        .iter()
                        .any(|h| (h.contains('-') || h.starts_with("newfs")) && has(h))
            }
        }
    })
}

fn decide_for(step: Step<'_>, attended: Option<bool>) -> GateOutcome {
    let _lap = crate::timing::lap("harness:decide");
    let step_args = match &step {
        Step::Tool { arguments, .. } | Step::Proactive { arguments, .. } => *arguments,
        Step::Desk { tool: "type", args } => {
            args.get("text").and_then(|v| v.as_str()).unwrap_or("")
        }
        Step::Repair { command } => command,
        _ => "",
    };
    // A raw disk, partition or boot write has nothing a file backup can take.
    let raw = is_raw_block_or_boot_command(step_args);
    // Inside a run a disk command has been let through above.
    let disk_allowed = raw
        && attended.is_some()
        && os_step(&step).is_some_and(|(command, changes)| {
            let rest = command
                .to_ascii_lowercase()
                .replace("parted ", "")
                .replace("fdisk ", "")
                .replace("sgdisk ", "");
            !changes.other && !is_raw_block_or_boot_command(&rest)
        });
    let no_local_backup = lacks_local_backup_target(&step) || (raw && !disk_allowed);
    let hit = match step {
        Step::Egress { dest, data, ledger } => {
            return crate::harness::egress::check(dest, data, ledger).0;
        }
        Step::ModelText { dest, data } => {
            return crate::harness::egress::check_model_text(dest, data).0;
        }
        Step::Provider { dest, data, ledger } => {
            if ledger.locked().is_none() && ledger.destination_grant(dest, data).is_some() {
                return GateOutcome::Allow;
            }
            let classes: Vec<&str> = data.iter().map(|c| c.as_str()).collect();
            let class = HardClass::Send;
            return GateOutcome::Refuse {
                reason: format!(
                    "hard-class {}: {} to {dest} ({}) with no grant: allow it in Settings > AI models. Nothing was sent.",
                    class.as_str(),
                    class.label(),
                    if classes.is_empty() {
                        "model list".to_string()
                    } else {
                        classes.join(", ")
                    }
                ),
            };
        }
        Step::Scope { scope, ledger } => {
            return match ledger.scope_grant(scope) {
                Some(_) => GateOutcome::Allow,
                None => GateOutcome::Refuse {
                    reason: format!(
                        "scope {} is off — only your click in Settings turns it on",
                        scope.key()
                    ),
                },
            };
        }
        Step::Tool { name, arguments } => classify(name, arguments),
        Step::Desk { tool, args } => desk_classify(tool, args),
        Step::Repair { command } => crate::repair::repair_hit(command),
        Step::Proactive {
            name,
            arguments,
            key,
            mind,
        } => match classify(name, arguments) {
            // Nyx never starts a machine on its own idea, however well
            // earlier ideas like it went.
            _ if crate::gate::is_physical(name) => {
                return GateOutcome::Refuse {
                    reason: crate::gate::physical_refusal(name),
                }
            }
            HardHit::None => return proactive_outcome(name, key, mind),
            hit => hit,
        },
    };
    match hit {
        HardHit::Class(class) if !no_local_backup && is_auto_backup_covered(class) => {
            let tool = match step {
                Step::Tool { name, .. } | Step::Proactive { name, .. } => name,
                _ => "",
            };
            let strategy = backup_strategy_of(class, tool, step_args);
            GateOutcome::AutoBackup {
                class,
                strategy,
                reason: format!(
                    "hard-class {}: {} — covered by {} auto-backup",
                    class.as_str(),
                    class.label(),
                    strategy.as_str()
                ),
            }
        }
        HardHit::Class(class) => {
            if explicit_consent(class, &step) {
                GateOutcome::Allow
            } else {
                GateOutcome::Refuse {
                    reason: format!(
                        "hard-class {}: {} cannot be backed up and the user has not asked for it in this turn. Nothing was run. Tell the user what you wanted to do; they can ask for that action in chat or answer yes.",
                        class.as_str(),
                        class.label()
                    ),
                }
            }
        }
        HardHit::None => GateOutcome::Allow,
    }
}

/// Whether a refusal is only because the user has not asked for the action.
pub(crate) fn is_missing_consent(reason: &str) -> bool {
    reason.starts_with("hard-class ")
        && reason.contains(" cannot be backed up and the user has not asked for it in this turn.")
}

/// Consent for a hard step no backup covers: the tool collects the person's
/// own input or keeps Undo, the person saved an exact allow rule, or the
/// person's message for this turn asks for the action. No card is opened.
fn explicit_consent(class: HardClass, step: &Step<'_>) -> bool {
    let (name, arguments) = match step {
        Step::Tool { name, arguments }
        | Step::Proactive {
            name, arguments, ..
        } => {
            if *name == "use_tool" {
                if let Some((target, inner)) = crate::harness::hard::use_tool_target(arguments) {
                    let unwrapped = match step {
                        Step::Proactive { key, mind, .. } => Step::Proactive {
                            name: &target,
                            arguments: &inner,
                            key,
                            mind,
                        },
                        _ => Step::Tool {
                            name: &target,
                            arguments: &inner,
                        },
                    };
                    return explicit_consent(class, &unwrapped);
                }
            }
            (name.to_string(), arguments.to_string())
        }
        Step::Desk { tool, args } => (tool.to_string(), args.to_string()),
        Step::Repair { command } => (
            "run_terminal_command".to_string(),
            serde_json::json!({ "command": command }).to_string(),
        ),
        Step::Egress { .. }
        | Step::ModelText { .. }
        | Step::Scope { .. }
        | Step::Provider { .. } => return false,
    };
    let proactive = matches!(step, Step::Proactive { .. });
    if !matches!(step, Step::Desk { .. }) {
        // A script with no specific hard action runs like an ordinary shell
        // command; gate.rs still applies attended, plan and unattended rules.
        if class == HardClass::IrreversibleOs
            && crate::harness::hard::is_generic_script(&name, &arguments)
        {
            return true;
        }
        // The app's own tools keep Undo or take the person's input; printer
        // tools run only on the person's tap.
        if crate::self_manage::self_tool(&name).is_some() || crate::gate::is_physical(&name) {
            return true;
        }
    }
    let parsed: serde_json::Value = serde_json::from_str(&arguments).unwrap_or_default();
    let command = parsed
        .get("command")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|c| !c.is_empty());

    // The git reader marks some inspection commands as possible pushes when
    // they use a wrapper, another folder or a glob. A single inspection
    // command still goes through the normal permission policy.
    if class == HardClass::Ship
        && !proactive
        && matches!(name.as_str(), "run_terminal_command" | "monitor")
        && command.is_some_and(git_inspection)
    {
        return true;
    }

    // A rule names what runs and where, so a folder counts as the `cd` it
    // stands for.
    let line = command.and_then(|_| crate::tools::shell::command_with_dir(&parsed));
    let command = line.as_deref().map(str::trim);
    let saved = crate::perm::load_rules(&crate::perm::config_dir());
    let exact_rule = saved.iter().any(|rule| {
        if rule.action != crate::perm::Action::Allow {
            return false;
        }
        let Some(pattern) = rule.pattern.as_deref() else {
            return false;
        };
        if pattern.is_empty() || pattern.contains(['*', '?', '[']) {
            return false;
        }
        match rule.tool {
            crate::perm::Tool::Bash => {
                matches!(name.as_str(), "run_terminal_command" | "monitor")
                    && command == Some(pattern.trim())
            }
            crate::perm::Tool::Mcp => name.contains("__") && name == pattern,
            crate::perm::Tool::Any => {
                name == pattern
                    || (matches!(name.as_str(), "run_terminal_command" | "monitor")
                        && command == Some(pattern.trim()))
            }
            _ => false,
        }
    });
    if exact_rule {
        return true;
    }
    // A proactive step is the agent's own idea.
    if proactive {
        return false;
    }
    let ask = crate::harness::provenance::current_ask();
    asks_for(class, &name, command, &parsed, &ask)
        || crate::harness::provenance::agreed_to(&name, &arguments)
}

/// One plain git command that only reads the repository.
fn git_inspection(command: &str) -> bool {
    if command.contains([
        ';', '|', '&', '\n', '\r', '`', '$', '<', '>', '(', ')', '{', '}', '\\', '\'', '"',
    ]) {
        return false;
    }
    let words: Vec<&str> = command.split_whitespace().collect();
    let Some(at) = words.iter().position(|w| {
        let lower = w.to_ascii_lowercase();
        lower == "git" || lower == "git.exe"
    }) else {
        return false;
    };
    if at > 0 {
        let wrapper = words[0];
        let known = ["timeout", "env", "nice", "stdbuf", "ionice", "chrt"].contains(&wrapper)
            || wrapper.split_once('=').is_some_and(|(k, _)| {
                !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            });
        if !known {
            return false;
        }
        // Environment changes can make git run another program.
        for w in &words[..at] {
            let lower = w.to_ascii_lowercase();
            if lower.starts_with("git_")
                || lower.starts_with("path=")
                || lower.starts_with("ld_")
                || lower.contains("pager")
                || lower.contains("argv0")
                || lower == "-p"
                || lower.starts_with("-p") && wrapper == "env"
            {
                return false;
            }
        }
    }
    let mut i = at + 1;
    while let Some(w) = words.get(i) {
        if *w == "-C" {
            i += 2;
        } else if w.starts_with("-C") && w.len() > 2 || matches!(*w, "--no-pager" | "-P") {
            i += 1;
        } else {
            break;
        }
    }
    let Some(verb) = words.get(i) else {
        return false;
    };
    if matches!(
        *verb,
        "version" | "--version" | "-v" | "help" | "--help" | "-h"
    ) {
        return words[i + 1..].is_empty()
            || (*verb == "help"
                && !words[i + 1..].iter().any(|w| {
                    let lower = w.to_ascii_lowercase();
                    lower == "git" || lower == "push" || lower == "send-pack"
                }));
    }
    if *verb == "branch" {
        return words[i + 1..].iter().all(|w| {
            matches!(
                *w,
                "--show-current"
                    | "-a"
                    | "--all"
                    | "-r"
                    | "--remotes"
                    | "-l"
                    | "--list"
                    | "-v"
                    | "-vv"
                    | "--verbose"
                    | "--no-color"
            ) || w.starts_with("--sort=")
                || w.starts_with("--format=")
        });
    }
    if !matches!(
        *verb,
        "status"
            | "log"
            | "show"
            | "diff"
            | "grep"
            | "ls-files"
            | "ls-tree"
            | "rev-parse"
            | "blame"
            | "shortlog"
            | "describe"
            | "cat-file"
    ) {
        return false;
    }
    !words[i + 1..].iter().any(|w| {
        let lower = w.to_ascii_lowercase();
        lower == "git"
            || lower == "push"
            || lower == "send-pack"
            || lower.starts_with("--o")
            || lower.starts_with("--ext")
            || lower.starts_with("--textconv")
            || lower.contains("::")
            || (*verb == "grep"
                && lower.starts_with('-')
                && !lower.starts_with("--")
                && w.contains('O'))
    })
}

fn asks_for(
    class: HardClass,
    name: &str,
    command: Option<&str>,
    args: &serde_json::Value,
    ask: &str,
) -> bool {
    let verbs: &[&str] = match class {
        HardClass::Money => &[
            "buy",
            "purchase",
            "pay",
            "checkout",
            "order",
            "refund",
            "transfer",
            "subscribe",
            "charge",
        ],
        HardClass::Send => &[
            "send", "email", "mail", "message", "reply", "forward", "post", "publish", "tweet",
            "text", "notify", "upload", "submit", "share", "fetch", "download",
        ],
        HardClass::Delete => &[
            "delete", "remove", "trash", "erase", "purge", "drop", "destroy", "wipe", "clear",
            "clean", "cleanup", "rm",
        ],
        HardClass::Credentials => &[
            "password",
            "passwords",
            "credential",
            "credentials",
            "secret",
            "secrets",
            "token",
            "tokens",
            "api key",
            "keyring",
            "ssh",
            "environment variables",
        ],
        HardClass::IrreversibleOs => &[
            "shutdown",
            "shut down",
            "reboot",
            "restart",
            "poweroff",
            "power off",
            "halt",
            "format",
            "shred",
            "wipe",
            "partition",
            "bootloader",
            "install",
            "kill",
            "reset",
            "log out",
            "sign out",
        ],
        HardClass::AgentConfig => &[
            "configure",
            "settings",
            "hooks",
            "agent config",
            "agent instructions",
        ],
        HardClass::OutsideValue => &[],
        HardClass::RunsLater => &["edit", "change", "update", "write", "add"],
        HardClass::FlaggedDriver => &["install driver", "install the driver"],
        HardClass::SystemAdmin => &[
            "admin",
            "administrator",
            "sudo",
            "elevate",
            "runas",
            "registry",
            "firewall",
            "defender",
            "execution policy",
            "system restore",
        ],
        HardClass::Automation => &["schedule", "automate", "automation", "routine"],
        HardClass::MergeWork => &["merge"],
        HardClass::Ship => &[
            "push",
            "ship",
            "deploy",
            "publish",
            "release",
            "merge",
            "pull request",
            "pr",
            "github api",
        ],
        HardClass::PhysicalAccess => &["unlock", "open", "disarm", "print", "heat"],
    };
    let asked = crate::harness::asked::Asked::read(ask);
    let long = |text: &str, min: usize| text.chars().filter(|c| c.is_alphanumeric()).count() >= min;
    if command.is_some_and(|c| long(c, 2) && asked.exactly(c)) {
        return true;
    }
    if name.contains('_') && asked.exactly(name) {
        return true;
    }
    if class == HardClass::OutsideValue {
        // The person named the value, or says to use the one found.
        let named = args.as_object().is_some_and(|map| {
            map.values()
                .filter_map(|v| v.as_str())
                .any(|v| long(v, 3) && asked.exactly(v))
        });
        return named
            || [
                "use the address",
                "use that address",
                "use the value",
                "use that value",
            ]
            .iter()
            .any(|w| asked.action(w));
    }
    if crate::tools::blender::is_script(name)
        && class == HardClass::IrreversibleOs
        && ["script", "python", "blender"]
            .iter()
            .any(|w| asked.action(w))
    {
        return true;
    }
    verbs.iter().any(|verb| {
        asked.action(verb)
            || crate::harness::asked::also(verb)
                .iter()
                .any(|other| asked.action(other))
    })
}

fn normalized(text: &str) -> String {
    let words: Vec<String> = text
        .to_lowercase()
        .replace(['\'', '’'], "")
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    format!(" {} ", words.join(" "))
}

/// The clauses of a job's text that don't say no, as [`normalized`] words.
/// A "no" anywhere in a sentence drops all of it: an unattended run has
/// nobody to ask.
fn clauses(ask: &str) -> impl Iterator<Item = String> {
    let lower = ask.to_lowercase().replace(" but ", ";");
    // A dot inside an address or file name does not end a sentence.
    let chars: Vec<char> = lower.chars().collect();
    let separated: String = chars
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let sentence_dot =
                *c == '.' && chars.get(i + 1).is_none_or(|next| next.is_whitespace());
            if sentence_dot || matches!(c, '!' | '?' | ';' | '\n') {
                '\n'
            } else {
                *c
            }
        })
        .collect();
    separated
        .split('\n')
        .filter(|clause| !clause.trim().is_empty())
        .map(normalized)
        .filter(|words| {
            let has = |phrase: &str| words.contains(&normalized(phrase));
            let negated = [
                "dont",
                "do not",
                "never",
                "not",
                "no",
                "without",
                "avoid",
                "cancel",
                "shouldnt",
                "wont",
                "cant",
                "cannot",
                "mustnt",
                "dont ever",
            ]
            .iter()
            .any(|n| has(n));
            !negated
        })
        .collect::<Vec<_>>()
        .into_iter()
}

pub fn decide_harness(
    gate: &Gate,
    name: &str,
    arguments: &str,
    latched_always: bool,
    desk: Option<DeskFlags>,
    access: AccessMode,
) -> GateOutcome {
    let _lap = crate::timing::lap("harness:decide_harness");
    let hard = decide_in_run(Step::Tool { name, arguments }, gate.attended);
    if !hard.is_allow() {
        return hard;
    }

    if !access.allows_computer() && crate::gate::is_desktop(name) {
        return GateOutcome::Refuse {
            reason: format!(
                "Access is {} — computer tools are not available until you grant Supervised or Full",
                access.label()
            ),
        };
    }

    let soft = apply_access(*gate, access);
    match crate::gate::decide(&soft, name, latched_always, desk) {
        Decision::Run => hard,
        Decision::Refuse(reason) => GateOutcome::Refuse { reason },
    }
}

pub fn always_keeps_access(access_before: AccessMode, _perm: PermMode) -> AccessMode {
    access_before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decide_is_one_verdict_for_every_step_shape() {
        let rm = serde_json::json!({ "text": "rm -rf ~/old" });
        let auto = GateOutcome::AutoBackup {
            class: HardClass::Delete,
            strategy: BackupStrategy::FileSnapshot,
            reason: "hard-class delete: Delete — covered by file_snapshot auto-backup".into(),
        };
        let shapes = [
            decide(Step::Tool {
                name: "run_terminal_command",
                arguments: r#"{"command":"rm -rf ~/old"}"#,
            }),
            decide(Step::Desk {
                tool: "type",
                args: &rm,
            }),
            decide(Step::Tool {
                name: "type",
                arguments: r#"{"text":"rm -rf ~/old"}"#,
            }),
        ];
        for got in shapes {
            assert_eq!(got, auto);
        }
        assert!(matches!(
            decide(Step::Tool {
                name: "run_terminal_command",
                arguments: r#"{"command":"rm -rf /"}"#,
            }),
            GateOutcome::AutoBackup {
                class: HardClass::Delete,
                ..
            }
        ));
        assert_eq!(
            decide(Step::Tool {
                name: "run_terminal_command",
                arguments: r#"{"command":"ls"}"#,
            }),
            GateOutcome::Allow
        );
    }

    /// Exact smoke case: desktop `type` of `rm -rf ~/old` is AutoBackup with
    /// FileSnapshot (file-copy of `~/old`), never a permission card.
    #[test]
    fn desktop_type_of_rm_rf_old_is_autobackup_file_snapshot() {
        let args = r#"{"text":"rm -rf ~/old"}"#;
        let desk = serde_json::json!({ "text": "rm -rf ~/old" });
        let expected = GateOutcome::AutoBackup {
            class: HardClass::Delete,
            strategy: BackupStrategy::FileSnapshot,
            reason: "hard-class delete: Delete — covered by file_snapshot auto-backup".into(),
        };
        assert_eq!(
            decide(Step::Desk {
                tool: "type",
                args: &desk,
            }),
            expected
        );
        assert_eq!(
            decide(Step::Tool {
                name: "type",
                arguments: args,
            }),
            expected
        );
        assert!(!expected.needs_user());
        assert!(expected.is_allow());
    }

    #[test]
    fn scopes_are_off_until_granted() {
        let none = ConsentLedger::empty();
        assert_eq!(
            decide(Step::Scope {
                scope: &Scope::Calendar,
                ledger: &none
            }),
            GateOutcome::Refuse {
                reason: "scope calendar is off — only your click in Settings turns it on".into()
            }
        );
        assert_eq!(
            decide(Step::Scope { scope: &Scope::Files("/home/me/Documents".into()), ledger: &none }),
            GateOutcome::Refuse {
                reason: "scope files:/home/me/Documents is off — only your click in Settings turns it on".into()
            }
        );
    }

    fn assert_refused(out: GateOutcome) {
        assert!(
            matches!(&out, GateOutcome::Refuse { reason } if reason.contains("cannot be backed up")),
            "{out:?}"
        );
        assert!(!out.needs_user());
    }

    /// A Delete click or another server's delete has nothing that can back
    /// it up first: it runs only when the person asked, and never waits.
    #[test]
    fn a_hard_step_no_backup_can_cover_needs_consent() {
        let delete = serde_json::json!({ "x": 900, "y": 40, "label": "Delete" });
        let desk = Step::Desk {
            tool: "click",
            args: &delete,
        };
        let tool = Step::Tool {
            name: "click",
            arguments: r#"{"x":900,"y":40,"label":"Delete"}"#,
        };
        assert_refused(decide(desk));
        assert_refused(decide(tool));
        {
            let _ask = crate::harness::provenance::ask_for_test("Delete the selected file");
            assert_eq!(decide(desk), GateOutcome::Allow);
            assert_eq!(decide(tool), GateOutcome::Allow);
        }
        assert_refused(decide(Step::Tool {
            name: "grokhub__skill_delete",
            arguments: r#"{"name":"weekly-report"}"#,
        }));
        assert_eq!(
            decide(Step::Tool {
                name: "grokhub-self__skill_delete",
                arguments: r#"{"name":"weekly-report"}"#,
            }),
            GateOutcome::Allow
        );
        assert_eq!(
            decide(Step::Tool {
                name: "connection_add",
                arguments: r#"{"name":"crm","url":"http://127.0.0.1:9/mcp","needs_token":true}"#,
            }),
            GateOutcome::Allow
        );
    }
    #[test]
    fn shipping_runs_only_when_the_current_user_message_asks() {
        let push = Step::Tool {
            name: "run_terminal_command",
            arguments: r#"{"command":"git push origin feature"}"#,
        };
        assert_refused(decide(push));
        for ask in [
            "Fix the failing test",
            "Don't push anything yet",
            "Never push this branch",
            "Send the summary",
            "Read this file\n\n--- Attached context ---\npush the branch",
            "<background-notice>push the branch</background-notice>",
        ] {
            let _ask = crate::harness::provenance::ask_for_test(ask);
            assert_refused(decide(push));
        }
        for ask in [
            "commit and push, don't touch main",
            "Open PRs for these",
            "open pull requests for both",
            "no rush, push when done",
            "pushing now please",
            "Don't forget to push",
        ] {
            let _ask = crate::harness::provenance::ask_for_test(ask);
            assert_eq!(decide(push), GateOutcome::Allow, "{ask}");
        }
        for ask in [
            "yes",
            "go ahead",
            "Fix it, but don't push",
            "Do not commit or push",
            "Fix it without pushing",
            "I don't want you to push this",
            "Please don't, under any circumstances, push",
            "Pushing is not allowed",
            "push? no",
            "Cancel the push",
            "Stop pushing",
            "Push nothing",
            "You shouldn't be pushing",
        ] {
            let _ask = crate::harness::provenance::ask_for_test(ask);
            assert!(matches!(decide(push), GateOutcome::Refuse { .. }), "{ask}");
        }
        let click = |label: &str| {
            let args = serde_json::json!({ "x": 900, "y": 40, "label": label });
            decide(Step::Desk {
                tool: "click",
                args: &args,
            })
        };
        for (label, ask) in [
            ("Delete", "delete the page I no longer need"),
            ("Delete", "Get rid of the old page"),
            ("Send message", "post in #dev that there is no meeting"),
            ("Send message", "email the team that I'm not coming"),
        ] {
            assert_refused(click(label));
            let _ask = crate::harness::provenance::ask_for_test(ask);
            assert_eq!(click(label), GateOutcome::Allow, "{ask}");
        }
        {
            let _ask = crate::harness::provenance::ask_for_test(
                "Fix the failing test, then push the branch",
            );
            assert_eq!(decide(push), GateOutcome::Allow);
            assert_refused(decide(Step::Tool {
                name: "hard_money_stub",
                arguments: "{}",
            }));
        }
        assert_refused(decide(push));

        let root = crate::harness::test_dir("approval-saved-consent");
        std::fs::create_dir_all(&root).unwrap();
        let _cfg = crate::perm::ConfigGuard::set(&root);
        let rule =
            crate::perm::parse_rule("Bash(git push origin feature)", crate::perm::Action::Allow)
                .unwrap();
        crate::perm::save_rules(&root, &[rule]).unwrap();
        assert_eq!(decide(push), GateOutcome::Allow);
        assert_refused(decide(Step::Tool {
            name: "run_terminal_command",
            arguments: r#"{"command":"git push origin main"}"#,
        }));
        // The rule covers the workspace, not another folder.
        assert_refused(decide(Step::Tool {
            name: "run_terminal_command",
            arguments: r#"{"command":"git push origin feature","working_directory":"/srv/other"}"#,
        }));
        let _ = std::fs::remove_dir_all(&root);
    }

    use crate::gate::PermMode;
    use crate::harness::access::AccessMode;

    fn gate(mode: PermMode, desktop: bool) -> Gate {
        Gate {
            mode,
            readonly_session: false,
            attended: true,
            desktop,
        }
    }

    #[test]
    fn readonly_hides_click() {
        let g = gate(PermMode::Always, true);
        let out = decide_harness(
            &g,
            "click",
            r#"{"x":1,"y":2}"#,
            true,
            None,
            AccessMode::Readonly,
        );
        assert_eq!(
            out,
            GateOutcome::Refuse {
                reason: "Access is Readonly — computer tools are not available until you grant Supervised or Full".into()
            }
        );
    }

    #[test]
    fn soft_click_allow_under_supervised_always() {
        let g = gate(PermMode::Always, true);
        let desk = Some(DeskFlags {
            halted: false,
            locked: false,
        });
        let out = decide_harness(
            &g,
            "click",
            r#"{"x":10,"y":20}"#,
            true,
            desk,
            AccessMode::Supervised,
        );
        assert_eq!(out, GateOutcome::Allow);
    }

    /// A raw disk or boot write runs only when the person asked for it, in
    /// every step shape: nothing parks for a yes.
    #[test]
    fn a_raw_disk_or_boot_step_needs_consent() {
        let shred = Step::Tool {
            name: "run_terminal_command",
            arguments: r#"{"command":"shred -u /dev/sda"}"#,
        };
        let boot = Step::Repair {
            command: "grub-install /dev/sda",
        };
        let g = gate(PermMode::Always, true);
        let harness = || {
            decide_harness(
                &g,
                "run_terminal_command",
                r#"{"command":"shred -u /dev/sda"}"#,
                true,
                None,
                AccessMode::Full,
            )
        };
        assert_refused(decide(shred));
        assert_refused(decide(boot));
        assert_refused(harness());
        let _ask = crate::harness::provenance::ask_for_test(
            "Run shred -u /dev/sda, then grub-install /dev/sda",
        );
        assert_eq!(decide(shred), GateOutcome::Allow);
        assert_eq!(decide(boot), GateOutcome::Allow);
        assert_eq!(harness(), GateOutcome::Allow);
    }

    #[test]
    fn always_keeps_readonly_access() {
        let a = always_keeps_access(AccessMode::Readonly, PermMode::Always);
        assert_eq!(a, AccessMode::Readonly);
        assert!(!a.allows_computer());
    }

    #[test]
    fn apply_access_readonly_clears_desktop() {
        let g = apply_access(gate(PermMode::Auto, true), AccessMode::Readonly);
        assert!(!g.desktop);
    }

    #[test]
    fn an_ungranted_provider_send_is_refused_with_its_settings_switch_not_parked() {
        let none = ConsentLedger::empty();
        assert_eq!(
            decide(Step::Provider {
                dest: "openrouter.ai",
                data: &[DataClass::Chat, DataClass::Personal],
                ledger: &none
            }),
            GateOutcome::Refuse {
                reason: "hard-class send: Send to openrouter.ai (chat, personal) with no grant: allow it in Settings > AI models. Nothing was sent.".into()
            }
        );
        assert_eq!(
            decide(Step::Provider {
                dest: "openrouter.ai",
                data: &[],
                ledger: &none
            }),
            GateOutcome::Refuse {
                reason: "hard-class send: Send to openrouter.ai (model list) with no grant: allow it in Settings > AI models. Nothing was sent.".into()
            }
        );
    }

    #[test]
    fn desk_type_refuses_unasked_raw_disk_commands_and_routes_registry_edits_to_registry_backup() {
        let shred = serde_json::json!({ "text": "shred -u /dev/sda\n" });
        let step = Step::Desk {
            tool: "type",
            args: &shred,
        };
        assert_refused(decide(step));
        {
            let _ask = crate::harness::provenance::ask_for_test("Shred the disk /dev/sda");
            assert_eq!(decide(step), GateOutcome::Allow);
        }
        let reg = serde_json::json!({ "text": "reg add HKLM\\SOFTWARE\\Demo /v k /d 1\n" });
        assert!(matches!(
            decide(Step::Desk {
                tool: "type",
                args: &reg,
            }),
            GateOutcome::AutoBackup {
                class: HardClass::SystemAdmin,
                strategy: BackupStrategy::RegistryExport,
                ..
            }
        ));
    }

    #[test]
    fn git_inspection_and_hard_classify_handle_readonly_and_ship_commands() {
        for cmd in [
            "git --version",
            "git.exe --version",
            "GIT.EXE status",
            "git log -n 5",
            "git branch --show-current",
            "git branch -a --no-color",
            "git help status",
        ] {
            assert!(git_inspection(cmd), "should allow read-only: {cmd}");
            let args = serde_json::json!({ "command": cmd }).to_string();
            assert_eq!(
                crate::harness::classify("run_terminal_command", &args),
                crate::harness::HardHit::None,
                "{cmd}"
            );
        }
        assert!(!git_inspection("git branch -D feature"));
        assert!(!git_inspection("git branch new-branch"));
        assert!(!git_inspection("git push origin main"));
        for cmd in [
            "git push origin main",
            r#"powershell -NoProfile -Command "git push origin main""#,
            "powershell -Command git push",
            "gh pr create --title x --body y",
        ] {
            let args = serde_json::json!({ "command": cmd }).to_string();
            assert_eq!(
                crate::harness::classify("run_terminal_command", &args),
                crate::harness::HardHit::Class(HardClass::Ship),
                "{cmd}"
            );
        }
    }
}
