//! The slash commands that act on a saved chat or on the project list:
//! `/rename`, `/pin`, `/delete`, `/sessions`, `/context`, `/usage`, `/rewind`
//! and `/project`. `slash.rs` reads the line; this runs it. The destructive
//! ones answer with a question first and change nothing until the same line
//! comes back with `yes`. The memory, learning, skill and ledger commands
//! run here too: a read answers with a notice, a change asks first.

use std::path::{Path, PathBuf};

use nyx_agent::harness::ChangeKind;
use nyx_agent::perm::ConfigGuard;

use crate::projects::chat::Attached;
use crate::skills::Row;
use crate::slash::{Effect, Op};
use crate::{history, projects};

/// The cabin's words for `/rewind` with nothing after it.
pub const REWIND_NA: &str = "N/A on native threads: the session is append-only.";
const NO_CHAT: &str = "Send a message first. This chat isn't saved yet.";

/// What a command needs to know about where it was typed.
pub struct Ctx<'a> {
    pub config_dir: &'a Path,
    /// The chat the line was typed in, when the page says which.
    pub conversation_id: Option<&'a str>,
    /// The app's folder; a chat with a project attached works in its own.
    pub bound: &'a str,
    /// Which chats a paired browser may see; `None` on this computer.
    pub owned: Option<&'a dyn Fn(&str) -> bool>,
    /// True only for Code sessions; normal Chat refuses vstack / coding skills & bundles.
    pub code_session: bool,
}

/// An effect, and the folder the chat works in afterwards when it changed
/// (`Some("")` is unbound).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub effect: Effect,
    pub workspace: Option<String>,
}

fn notice(text: impl Into<String>) -> Result<Applied, String> {
    Ok(Applied {
        effect: Effect::Notice { text: text.into() },
        workspace: None,
    })
}

fn confirm(prompt: String, yes: &str) -> Result<Applied, String> {
    Ok(Applied {
        effect: Effect::Confirm {
            prompt,
            yes: yes.into(),
        },
        workspace: None,
    })
}

fn chat<'a>(cx: &Ctx<'a>) -> Result<&'a str, String> {
    let id = cx.conversation_id.ok_or(NO_CHAT)?;
    if cx.owned.is_some_and(|owned| !owned(id)) {
        return Err(crate::remote::NOT_YOURS.into());
    }
    Ok(id)
}

fn saved(cx: &Ctx, id: &str) -> Result<nyx_agent::SessionInfo, String> {
    if !id.starts_with(history::PREFIX) {
        return Err(history::NOT_SHELL.into());
    }
    let _config = ConfigGuard::set(cx.config_dir);
    nyx_agent::load_session(id).map_err(|_| NO_CHAT.to_string())
}

/// The folder memory and skill commands act in: the one `/remember` writes
/// to in this chat. `/forget <topic>` refuses to fall back to the app's
/// folder when the chat's own is missing.
fn work_folder(op: &Op, cx: &Ctx) -> Result<PathBuf, String> {
    let attached = cx
        .conversation_id
        .map_or(Ok(None), |id| projects::chat::attached(cx.config_dir, id));
    let deletes = matches!(op, Op::Forget { topic: Some(_), .. });
    match attached {
        Ok(Some(Attached::Here(path))) => Ok(path),
        Ok(Some(Attached::Missing(path))) if deletes => Err(format!(
            "This chat's attached project folder is missing ({}). Reconnect it or detach it first.",
            path.display()
        )),
        Err(e) if deletes => Err(e),
        _ => Ok(crate::agent::workspace_for(cx.bound)),
    }
}

/// The desktop chat whose own project `/project` acts on.
pub fn project_chat<'a>(cx: &Ctx<'a>) -> Option<&'a str> {
    cx.conversation_id
        .filter(|id| cx.owned.is_none() && !id.trim().is_empty())
}

/// The chat's attached folder as the project list spells it, or `""`.
fn project_bound(config_dir: &Path, id: &str) -> Result<String, String> {
    let Some(Attached::Here(path) | Attached::Missing(path)) =
        projects::chat::attached(config_dir, id)?
    else {
        return Ok(String::new());
    };
    let plain = nyx_core::paths::plain_path(&path)
        .to_string_lossy()
        .into_owned();
    let home = std::env::var("HOME").ok();
    let row = projects::load(config_dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|n| n.kind == nyx_core::ProjectKind::Project)
        .find(|n| {
            projects::is_open(&n.path, &plain)
                || Path::new(&nyx_core::expand_project_root(&n.path, home.as_deref()))
                    .canonicalize()
                    .is_ok_and(|real| real == path)
        });
    Ok(row.map_or(plain, |n| n.path))
}

/// The skill `want` names: an exact name or trigger first, then the
/// hyphenated form of a name, preferring one this chat can run.
fn find_skill<'a>(rows: &'a [Row], want: &str, code_session: bool) -> Option<&'a Row> {
    let exact = rows.iter().find(|r| {
        r.name.eq_ignore_ascii_case(want)
            || r.trigger
                .trim()
                .trim_start_matches('/')
                .eq_ignore_ascii_case(want)
    });
    exact.or_else(|| {
        let slug = nyx_core::skill_dir_name(want);
        if slug.is_empty() {
            return None;
        }
        let named = || {
            rows.iter()
                .filter(|r| nyx_core::skill_dir_name(&r.name) == slug)
        };
        named()
            .find(|r| {
                r.on && if code_session {
                    r.source != crate::skills::Source::Chat
                } else {
                    !crate::slash::is_code_only_skill(r)
                }
            })
            .or_else(|| named().next())
    })
}

