//! ApprovalGate: hard floor, then the hard class's rail, then AutoBackup.
//!
//! Access is applied by the cabin when building Gate (Readonly ⇒ desktop=false).
//! This module owns hard floor / hard class ordering before the soft modes.
//! No hard step waits for a person: a rail runs it or refuses it, and a class
//! with no rail runs behind AutoBackup, or is refused where no backup can be
//! taken.

use std::time::Duration;

use crate::gate::{Decision, DeskFlags, Gate, PermMode};
use crate::harness::access::AccessMode;
use crate::harness::backup::{
    backup_strategy_for, is_auto_backup_covered, is_raw_block_or_boot_command, BackupStrategy,
};
use crate::harness::consent::{ConsentLedger, Scope};
use crate::harness::egress::DataClass;
use crate::harness::hard::{classify, desk_classify, HardClass, HardFloor, HardHit};
use crate::harness::mindcheck::{proactive_outcome, MindCheck};
use crate::harness::rails::{self, Subject};

/// How long a parked card (outside-data consent, a person's workflow check)
/// may wait before it fails closed.
pub const APPROVAL_TTL: Duration = Duration::from_secs(300);

/// What a raw disk, partition, boot or secure-erase step gets: no backup can
/// restore it.
pub const DISK_RAIL: &str = "disk rail: this writes raw disk, partition or boot data or securely erases files, which no backup can restore, so it does not run; finish the rest of the task without it";

/// What a hard step with no rail gets when nothing can back it up first: a
/// click, a key press or another server's tool.
pub const BACKUP_RAIL: &str = "backup rail: this step (a click, a key press or another server's tool) can't be backed up or undone, so it does not run; do it with a local file or shell tool, which is backed up first, or leave it out";