pub fn run(op: Op, cx: &Ctx) -> Result<Applied, String> {
    let work = work_folder(&op, cx)?;
    match op {
        Op::Rename(title) => {
            let id = chat(cx)?;
            saved(cx, id)?;
            history::rename(cx.config_dir, id, &title)?;
            notice(format!("Renamed to {}", title.trim()))
        }
        Op::Pin => {
            let id = chat(cx)?;
            let info = saved(cx, id)?;
            let pinned = history::toggle_pin(cx.config_dir, id)?;
            notice(format!(
                "{} {}",
                if pinned { "Pinned" } else { "Unpinned" },
                info.title
            ))
        }
        Op::Delete { yes } => {
            let id = chat(cx)?;
            let info = saved(cx, id)?;
            // Refused before the confirm, so Main never asks a question it can't honour.
            crate::chat_tabs::refuse_main(cx.config_dir, id)?;
            if !yes {
                return confirm(
                    format!(
                        "Delete {}? The chat and its files are removed for good.",
                        info.title
                    ),
                    "/delete yes",
                );
            }
            history::delete(cx.config_dir, id)?;
            Ok(Applied {
                effect: Effect::Deleted {
                    id: id.to_string(),
                    title: info.title,
                },
                workspace: None,
            })
        }
        Op::Sessions => match cx.owned {
            None => Ok(Applied {
                effect: Effect::Open { view: "history" },
                workspace: None,
            }),
            Some(owned) => {
                let rows: Vec<String> = history::list(cx.config_dir)
                    .into_iter()
                    .filter(|r| owned(&r.id))
                    .take(10)
                    .map(|r| format!("{}{}", if r.pinned { "📌 " } else { "" }, r.title))
                    .collect();
                notice(if rows.is_empty() {
                    "No saved chats from this browser yet.".to_string()
                } else {
                    rows.join("\n")
                })
            }
        },
        Op::Context => {
            let info = saved(cx, chat(cx)?)?;
            let pairs = nyx_agent::transcript_pairs(&info);
            let turns = nyx_core::visible_turn_count(&pairs);
            let (tokens, window) = info.context_fill(cx.config_dir);
            let small = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
            notice(format!(
                "{turns} {} · {tokens} tokens · {}%",
                if turns == 1 { "turn" } else { "turns" },
                nyx_core::context_percent(small(tokens), small(window))
            ))
        }
        Op::Usage => {
            let info = saved(cx, chat(cx)?)?;
            let u = &info.usage;
            let chat_line = nyx_agent::usage_label(
                u.input_tokens,
                u.output_tokens,
                u.reasoning_tokens,
                u.cost_in_usd_ticks,
                &info.meter,
            );
            let runs = nyx_core::run_metrics::read_runs(cx.config_dir);
            let report = nyx_core::run_metrics::accepted_cost_report(&runs, nyx_core::now_ms());
            let mut lines = Vec::new();
            if chat_line.is_empty() {
                lines.push("No usage recorded for this chat yet.".to_string());
            } else {
                lines.push(chat_line);
            }
            lines.extend(report.usage_lines());
            notice(lines.join("\n"))
        }
        Op::RewindNone => notice(REWIND_NA),
        Op::RewindList => {
            let id = chat(cx)?;
            let _config = ConfigGuard::set(cx.config_dir);
            notice(nyx_agent::format_steps(id))
        }
        Op::RewindStep(n) => {
            let id = chat(cx)?;
            let _config = ConfigGuard::set(cx.config_dir);
            notice(nyx_agent::restore_step(id, n)?)
        }
        Op::RewindFiles { yes } => {
            let id = chat(cx)?;
            let _config = ConfigGuard::set(cx.config_dir);
            let steps = nyx_agent::list_steps(id);
            // Newer steps that saved nothing can't be undone; say so. Steps
            // that changed nothing are passed over.
            let kept = nyx_agent::file_checkpoint::newest_changed_step(id)
                .and_then(|n| steps.iter().position(|s| s.step == n))
                .or_else(|| steps.iter().rposition(|s| !s.files.is_empty()));
            let newer = &steps[kept.map_or(0, |at| at + 1)..];
            let lost = newer
                .iter()
                .filter_map(|s| {
                    let gaps = s.partial.as_ref()?;
                    Some(format!(" Step {} can't be undone: {gaps}.", s.step))
                })
                .collect::<String>();
            let Some(last) = kept.map(|at| &steps[at]) else {
                return Err(if lost.is_empty() {
                    "No agent file checkpoints yet. Edit a file in this chat first.".into()
                } else {
                    lost.trim_start().to_string()
                });
            };
            if !yes {
                let partial = last
                    .partial
                    .as_ref()
                    .map(|gaps| {
                        format!(" This checkpoint is partial, so changes to these stay: {gaps}.")
                    })
                    .unwrap_or_default();
                return confirm(
                    format!(
                        "Put back {} as they were before step {}? Today's versions are saved first, so /rewind step can undo it.{partial}{lost}",
                        last.files.join(", "),
                        last.step
                    ),
                    "/rewind files yes",
                );
            }
            notice(nyx_agent::restore_step(id, last.step)? + &lost)
        }
        Op::Recall(query) => {
            let _config = ConfigGuard::set(cx.config_dir);
            notice(crate::memory::recall(&work, &query)?)
        }
        Op::Forget { topic, yes } => {
            let _config = ConfigGuard::set(cx.config_dir);
            let tail = topic
                .as_deref()
                .map(|t| format!(" {t}"))
                .unwrap_or_default();
            if !yes {
                return match crate::memory::forget_plan(&work, topic.as_deref())? {
                    crate::memory::Plan::Nothing(text) => notice(text),
                    crate::memory::Plan::Ask(prompt) => {
                        confirm(prompt, &format!("/forget --yes{tail}"))
                    }
                };
            }
            notice(crate::memory::forget(&work, topic.as_deref())?)
        }
        Op::MemoryPrune { yes } => {
            let _config = ConfigGuard::set(cx.config_dir);
            if !yes {
                return match crate::memory::prune_plan()? {
                    crate::memory::Plan::Nothing(text) => notice(text),
                    crate::memory::Plan::Ask(prompt) => confirm(prompt, "/memory prune yes"),
                };
            }
            notice(crate::memory::prune()?)
        }
        Op::MemoryDream => {
            let _config = ConfigGuard::set(cx.config_dir);
            notice(crate::memory::dream_report(cx.config_dir))
        }
        Op::Dream => {
            let _config = ConfigGuard::set(cx.config_dir);
            notice(crate::memory::dream_now(cx.config_dir)?)
        }
        Op::Learned(rest) => {
            let _config = ConfigGuard::set(cx.config_dir);
            notice(nyx_core::learn::view::run(&rest, nyx_core::now_ms()))
        }
        Op::Learn => {
            let _config = ConfigGuard::set(cx.config_dir);
            let id = cx.conversation_id.filter(|id| !id.is_empty());
            notice(crate::memory::reflect(cx.config_dir, id)?.status)
        }
        Op::LearnSkill(rest) => {
            let _config = ConfigGuard::set(cx.config_dir);
            let id = cx.conversation_id.filter(|id| !id.is_empty());
            Ok(Applied {
                effect: crate::learn_skill::run(
                    cx.config_dir,
                    &work,
                    cx.owned.is_none(),
                    id,
                    &rest,
                )?,
                workspace: None,
            })
        }
        Op::Skill(name) => {
            let _config = ConfigGuard::set(cx.config_dir);
            let home = nyx_core::user_home();
            let page = crate::skills::load(cx.config_dir, &work, home.as_deref());
            let want = name.trim().trim_start_matches('/');
            if !cx.code_session && nyx_agent::is_vstack_skill_name(want) {
                return Err(format!("/{want} is only available in Code."));
            }
            let row = find_skill(&page.rows, want, cx.code_session);
            match row {
                Some(r) if !cx.code_session && crate::slash::is_code_only_skill(r) => {
                    Err(format!("/{} is only available in Code.", r.name))
                }
                Some(r) if cx.code_session && r.source == crate::skills::Source::Chat => {
                    Err(format!("/{} is only available in Chat.", r.name))
                }
                Some(r) if r.removed => {
                    Err(format!("{} was removed. Restore it in Skills.", r.name))
                }
                Some(r) if r.on => Ok(Applied {
                    effect: Effect::Mode {
                        mode: "chat",
                        text: Some(nyx_core::skill_use_in_chat_prompt(&r.trigger, &r.name)),
                    },
                    workspace: None,
                }),
                Some(r) => Err(format!("{} is switched off. Turn it on in Skills.", r.name)),
                None => {
                    if let Some(bundle) = nyx_core::bundle_by_slug(cx.config_dir, want) {
                        if !cx.code_session && crate::slash::is_code_only_bundle(&bundle) {
                            return Err(format!("/{} is only available in Code.", bundle.slug()));
                        }
                        Ok(Applied {
                            effect: Effect::Mode {
                                mode: "chat",
                                text: Some(nyx_core::bundle_load_prompt(&bundle, "")),
                            },
                            workspace: None,
                        })
                    } else {
                        Err(format!("No skill {}", name.trim()))
                    }
                }
            }
        }
        Op::SkillBundle { slug, args } => {
            let _config = ConfigGuard::set(cx.config_dir);
            let want = slug.trim().trim_start_matches('/');
            if !cx.code_session && nyx_agent::is_vstack_skill_name(want) {
                return Err(format!("/{want} is only available in Code."));
            }
            // (1) skill bundle, (2) loaded skill (respect on), (3) Unknown command.
            if let Some(bundle) = nyx_core::bundle_by_slug(cx.config_dir, &slug) {
                if !cx.code_session && crate::slash::is_code_only_bundle(&bundle) {
                    return Err(format!("/{} is only available in Code.", bundle.slug()));
                }
                return Ok(Applied {
                    effect: Effect::Mode {
                        mode: "chat",
                        text: Some(nyx_core::bundle_load_prompt(&bundle, &args)),
                    },
                    workspace: None,
                });
            }
            let home = nyx_core::user_home();
            let page = crate::skills::load(cx.config_dir, &work, home.as_deref());
            let row = find_skill(&page.rows, want, cx.code_session);
            match row {
                Some(r) if !cx.code_session && crate::slash::is_code_only_skill(r) => {
                    Err(format!("/{} is only available in Code.", r.name))
                }
                Some(r) if cx.code_session && r.source == crate::skills::Source::Chat => {
                    Err(format!("/{} is only available in Chat.", r.name))
                }
                Some(r) if r.removed => {
                    Err(format!("{} was removed. Restore it in Skills.", r.name))
                }
                Some(r) if r.on => {
                    let slash = if r.trigger.trim().starts_with('/') {
                        r.trigger.trim().to_string()
                    } else {
                        crate::slash::skill_command(&r.name)
                    };
                    let mut prompt = nyx_core::skill_use_in_chat_prompt(&slash, &r.name);
                    let args = args.trim();
                    if !args.is_empty() {
                        prompt = format!("{prompt} {args}");
                    }
                    Ok(Applied {
                        effect: Effect::Mode {
                            mode: "chat",
                            text: Some(prompt),
                        },
                        workspace: None,
                    })
                }
                Some(r) => Err(format!("{} is switched off. Turn it on in Skills.", r.name)),
                None => Err(format!("Unknown command /{slug}. Type /help for the list.")),
            }
        }
        Op::SkillChanges => notice(crate::changes::report(
            cx.config_dir,
            ChangeKind::Skill,
            nyx_core::now_ms(),
        )),
        Op::ConnectionChanges => notice(crate::changes::report(
            cx.config_dir,
            ChangeKind::Connection,
            nyx_core::now_ms(),
        )),
        Op::AutomationChanges => notice(crate::changes::report(
            cx.config_dir,
            ChangeKind::Automation,
            nyx_core::now_ms(),
        )),
        Op::SkillUndo(name) => notice(crate::changes::undo(
            cx.config_dir,
            ChangeKind::Skill,
            &name,
            false,
        )?),
        Op::SkillRestore(name) => {
            notice(crate::changes::restore_skill(cx.config_dir, &name, false)?)
        }
        Op::Privacy => notice(privacy_text(cx.config_dir)),
        Op::Brief => notice(brief_text(cx.config_dir)),
        Op::Health => notice(health_text(cx.config_dir)),
        Op::Fix => Ok(Applied {
            effect: Effect::OpenNote {
                view: "settings",
                text: health_text(cx.config_dir),
            },
            workspace: None,
        }),
        Op::Goal(arg) => notice(goal(cx.config_dir, &arg)?),
        Op::Diagnose => notice(diagnose(cx.config_dir, cx.conversation_id)),
        Op::HostStatus | Op::Send(_) | Op::Bg(_) | Op::Consult(_) => {
            Err("That command runs the engine, so the app starts it.".into())
        }
        Op::Project(op) => {
            let bound = match project_chat(cx) {
                Some(id) => {
                    let own = project_bound(cx.config_dir, id)?;
                    // A relative path still starts from the folder in use.
                    if own.is_empty() && matches!(op, projects::Op::Bind(_)) {
                        cx.bound.to_string()
                    } else {
                        own
                    }
                }
                None => cx.bound.to_string(),
            };
            let done = projects::run(cx.config_dir, &bound, op)?;
            if let Some(prompt) = done.ask {
                return confirm(prompt, "/project delete yes");
            }
            Ok(Applied {
                effect: Effect::Notice { text: done.text },
                workspace: done.workspace,
            })
        }
    }
}

const APP_JSON_CAP: u64 = 4 * 1024 * 1024;

/// The pinned goal in `app.json` (`goalPin`), the cabin's own key.
pub fn goal_pin(config_dir: &Path) -> String {
    let path = config_dir.join("app.json");
    if !std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= APP_JSON_CAP) {
        return String::new();
    }
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|app| app.get("goalPin")?.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// The pinned goal as a chat's model reads it: one line, masked and capped
/// also when another writer saved it.
pub fn goal_for_chat(config_dir: &Path) -> String {
    let pin = goal_pin(config_dir);
    let line = pin.split_whitespace().collect::<Vec<_>>().join(" ");
    nyx_core::redact_secret_words(&line)
        .chars()
        .take(GOAL_PIN_MAX)
        .collect()
}

/// The most of a goal that is pinned: one line, not a page.
const GOAL_PIN_MAX: usize = 200;

/// Sets the pin, keeping every other key in `app.json` as it is, under the
/// lock the shell's other writers of that file take. A file that doesn't
/// parse is left alone; an empty one holds no settings yet.
fn set_goal_pin(config_dir: &Path, pin: &str) -> Result<(), String> {
    let path = config_dir.join("app.json");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > APP_JSON_CAP) {
        return Err("The settings file is too big to change here.".into());
    }
    // Nothing is lost with an empty file, and without one the pin starts a new file.
    if std::fs::read_to_string(&path).is_ok_and(|raw| raw.trim().is_empty()) {
        let _ = std::fs::remove_file(&path);
    }
    nyx_core::app_json::patch(config_dir, &[("goalPin", serde_json::json!(pin))]).map_err(|e| {
        match nyx_core::app_json::read(config_dir) {
            Err(_) => "The settings file can't be read, so it was left as it is.".to_string(),
            Ok(_) => e,
        }
    })
}

/// `/goal`: show, clear or pin. The cabin's words.
fn goal(config_dir: &Path, arg: &str) -> Result<String, String> {
    let arg = arg.trim();
    if arg.is_empty() || arg.eq_ignore_ascii_case("status") {
        let pin = goal_pin(config_dir);
        return Ok(if pin.is_empty() {
            "No goal pin".into()
        } else {
            format!("Goal: {pin}")
        });
    }
    if arg.eq_ignore_ascii_case("clear") {
        set_goal_pin(config_dir, "")?;
        return Ok("Goal cleared".into());
    }
    if nyx_core::redact_secret_words(arg) != arg {
        return Err("A goal can't hold a key or password, so nothing was pinned.".into());
    }
    let pin: String = arg.chars().take(GOAL_PIN_MAX).collect();
    let pin = pin.trim_end();
    set_goal_pin(config_dir, pin)?;
    Ok(format!("Goal: {pin}"))
}