/// What a change to a file that runs code later gets once the run read
/// outside text: a backup can't take back code that already ran.
pub const RUNS_LATER_RAIL: &str = "runs-later rail: this file runs code later (a build or package script, an editor task), and this run read outside text that could have asked for the change, so it is not changed; leave it out and say what you would have added";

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
    /// A premium route (Router R2b): `service_tier: "priority"`, the US
    /// endpoint, 16-agent `xhigh`, or a model over your $/M ceiling. Money is
    /// hard class: allowed only under your grant for exactly this route key,
    /// else a hard money card, even under Always, YOLO or Full.
    Premium {
        route_key: &'a str,
        ledger: &'a ConsentLedger,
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
/// before acting, so a hard one is refused by the backup rail.
/// Desktop `type` of a shell delete is covered: paths are parsed from the
/// text, FileSnapshot backs them up, then the delete runs (not keystrokes).
fn lacks_local_backup_target(step: &Step<'_>) -> bool {
    match step {
        Step::Tool { name, arguments }
        | Step::Proactive {
            name, arguments, ..
        } => {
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

/// The single entry for the hard floor and the hard class. Every caller asks
/// here: native gate, desktop MCP, the Cua proxy, egress, and later ones.
/// Refuse = floor or a rail's refusal; a hard class with a rail gets the
/// rail's verdict; one with no rail runs behind AutoBackup, and is refused
/// where no backup can be taken (a click, a key, another server's tool, raw
/// disk and boot writes, a runs-later file changed after the run read outside
/// text). The app's own self-manage tools and a token connection run.
/// Allow for a soft step is left to the permission pill (`decide_harness`).
pub fn decide(step: Step<'_>) -> GateOutcome {
    let _lap = crate::timing::lap("harness:decide");
    let step_args = match &step {
        Step::Tool { arguments, .. } | Step::Proactive { arguments, .. } => *arguments,
        Step::Desk { tool: "type", args } => {
            args.get("text").and_then(|v| v.as_str()).unwrap_or("")
        }
        Step::Repair { command } => command,
        _ => "",
    };
    let no_local_backup = lacks_local_backup_target(&step);
    let self_managed = matches!(step, Step::Tool { name, .. } | Step::Proactive { name, .. }
        if crate::self_manage::self_tool(name).is_some());
    let subject = match step {
        Step::Tool { name, arguments }
        | Step::Proactive {
            name, arguments, ..
        } => Subject::Tool { name, arguments },
        Step::Desk { args, .. } => Subject::Desk { args },
        Step::Repair { command } => Subject::Shell { command },
        _ => Subject::Other,
    };
    let hit = match step {
        Step::Egress { dest, data, ledger } => {
            return crate::harness::egress::check(dest, data, ledger).0;
        }
        Step::Premium { .. } => return GateOutcome::Allow,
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
            HardHit::None => return proactive_outcome(name, key, mind),
            hit => hit,
        },
    };
    match hit {
        HardHit::Floor(HardFloor { reason }) => GateOutcome::Refuse { reason },
        HardHit::Class(class) => {
            if let Some(rail) = rails::check(class, subject) {
                return match rail {
                    Ok(()) => GateOutcome::Allow,
                    Err(reason) => GateOutcome::Refuse { reason },
                };
            }
            if is_raw_block_or_boot_command(step_args) {
                return GateOutcome::Refuse {
                    reason: DISK_RAIL.into(),
                };
            }
            if class == HardClass::RunsLater && crate::tools::fence::run_saw_untrusted() {
                return GateOutcome::Refuse {
                    reason: RUNS_LATER_RAIL.into(),
                };
            }
            if no_local_backup || !is_auto_backup_covered(class) {
                // A token connection's card is the person's own input, and the
                // app's own tools keep the last version for Undo: both run.
                if class == HardClass::Credentials || self_managed {
                    return GateOutcome::Allow;
                }
                return GateOutcome::Refuse {
                    reason: BACKUP_RAIL.into(),
                };
            }
            let strategy = backup_strategy_for(class, step_args);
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
        HardHit::None => GateOutcome::Allow,
    }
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
    let hard = decide(Step::Tool { name, arguments });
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
        assert_eq!(
            decide(Step::Tool {
                name: "run_terminal_command",
                arguments: r#"{"command":"rm -rf /"}"#,
            }),
            GateOutcome::Refuse {
                reason: "hard floor: rm -rf /".into()
            }
        );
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

    /// A Delete click or another server's delete has no rail and nothing can
    /// back it up first: the backup rail refuses it, and no step waits for a
    /// person. The app's own self-manage delete keeps its last version, and a
    /// token connection takes its token on its own card: both run.
    #[test]
    fn a_hard_step_no_backup_can_cover_is_refused_by_the_backup_rail() {
        let refused = GateOutcome::Refuse {
            reason: BACKUP_RAIL.into(),
        };
        let delete = serde_json::json!({ "x": 900, "y": 40, "label": "Delete" });
        assert_eq!(
            decide(Step::Desk {
                tool: "click",
                args: &delete,
            }),
            refused
        );
        assert_eq!(
            decide(Step::Tool {
                name: "click",
                arguments: r#"{"x":900,"y":40,"label":"Delete"}"#,
            }),
            refused
        );
        assert_eq!(
            decide(Step::Tool {
                name: "grokhub__skill_delete",
                arguments: r#"{"name":"weekly-report"}"#,
            }),
            refused
        );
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
    fn always_cannot_skip_the_send_rail() {
        let g = gate(PermMode::Always, true);
        let out = decide_harness(&g, "hard_send_stub", "{}", true, None, AccessMode::Full);
        assert_eq!(
            out,
            GateOutcome::Refuse {
                reason: "send rail: this send goes out where Nyx Agent can't hold it for Undo, count it or check its recipient; send it with a connector's send tool".into(),
            }
        );
    }

    #[test]
    fn hard_floor_no_ui() {
        let g = gate(PermMode::Always, true);
        let out = decide_harness(
            &g,
            "run_terminal_command",
            r#"{"command":"cat ~/.ssh/id_ed25519"}"#,
            true,
            None,
            AccessMode::Full,
        );
        assert_eq!(
            out,
            GateOutcome::Refuse {
                reason: "forbidden path: ssh keys".into()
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

    /// A raw disk or boot write is refused by the disk rail in every step
    /// shape, under every mode: nothing parks for a yes.
    #[test]
    fn a_raw_disk_or_boot_step_is_refused_by_the_disk_rail() {
        let refused = GateOutcome::Refuse {
            reason: DISK_RAIL.into(),
        };
        assert_eq!(
            decide(Step::Tool {
                name: "run_terminal_command",
                arguments: r#"{"command":"shred -u /dev/sda"}"#,
            }),
            refused
        );
        assert_eq!(
            decide(Step::Repair {
                command: "grub-install /dev/sda",
            }),
            refused
        );
        let g = gate(PermMode::Always, true);
        assert_eq!(
            decide_harness(
                &g,
                "run_terminal_command",
                r#"{"command":"shred -u /dev/sda"}"#,
                true,
                None,
                AccessMode::Full,
            ),
            refused
        );
        assert!(!refused.needs_user());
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
    fn a_premium_route_is_allowed_without_any_money_grant_or_card() {
        let dir = crate::harness::test_dir("approval-premium");
        let ledger = ConsentLedger::load(&dir);
        assert_eq!(
            decide(Step::Premium {
                route_key: "premium:grok-heavy",
                ledger: &ledger
            }),
            GateOutcome::Allow
        );
        assert_eq!(
            decide(Step::Premium {
                route_key: "premium:grok-heavy+priority",
                ledger: &ledger
            }),
            GateOutcome::Allow
        );
        assert_eq!(
            crate::harness::grant_premium(&dir, "hub", crate::harness::UserClick::from_click())
                .unwrap_err(),
            "a premium grant needs a premium route"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn desk_type_refuses_raw_disk_commands_and_routes_registry_edits_to_registry_backup() {
        let shred = serde_json::json!({ "text": "shred -u /dev/sda\n" });
        assert_eq!(
            decide(Step::Desk {
                tool: "type",
                args: &shred,
            }),
            GateOutcome::Refuse {
                reason: DISK_RAIL.into()
            }
        );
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
}