/// `/diagnose`: the read-only checks of disk, services, logs and updates,
/// under the same consent gate the cabin uses. When "System state" is off
/// nothing runs and the answer says how to allow it.
fn diagnose(config_dir: &Path, session: Option<&str>) -> String {
    use nyx_agent::harness as hx;
    use nyx_agent::repair;
    let ledger = hx::ConsentLedger::load(config_dir);
    let ctx = repair::DiagnoseCtx {
        config_dir,
        session_id: session.unwrap_or("session"),
        ledger: &ledger,
        access: hx::AccessMode::Supervised,
        os: repair::Os::current(),
        has_bin: &repair::on_path,
        runner: &repair::run_spec,
        subject: None,
    };
    repair::report_text(&repair::diagnose(&ctx, &[]))
}

/// `/privacy`: the grants that are on and what left this computer in the
/// last week, by destination. No content: the ledger and the log hold none.
fn privacy_text(config_dir: &Path) -> String {
    use nyx_agent::harness as hx;
    let now = nyx_core::now_ms();
    let ledger = hx::ConsentLedger::load(config_dir);
    let mut out = vec![
        "/privacy — what leaves this computer".to_string(),
        String::new(),
        format!(
            "Allowed by default: {} (chats and memory in model prompts), and text the agent puts in connector calls, searches and web addresses, logged below. That text can include notes from your memory. Other AI providers and hub hand-offs need a grant. Offline only stops internet traffic.",
            nyx_core::DEFAULT_CONNECTOR_HOSTS.join(", ")
        ),
        String::new(),
        "Grants".to_string(),
    ];
    let mut any = false;
    for g in ledger.active() {
        any = true;
        let what = if g.destination.is_empty() {
            &g.source
        } else {
            &g.destination
        };
        out.push(format!(
            "- {what}: on since {}",
            nyx_core::pulse::ago_label(g.granted_at, now)
        ));
    }
    if !any {
        out.push("- None on. Every grant is off.".to_string());
    }
    out.push(String::new());
    out.push("Sent in the last 7 days (no content stored)".to_string());
    let read = hx::read_egress_report(config_dir);
    let hosts = crate::privacy::week_hosts(&read.lines, now);
    if read.locked.is_some() {
        out.push("- The off-device log is sealed and your keyring is locked.".to_string());
    } else if hosts.is_empty() {
        out.push("- Nothing logged yet.".to_string());
    }
    for h in hosts {
        out.push(format!(
            "- {} · {} {}",
            h.host,
            h.calls,
            if h.calls == 1 { "time" } else { "times" }
        ));
    }
    out.join("\n")
}

/// `/brief`: the newest weekly systems briefing the cabin saved.
fn brief_text(config_dir: &Path) -> String {
    #[derive(serde::Deserialize, Default)]
    struct Saved {
        #[serde(rename = "latestMd", alias = "latest_md")]
        latest_md: Option<String>,
    }
    std::fs::read_to_string(config_dir.join("systems_brief.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Saved>(&t).ok())
        .and_then(|s| s.latest_md)
        .filter(|md| !md.trim().is_empty())
        .unwrap_or_else(|| "No briefing yet.".into())
}

/// `/health`: failing automations and the last dream. The update line points
/// at Settings, since this app updates itself there.
fn health_text(config_dir: &Path) -> String {
    let automations = crate::automations::load(config_dir).unwrap_or_default();
    let failed: Vec<String> = automations
        .iter()
        .filter_map(|a| {
            nyx_core::automation_health_line(a).map(|line| format!("Automation {}: {line}", a.name))
        })
        .collect();
    let input = nyx_core::health::HealthInput {
        cabin_update: None,
        failed,
        checked: automations.len(),
        last_dream: nyx_core::amr::latest_dream(&config_dir.join("amr")),
    };
    nyx_core::health::health_block(&input).replace(
        "Updates: none pending.",
        "Updates: Settings → Updates checks for a new version.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slash::{self, Action};
    use nyx_agent::harness as hx;

    struct Home {
        config: std::path::PathBuf,
        ws: std::path::PathBuf,
        _guard: ConfigGuard,
    }

    fn home(name: &str) -> Home {
        let root = std::env::temp_dir().join(format!(
            "grokhub-shell-slash2-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (config, ws) = (root.join("cfg"), root.join("ws"));
        std::fs::create_dir_all(&config).expect("cfg");
        std::fs::create_dir_all(&ws).expect("ws");
        Home {
            _guard: ConfigGuard::set(&config),
            config,
            ws,
        }
    }

    fn go_in(h: &Home, line: &str, code_session: bool) -> Result<Effect, String> {
        let action = slash::parse(line, false)?;
        if !code_session {
            if let Some(word) = slash::command_word(line) {
                if slash::is_code_only_command(&word) {
                    return Err(format!("{word} is only available in Code."));
                }
            }
        }
        match action {
            Action::Op(op) => {
                let bound = h.ws.display().to_string();
                run(
                    op,
                    &Ctx {
                        config_dir: &h.config,
                        conversation_id: None,
                        bound: &bound,
                        owned: None,
                        code_session,
                    },
                )
                .map(|a| a.effect)
            }
            other => slash::apply(other, &h.ws),
        }
    }

    fn go(h: &Home, line: &str) -> Result<Effect, String> {
        go_in(h, line, false)
    }

    fn go_code(h: &Home, line: &str) -> Result<Effect, String> {
        go_in(h, line, true)
    }

    fn text(effect: Result<Effect, String>) -> String {
        match effect {
            Ok(Effect::Notice { text }) => text,
            other => panic!("not a notice: {other:?}"),
        }
    }

    #[test]
    fn rewind_files_passes_over_a_step_that_changed_nothing() {
        let h = home("rewind-noop");
        let id = "shell-rewind-noop";
        let file = h.ws.join("notes.txt");
        std::fs::write(&file, "before").expect("seed");
        nyx_agent::begin_step(id).expect("step");
        nyx_agent::before_write(&file).expect("copy");
        std::fs::write(&file, "after").expect("edit");
        nyx_agent::begin_step(id).expect("step");
        assert_eq!(nyx_agent::before_shell(&h.ws, "cargo test"), 1);
        let bound = h.ws.display().to_string();
        let cx = Ctx {
            config_dir: &h.config,
            conversation_id: Some(id),
            bound: &bound,
            owned: None,
            code_session: true,
        };
        let done = text(run(Op::RewindFiles { yes: true }, &cx).map(|a| a.effect));
        assert!(done.starts_with("Restored step 1 "), "{done}");
        assert_eq!(std::fs::read_to_string(&file).expect("read"), "before");
    }

    #[test]
    fn delete_on_main_is_refused_before_it_asks() {
        let h = home("main-delete");
        let main = crate::chat_tabs::ensure_main(&h.config, 0x5).expect("main");
        let bound = h.ws.display().to_string();
        for yes in [false, true] {
            let got = run(
                Op::Delete { yes },
                &Ctx {
                    config_dir: &h.config,
                    conversation_id: Some(&main),
                    bound: &bound,
                    owned: None,
                    code_session: false,
                },
            )
            .map(|a| a.effect);
            assert_eq!(got, Err(crate::chat_tabs::MAIN_FIXED.to_string()));
        }
        assert!(h
            .config
            .join("sessions")
            .join(format!("{main}.jsonl"))
            .is_file());
    }

    #[test]
    fn remember_then_recall_finds_the_line() {
        let h = home("recall");
        text(go(&h, "/remember the ferry leaves at nine"));
        let found = text(go(&h, "/recall ferry"));
        assert!(found.starts_with("Recalled for ferry\n- "), "{found}");
        assert!(found.contains("the ferry leaves at nine"), "{found}");
        assert_eq!(
            text(go(&h, "/recall zeppelin")),
            "Nothing in memory matches zeppelin."
        );
        assert_eq!(
            go(&h, "/recall"),
            Err("Type what to recall after /recall.".to_string())
        );
    }

    #[test]
    fn forget_asks_first_and_changes_nothing_without_a_yes() {
        let h = home("forget");
        crate::memory::add(&h.ws, "the harbor light is green", true).expect("add");
        crate::memory::add(&h.ws, "tea at four", true).expect("add");
        let file = nyx_agent::global_memory_path();

        let asked = go(&h, "/forget harbor").expect("asks");
        let Effect::Confirm { prompt, yes } = asked else {
            panic!("expected a question");
        };
        assert!(prompt.starts_with("Forget harbor? These go:\n"), "{prompt}");
        assert!(
            prompt.contains("MEMORY.md: the harbor light is green"),
            "{prompt}"
        );
        assert!(!prompt.contains("tea at four"), "{prompt}");
        assert_eq!(yes, "/forget --yes harbor");
        let kept = std::fs::read_to_string(&file).expect("read");
        assert!(kept.contains("the harbor light is green"), "{kept}");

        let done = text(go(&h, &yes));
        assert!(done.starts_with("Forgot harbor"), "{done}");
        let after = std::fs::read_to_string(&file).expect("read");
        assert!(!after.contains("harbor"), "{after}");
        assert!(after.contains("tea at four"), "{after}");
        assert_eq!(
            text(go(&h, "/forget harbor")),
            "Nothing in memory mentions harbor."
        );
    }

    #[test]
    fn a_bare_forget_empties_memory_md_only_after_a_yes() {
        let h = home("forget-all");
        crate::memory::add(&h.ws, "one", true).expect("add");
        crate::memory::add(&h.ws, "two", true).expect("add");
        let asked = go(&h, "/forget").expect("asks");
        assert_eq!(
            asked,
            Effect::Confirm {
                prompt: "Empty MEMORY.md? All 2 lines go. Learned lines stay; /forget <topic> removes those.".into(),
                yes: "/forget --yes".into(),
            }
        );
        assert_eq!(text(go(&h, "/forget --yes")), "Forgot MEMORY.md");
        assert_eq!(
            std::fs::read_to_string(nyx_agent::global_memory_path()).expect("read"),
            ""
        );
        assert_eq!(text(go(&h, "/forget")), "MEMORY.md is already empty.");
    }

    #[test]
    fn forget_finds_and_removes_what_remember_saved_in_the_project() {
        let h = home("forget-project");
        assert_eq!(
            text(go(&h, "/remember the ferry leaves at nine")),
            "Remembered in workspace MEMORY.md"
        );
        crate::memory::add(&h.ws, "tea at four", false).expect("add");
        let file = nyx_agent::workspace_memory_path(&h.ws);

        assert_eq!(
            go(&h, "/forget ferry"),
            Ok(Effect::Confirm {
                prompt: "Forget ferry? These go:\n- project MEMORY.md: the ferry leaves at nine"
                    .into(),
                yes: "/forget --yes ferry".into(),
            })
        );
        assert_eq!(
            std::fs::read_to_string(&file).expect("read"),
            "the ferry leaves at nine\ntea at four\n"
        );

        assert_eq!(
            text(go(&h, "/forget --yes ferry")),
            "Forgot ferry: 0 notes in the memory repo, 1 line in the project MEMORY.md"
        );
        assert_eq!(
            std::fs::read_to_string(&file).expect("read"),
            "tea at four\n"
        );
        assert_eq!(
            text(go(&h, "/recall ferry")),
            "Nothing in memory matches ferry."
        );
        assert_eq!(
            text(go(&h, "/forget ferry")),
            "Nothing in memory mentions ferry."
        );
    }

    #[test]
    fn a_bare_forget_says_the_project_notes_stay_and_leaves_them() {
        let h = home("forget-all-project");
        crate::memory::add(&h.ws, "one", true).expect("add");
        crate::memory::add(&h.ws, "the ferry leaves at nine", false).expect("add");
        crate::memory::add(&h.ws, "tea at four", false).expect("add");
        let file = nyx_agent::workspace_memory_path(&h.ws);
        assert_eq!(
            go(&h, "/forget"),
            Ok(Effect::Confirm {
                prompt: "Empty MEMORY.md? All 1 line go. Learned lines stay; /forget <topic> removes those. The project MEMORY.md (2 lines) stays too.".into(),
                yes: "/forget --yes".into(),
            })
        );
        assert_eq!(text(go(&h, "/forget --yes")), "Forgot MEMORY.md");
        assert_eq!(
            std::fs::read_to_string(&file).expect("read"),
            "the ferry leaves at nine\ntea at four\n"
        );
        assert_eq!(
            text(go(&h, "/forget")),
            "MEMORY.md is already empty. The project MEMORY.md (2 lines) stays; /forget <topic> removes lines from it."
        );
    }

    #[test]
    fn forget_previews_a_learned_note_and_leaves_no_copy_behind() {
        let h = home("forget-learned");
        let store = nyx_agent::amr_store();
        store.init().expect("init");
        nyx_core::amr::add_fact(
            &store,
            "likes jazz",
            nyx_core::amr::PersonalGroup::Likes,
            nyx_core::now_ms(),
        )
        .expect("fact");
        assert_eq!(
            go(&h, "/forget jazz"),
            Ok(Effect::Confirm {
                prompt: "Forget jazz? These go:\n- learned: likes jazz".into(),
                yes: "/forget --yes jazz".into(),
            })
        );
        let left: Vec<String> = std::fs::read_dir(&h.config)
            .expect("config")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains("trial"))
            .collect();
        assert_eq!(left, Vec::<String>::new());
        // The preview ran on the copy: the note is still there to forget.
        assert_eq!(
            text(go(&h, "/forget --yes jazz")),
            "Forgot jazz: 1 note in the memory repo"
        );
    }

    #[test]
    fn prune_with_nothing_old_says_what_it_kept() {
        let h = home("prune");
        assert_eq!(
            text(go(&h, "/memory prune")),
            "Memory retention: retired 0 unsure notes not updated in 90 days, kept 0."
        );
        assert_eq!(
            text(go(&h, "/memory prune yes")),
            "Memory retention: retired 0 unsure notes not updated in 90 days, kept 0."
        );
    }

    #[test]
    fn prune_asks_with_the_notes_it_would_retire_and_keeps_them_until_yes() {
        let h = home("prune-old");
        let store = nyx_agent::amr_store();
        store.init().expect("init");
        let old = nyx_core::now_ms() - 200 * 86_400_000;
        let id = nyx_core::amr::add_fact(
            &store,
            "maybe likes jazz",
            nyx_core::amr::PersonalGroup::Likes,
            old,
        )
        .expect("fact");
        let _ = id;
        let before = nyx_core::amr::memory_rows(&store).0.len();
        match go(&h, "/memory prune").expect("plan") {
            Effect::Confirm { prompt, yes } => {
                assert!(prompt.starts_with("Retire "), "{prompt}");
                assert_eq!(yes, "/memory prune yes");
            }
            Effect::Notice { text } => {
                // A fact the user wrote is sure, so retention keeps it.
                assert!(text.contains("retired 0"), "{text}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(nyx_core::amr::memory_rows(&store).0.len(), before);
    }

    #[test]
    fn memory_dream_reads_the_newest_report_or_says_none() {
        let h = home("dream");
        assert!(
            text(go(&h, "/memory dream")).starts_with("No dream yet. "),
            "none yet"
        );
        let report = text(go(&h, "/dream"));
        assert!(report.starts_with("Memory dream "), "{report}");
        assert!(!text(go(&h, "/memory dream")).starts_with("No dream yet"));
    }

    #[test]
    fn the_ledger_reports_read_from_the_config_folder() {
        let h = home("ledger");
        assert!(text(go(&h, "/skills changes")).contains("- Nothing yet. When "));
        assert!(text(go(&h, "/connections changes")).starts_with("/connections changes — what "));
        assert!(text(go(&h, "/automations changes")).starts_with("/automations changes — what "));
        assert_eq!(
            go(&h, "/skills undo ghost"),
            Err("No change to undo on ghost".to_string())
        );
    }

    #[test]
    fn brief_and_health_and_privacy_answer_on_a_fresh_profile() {
        let h = home("misc");
        assert_eq!(text(go(&h, "/brief")), "No briefing yet.");
        let health = text(go(&h, "/health"));
        assert!(health.starts_with("Health\n\nUpdates: "), "{health}");
        assert!(health.contains("Services: all 0 ok."), "{health}");
        let privacy = text(go(&h, "/privacy"));
        assert!(
            privacy.starts_with("/privacy — what leaves this computer"),
            "{privacy}"
        );
        assert_eq!(
            privacy.lines().nth(2),
            Some("Allowed by default: grok.com, x.ai, api.x.ai (chats and memory in model prompts), and text the agent puts in connector calls, searches and web addresses, logged below. That text can include notes from your memory. Other AI providers and hub hand-offs need a grant. Offline only stops internet traffic.")
        );
        assert!(
            privacy.contains("- None on. Every grant is off."),
            "{privacy}"
        );
        std::fs::write(
            h.config.join("systems_brief.json"),
            "{\"latest_md\":\"Week in review\"}",
        )
        .expect("write");
        assert_eq!(text(go(&h, "/brief")), "Week in review");
    }

    #[test]
    fn a_skill_runs_by_name_and_an_unknown_one_errors() {
        let h = home("skill");
        let folder = h.config.join("skills").join("tidy-desk");
        std::fs::create_dir_all(&folder).expect("dir");
        std::fs::write(
            folder.join("SKILL.md"),
            "---\nname: tidy-desk\ndescription: Clean the desk\n---\n\n# tidy-desk\n\n## Steps\nwipe it\n",
        )
        .expect("skill");
        match go(&h, "/skill tidy-desk") {
            Ok(Effect::Mode { mode, text }) => {
                assert_eq!(mode, "chat");
                assert!(text.is_some_and(|t| t.contains("tidy-desk")));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(go(&h, "/skill nope"), Err("No skill nope".to_string()));
    }

    #[test]
    fn backend_dev_bundle_loads_in_code_and_is_refused_in_chat() {
        let h = home("backend-dev-bundle");
        assert_eq!(
            go(&h, "/backend-dev refactor the auth middleware"),
            Err("/backend-dev is only available in Code.".to_string())
        );
        match go_code(&h, "/backend-dev refactor the auth middleware") {
            Ok(Effect::Mode { mode, text }) => {
                assert_eq!(mode, "chat");
                let body = text.expect("bundle prompt");
                assert!(body.contains("1. tdd"), "{body}");
                assert!(body.contains("2. land-it"), "{body}");
                assert!(body.contains("3. follow-through"), "{body}");
                assert!(
                    body.contains("User request: refactor the auth middleware"),
                    "{body}"
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn vstack_and_builtin_coding_skills_are_gated_to_code_only() {
        let h = home("slash-skill-slug");
        // Chat cannot invoke /vstack, /vstack-help, /qa-walkthrough, /arena, or /skill viper-mode.
        assert_eq!(
            go(&h, "/vstack"),
            Err("/vstack is only available in Code.".to_string())
        );
        assert_eq!(
            go(&h, "/vstack-help"),
            Err("/vstack-help is only available in Code.".to_string())
        );
        assert_eq!(
            go(&h, "/qa-walkthrough"),
            Err("/qa-walkthrough is only available in Code.".to_string())
        );
        assert_eq!(
            go(&h, "/arena"),
            Err("/arena is only available in Code.".to_string())
        );
        assert_eq!(
            go(&h, "/skill viper-mode"),
            Err("/viper-mode is only available in Code.".to_string())
        );
        assert_eq!(
            go(&h, "/skill vstack"),
            Err("/vstack is only available in Code.".to_string())
        );

        // Code can invoke /vstack, /qa-walkthrough (with args), and /arena.
        match go_code(&h, "/vstack how do I pick a playbook") {
            Ok(Effect::Mode { mode, text }) => {
                assert_eq!(mode, "chat");
                let body = text.expect("vstack prompt");
                assert!(body.contains("vstack-help"), "{body}");
                assert!(body.contains("how do I pick a playbook"), "{body}");
            }
            other => panic!("{other:?}"),
        }
        match go_code(&h, "/qa-walkthrough") {
            Ok(Effect::Mode { mode, text }) => {
                assert_eq!(mode, "chat");
                let body = text.expect("skill prompt");
                assert!(
                    body.contains("qa-walkthrough"),
                    "expected qa-walkthrough in {body}"
                );
            }
            other => panic!("{other:?}"),
        }
        match go_code(&h, "/qa-walkthrough check project chat") {
            Ok(Effect::Mode { mode, text }) => {
                assert_eq!(mode, "chat");
                let body = text.expect("skill prompt");
                assert!(
                    body.contains("check project chat"),
                    "args must be preserved: {body}"
                );
            }
            other => panic!("{other:?}"),
        }
        match go_code(&h, "/arena") {
            Ok(Effect::Mode { mode, text }) => {
                assert_eq!(mode, "chat");
                let body = text.expect("skill prompt");
                assert!(body.contains("arena"), "expected arena in {body}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            go(&h, "/hepl"),
            Err("Unknown command /hepl. Type /help for the list.".into())
        );
        assert_eq!(
            go(&h, "/not-a-real-skill"),
            Err("Unknown command /not-a-real-skill. Type /help for the list.".into())
        );
    }

    #[test]
    fn chat_skills_run_in_chat_are_refused_in_code_and_a_removed_one_says_so() {
        let h = home("slash-chat-skill");
        match go(&h, "/summarize the meeting notes") {
            Ok(Effect::Mode { mode, text }) => {
                assert_eq!(mode, "chat");
                let body = text.expect("skill prompt");
                assert!(body.contains("the meeting notes"), "{body}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            go_code(&h, "/summarize"),
            Err("/summarize is only available in Chat.".to_string())
        );
        crate::skills::remove_chat(&h.config, &h.ws, None, "summarize").expect("remove");
        assert_eq!(
            go(&h, "/summarize"),
            Err("summarize was removed. Restore it in Skills.".to_string())
        );
        crate::skills::restore_chat(&h.config, &h.ws, None, "summarize").expect("restore");
        assert!(go(&h, "/summarize").is_ok());
    }

    #[test]
    fn goal_pins_shows_and_clears_and_keeps_the_other_settings() {
        let h = home("goal");
        std::fs::write(h.config.join("app.json"), r#"{"weeklySpendCapUsd": 20}"#).expect("seed");
        assert_eq!(text(go(&h, "/goal")), "No goal pin");
        assert_eq!(
            text(go(&h, "/goal ship the harbor")),
            "Goal: ship the harbor"
        );
        assert_eq!(goal_pin(&h.config), "ship the harbor");
        assert_eq!(text(go(&h, "/goal status")), "Goal: ship the harbor");
        let app: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(h.config.join("app.json")).expect("read"),
        )
        .expect("json");
        assert_eq!(app["weeklySpendCapUsd"], 20);
        assert_eq!(app["goalPin"], "ship the harbor");
        assert_eq!(text(go(&h, "/goal clear")), "Goal cleared");
        assert_eq!(text(go(&h, "/goal")), "No goal pin");
    }

    #[test]
    fn goal_pins_in_a_settings_file_that_is_empty() {
        for (name, empty) in [("goalempty", ""), ("goalblank", " \n\t\n")] {
            let h = home(name);
            std::fs::write(h.config.join("app.json"), empty).expect("seed");
            assert_eq!(text(go(&h, "/goal ship it")), "Goal: ship it", "{empty:?}");
            let app: serde_json::Value = serde_json::from_str(
                &std::fs::read_to_string(h.config.join("app.json")).expect("read"),
            )
            .expect("json");
            assert_eq!(app, serde_json::json!({"goalPin": "ship it"}), "{empty:?}");
            assert_eq!(text(go(&h, "/goal")), "Goal: ship it", "{empty:?}");
            let _ = std::fs::remove_dir_all(h.config.parent().expect("root"));
        }
    }

    #[test]
    fn a_settings_file_that_does_not_parse_is_left_alone_by_goal() {
        let h = home("goalbad");
        std::fs::write(h.config.join("app.json"), "{not json").expect("seed");
        assert_eq!(
            go(&h, "/goal ship it"),
            Err("The settings file can't be read, so it was left as it is.".into())
        );
        assert_eq!(
            std::fs::read_to_string(h.config.join("app.json")).expect("read"),
            "{not json"
        );
    }

    #[test]
    fn goal_and_another_settings_writer_never_lose_each_others_change() {
        let h = home("goalrace");
        let dir = h.config.as_path();
        std::fs::write(dir.join("app.json"), r#"{"weeklySpendCapUsd": 20}"#).expect("seed");
        // Each round both writers start together and write once. A writer
        // that read before the other wrote and saved after it would put the
        // other's key back to the round before.
        let saved = || {
            let app = nyx_core::app_json::read(dir).expect("app.json parses");
            (
                app.get("goalPin")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                app.get("focusStep").and_then(serde_json::Value::as_i64),
                app.get("weeklySpendCapUsd")
                    .and_then(serde_json::Value::as_i64),
            )
        };
        let mut lost = Vec::new();
        for round in 0..300_i64 {
            let go = std::sync::Barrier::new(2);
            std::thread::scope(|s| {
                s.spawn(|| {
                    go.wait();
                    goal(dir, &format!("goal {round}")).expect("pin");
                });
                s.spawn(|| {
                    go.wait();
                    nyx_core::app_json::patch(dir, &[("focusStep", serde_json::json!(round))])
                        .expect("patch");
                });
            });
            if saved() != (Some(format!("goal {round}")), Some(round), Some(20)) {
                lost.push(round);
            }
        }
        assert_eq!(lost, Vec::<i64>::new(), "rounds where a change was lost");
        assert_eq!(saved(), (Some("goal 299".to_string()), Some(299), Some(20)));
        let _ = std::fs::remove_dir_all(dir.parent().expect("root"));
    }

    #[test]
    fn a_long_goal_is_clipped_and_one_holding_a_key_is_not_pinned() {
        let h = home("goalclip");
        let long = "x".repeat(5_000);
        let clipped = "x".repeat(200);
        assert_eq!(
            text(go(&h, &format!("/goal {long}"))),
            format!("Goal: {clipped}")
        );
        assert_eq!(goal_pin(&h.config), clipped);

        let key = concat!("sk-", "abcdefghijklmnopqrstuv");
        assert_eq!(
            go(&h, &format!("/goal deploy with {key}")),
            Err("A goal can't hold a key or password, so nothing was pinned.".to_string())
        );
        assert_eq!(goal_pin(&h.config), clipped, "the pin before it stays");
        // A word that only looks like a key prefix is a goal like any other.
        assert_eq!(
            text(go(&h, "/goal ship the risk-management-process")),
            "Goal: ship the risk-management-process"
        );
        let _ = std::fs::remove_dir_all(h.config.parent().expect("root"));
    }

    #[test]
    fn learn_with_no_saved_chat_says_there_is_nothing_to_read() {
        let h = home("learn");
        let none = "Reflect: no saved chats to read yet";
        assert_eq!(text(go(&h, "/learn")), none);
        assert_eq!(text(go(&h, "/learn reflect")), none);
        assert_eq!(text(go(&h, "/reflect")), none);
    }

    #[test]
    fn learn_folder_asks_to_save_then_writes_through_scanner() {
        let h = home("learn-skill");
        let docs = h.ws.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(
            docs.join("setup.md"),
            "# Setup\n\n1. Open Connectors\n2. Paste the config\n3. Save and restart chat\n",
        )
        .unwrap();
        let asked = go(&h, "/learn docs").expect("confirm");
        let Effect::Confirm { prompt, yes } = asked else {
            panic!("expected confirm, got {asked:?}");
        };
        assert!(prompt.contains("Save these steps as the skill"), "{prompt}");
        assert!(yes.starts_with("/learn --save "), "{yes}");
        assert!(
            !h.config.join("skills").exists()
                || std::fs::read_dir(h.config.join("skills"))
                    .map(|d| d.count() == 0)
                    .unwrap_or(true),
            "nothing saved before yes"
        );
        let saved = text(go(&h, &yes));
        assert!(saved.starts_with("Saved the skill /"), "{saved}");
        let skill = h.config.join("skills/docs/SKILL.md");
        assert!(skill.is_file(), "{}", skill.display());
        let body = std::fs::read_to_string(&skill).unwrap();
        assert!(body.contains("origin: learn-folder"), "{body}");
        assert!(body.contains("## Steps"), "{body}");
        assert!(body.contains("Open Connectors"), "{body}");
        let _ = std::fs::remove_dir_all(h.config.parent().expect("root"));
    }

    #[test]
    fn learn_path_outside_workspace_is_refused_for_a_browser() {
        let h = home("learn-escape");
        let bound = h.ws.display().to_string();
        let owned = |_: &str| true;
        let err = run(
            Op::LearnSkill("/etc".into()),
            &Ctx {
                config_dir: &h.config,
                conversation_id: None,
                bound: &bound,
                owned: Some(&owned),
                code_session: false,
            },
        )
        .expect_err("escape");
        assert!(
            err.to_ascii_lowercase().contains("workspace")
                || err.to_ascii_lowercase().contains("escape"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(h.config.parent().expect("root"));
    }

    #[test]
    fn learn_reads_a_path_outside_the_workspace_typed_on_this_computer() {
        let h = home("learn-outside");
        let root = h.config.parent().expect("root").to_path_buf();
        let file = root.join("harbor.md");
        std::fs::write(
            &file,
            "# Harbor\n\n1. Open the tide table\n2. Mark the low water\n3. Save the chart\n",
        )
        .unwrap();
        let full = file.display().to_string();
        for typed in [full.clone(), format!("\"{full}\""), "../harbor.md".into()] {
            let asked = go(&h, &format!("/learn {typed}")).expect("confirm");
            let Effect::Confirm { prompt, .. } = asked else {
                panic!("expected confirm, got {asked:?}");
            };
            assert!(prompt.contains("Mark the low water"), "{typed}: {prompt}");
        }
        let missing = go(&h, "/learn ../nowhere.md").expect_err("missing");
        assert!(missing.starts_with("Can't read "), "{missing}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn context_counts_the_live_chat_against_the_routed_models_window() {
        use nyx_agent::{ContentPart, InputItem, Usage};
        use nyx_core::model_registry::{store::save_registry, ModelMeta, ModelRecord, Registry};
        let h = home("context");
        let model = "openrouter/vendor/small";
        let mut registry = Registry::default();
        registry.models.insert(
            model.into(),
            ModelRecord {
                meta: ModelMeta {
                    id: model.into(),
                    context_length: Some(20_000),
                    ..ModelMeta::default()
                },
                ..ModelRecord::default()
            },
        );
        save_registry(&h.config, &registry).expect("registry");
        let say = |role: &str, text: String| InputItem::Message {
            role: role.into(),
            content: vec![ContentPart::InputText(text)],
        };
        let id = "shell-context-live";
        let usage = Usage::default();
        // 40,000 bytes with the role names: 10,000 tokens.
        let items = [
            say("user", "a".repeat(19_996)),
            say("assistant", "b".repeat(19_991)),
        ];
        nyx_agent::record_turn(id, "/work", "grok-4.7", &items, &usage, "", "ask").unwrap();
        nyx_agent::append_turn_route(id, "m-1", model, "openrouter/chat", None, None).unwrap();
        let bound = h.ws.display().to_string();
        let cx = Ctx {
            config_dir: &h.config,
            conversation_id: Some(id),
            bound: &bound,
            owned: None,
            code_session: false,
        };
        let context = || text(run(Op::Context, &cx).map(|a| a.effect));
        assert_eq!(context(), "1 turn · 10000 tokens · 50%");
        let kept = [
            say("user", "c".repeat(3_996)),
            say("assistant", "d".repeat(3_991)),
        ];
        nyx_agent::record_compaction(id, "/work", "grok-4.7", &kept, &usage, "").unwrap();
        let after = context();
        assert!(after.ends_with(" · 2000 tokens · 10%"), "{after}");
        let _ = std::fs::remove_dir_all(h.config.parent().expect("root"));
    }

    #[test]
    fn diagnose_asks_first_when_system_state_is_turned_off_and_runs_nothing() {
        let h = home("diag");
        hx::use_key_store_for(&h.config, std::sync::Arc::new(hx::MemoryKeyStore::new()));
        let grant = hx::grant_scope(
            &h.config,
            &hx::Scope::SystemState,
            None,
            hx::UserClick::from_click(),
        )
        .unwrap();
        assert_eq!(hx::revoke_grant(&h.config, &grant.id), Ok(true));
        assert_eq!(text(go(&h, "/diagnose")), nyx_agent::repair::SCOPE_ASK);
    }

    #[test]
    fn fix_opens_settings_with_the_health_lines() {
        let h = home("fix");
        match go(&h, "/fix") {
            Ok(Effect::OpenNote { view, text }) => {
                assert_eq!(view, "settings");
                assert!(text.contains("Updates: Settings → Updates"), "{text}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_skill_with_a_multi_word_name_runs_from_the_menu() {
        let h = home("skill-words");
        crate::skills::create(&h.config, &h.ws, None, "Clip trimmer", "Trim video clips")
            .expect("skill");
        let hits = slash::hits_with(
            "/cli",
            false,
            Some(slash::HitsCtx {
                config_dir: &h.config,
                workspace: &h.ws,
                home: None,
                code_session: false,
            }),
        );
        let cmds: Vec<&str> = hits.iter().map(|hit| hit.cmd.as_str()).collect();
        assert_eq!(cmds, ["/clip-trimmer"]);
        let turn = |text: &str| {
            Ok(Effect::Mode {
                mode: "chat",
                text: Some(text.to_string()),
            })
        };
        assert_eq!(go(&h, &hits[0].insert), turn("/clip-trimmer"));
        assert_eq!(
            go(&h, "/clip-trimmer the intro"),
            turn("/clip-trimmer the intro")
        );
        assert_eq!(
            go(&h, "/skill clip-trimmer"),
            turn("Follow skill Clip trimmer")
        );
    }

    #[test]
    fn brief_shows_what_the_digest_writer_saved() {
        let h = home("brief-writer");
        crate::journal::add(&h.config, "Should the ferry leave earlier?").expect("question");
        let mut radar = nyx_core::release_radar::load(&h.config);
        radar.on = false;
        nyx_core::release_radar::save(&h.config, &radar).expect("radar off");
        // Sunday 2026-11-15 12:00 on this computer's clock.
        let offset = i64::from(crate::scheduler::os_offset()) * 60_000;
        let sunday_noon = (1_794_744_000_000_i64 - offset) as u64;
        crate::pulse_digests::run_due(&h.config, sunday_noon);
        let shown = text(go(&h, "/brief"));
        assert!(
            shown.starts_with("# Weekly systems briefing\n\nWeek of 2026-11-15."),
            "{shown}"
        );
        assert!(shown.contains("Should the ferry leave earlier?"), "{shown}");
    }
}
