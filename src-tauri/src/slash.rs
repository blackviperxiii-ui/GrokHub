//! The composer's slash commands. Typing `/` lists what the shell can run;
//! the cabin's other commands show greyed with where they live. A slash line
//! never reaches the model: it runs here and comes back as an effect the
//! chat applies (a new chat, a mode, a view, or a short notice).

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Config + workspace the composer's `/` list needs to show loaded skills.
#[derive(Clone, Copy)]
pub struct HitsCtx<'a> {
    pub config_dir: &'a Path,
    pub workspace: &'a Path,
    pub home: Option<&'a Path>,
    /// True only for Code sessions; normal Chat hides vstack / coding skills & commands.
    pub code_session: bool,
}

/// Greyed rows from the full command list carry this reason: the app has
/// no handler for them.
pub const NOT_IN_APP: &str = "Not in this app";
/// A row the paired browser can't run.
pub const ON_YOUR_COMPUTER: &str = "On your computer";
/// A project-action slash command when no git project is attached.
pub const ATTACH_PROJECT_FIRST: &str = "Attach a git project to this chat first.";

/// One command the shell runs.
pub struct ShellCmd {
    pub cmd: &'static str,
    pub hint: &'static str,
    /// What Tab or a click puts in the composer.
    pub insert: &'static str,
    /// Picking it runs it at once (it takes no text).
    pub run_on_pick: bool,
    /// Only the window on this computer can run it.
    pub desktop_only: bool,
    /// Only project chats can see and run this command.
    pub code_only: bool,
    /// Project chat action card command (`/changes`, `/diff`, `/review`, `/test`, `/ship`, `/commit`):
    /// visible everywhere, disabled with [`ATTACH_PROJECT_FIRST`] when no project is attached.
    pub project_action: bool,
}

const fn row(cmd: &'static str, hint: &'static str, insert: &'static str) -> ShellCmd {
    ShellCmd {
        cmd,
        hint,
        insert,
        run_on_pick: insert.len() == cmd.len(),
        desktop_only: false,
        code_only: false,
        project_action: false,
    }
}

pub const SHELL_SLASH: &[ShellCmd] = &[
    row("/help", "Show these commands", "/help"),
    row("/new", "New chat", "/new"),
    row("/clear", "Clear this chat", "/clear"),
    row("/chat", "Just answer the next message", "/chat"),
    row("/plan", "Answer the next message like any other", "/plan"),
    row("/btw", "Ask on the side while a reply runs", "/btw"),
    row("/remember", "Save a memory note…", "/remember "),
    ShellCmd {
        desktop_only: true,
        ..row("/settings", "Open Settings", "/settings")
    },
    row("/memory", "Open Memory", "/memory"),
    row("/automations", "Open Automations", "/automations"),
    row("/connectors", "Open Connectors", "/connectors"),
    ShellCmd {
        desktop_only: true,
        ..row("/import", "Add an OpenClaw workspace for review", "/import")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/rename", "Rename this chat…", "/rename ")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/pin", "Pin or unpin this chat", "/pin")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/delete", "Delete this chat (asks first)", "/delete")
    },
    row("/sessions", "Past chats", "/sessions"),
    ShellCmd {
        desktop_only: true,
        ..row(
            "/record",
            "Record my screen for up to 2 minutes, then get a report (say what's wrong)",
            "/record ",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/audiocheck",
            "Check my audio: devices, levels, clipping, crackle",
            "/audiocheck",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row("/retry", "Ask the last message again", "/retry")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/undo", "Undo the reply in progress", "/undo")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/stop", "Stop the reply in progress", "/stop")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/compact", "Summarize older turns to free room", "/compact")
    },
    row("/context", "How full this chat's context is", "/context"),
    row(
        "/usage",
        "Tokens and cost in this chat, plus cost per accepted result",
        "/usage",
    ),
    ShellCmd {
        desktop_only: true,
        ..row("/rewind", "Look back at the agent's file edits", "/rewind")
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/rewind files",
            "Put the last edited files back (asks first)",
            "/rewind files",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/rewind step",
            "List edit steps, or restore one",
            "/rewind step",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row("/project", "Show the bound project", "/project")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/project new", "Make a project…", "/project new ")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/project bind", "Work in a folder…", "/project bind ")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/project clear", "Unbind the project", "/project clear")
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/project rename",
            "Rename the bound project…",
            "/project rename ",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row("/project move", "Move it into a folder…", "/project move ")
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/project folder",
            "Make a project folder…",
            "/project folder ",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/project delete",
            "Remove the bound project (asks first)",
            "/project delete",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row("/export", "Save this chat to your Chats folder", "/export")
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/export html",
            "Save this chat as a web page",
            "/export html",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row("/export json", "Save this chat as JSON", "/export json")
    },
    row("/recall", "Search chats and memory…", "/recall "),
    ShellCmd {
        desktop_only: true,
        ..row("/forget", "Remove a memory topic (asks first)…", "/forget ")
    },
    row("/memory note", "Save a memory note…", "/memory note "),
    ShellCmd {
        desktop_only: true,
        ..row(
            "/memory prune",
            "Retire stale learned notes (asks first)",
            "/memory prune",
        )
    },
    row(
        "/memory dream",
        "Show the latest memory dream",
        "/memory dream",
    ),
    ShellCmd {
        desktop_only: true,
        ..row("/dream", "Dream over your memory now", "/dream")
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/learned",
            "What the app learned, and how sure it is",
            "/learned",
        )
    },
    row("/skill", "Run a skill…", "/skill "),
    ShellCmd {
        code_only: true,
        ..row(
            "/vstack",
            "Guide to vstack coding skills and playbooks",
            "/vstack ",
        )
    },
    ShellCmd {
        code_only: true,
        ..row(
            "/backend-dev",
            "Load tdd, land-it, and follow-through together",
            "/backend-dev ",
        )
    },
    row("/skills", "Open Skills", "/skills"),
    row(
        "/skills changes",
        "What the app changed in your skills",
        "/skills changes",
    ),
    ShellCmd {
        desktop_only: true,
        ..row(
            "/skills undo",
            "Undo the newest change to a skill…",
            "/skills undo ",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/skills restore",
            "Bring back a removed skill…",
            "/skills restore ",
        )
    },
    row(
        "/connections changes",
        "What the app changed in your connections",
        "/connections changes",
    ),
    row(
        "/automations changes",
        "What the app changed in your automations",
        "/automations changes",
    ),
    row(
        "/privacy",
        "What left this computer, and your grants",
        "/privacy",
    ),
    row("/brief", "The latest weekly systems briefing", "/brief"),
    row(
        "/health",
        "Updates, failed services and the last dream",
        "/health",
    ),
    ShellCmd {
        desktop_only: true,
        ..row("/send", "Run a task on its own, read only…", "/send ")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/bg", "Run a task in the background, or list them…", "/bg ")
    },
    row("/loop", "Schedule a repeating job…", "/loop "),
    row("/board", "Open Workboards", "/board"),
    ShellCmd {
        desktop_only: true,
        ..row("/goal", "Pin a goal, or show or clear it…", "/goal ")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/fix", "Health check, then Settings", "/fix")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/diagnose", "Check this computer (read only)", "/diagnose")
    },
    row("/consult", "One-shot consult…", "/consult "),
    row("/inspect", "Open Connectors: tools and servers", "/inspect"),
    row("/hooks", "Open Connectors", "/hooks"),
    row("/workflow", "Workflows", "/workflow"),
    row("/view-plan", "Show a saved plan", "/view-plan"),
    row(
        "/always-approve",
        "Where approvals are set",
        "/always-approve",
    ),
    row("/auto", "Where approvals are set", "/auto"),
    ShellCmd {
        desktop_only: true,
        ..row("/hub", "Open Devices", "/hub")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/host", "This computer's engine status", "/host")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/update", "Open Updates", "/update")
    },
    row("/imagine", "Make an image in chat", "/imagine "),
    row("/imagine-video", "Make a video in chat", "/imagine-video "),
    ShellCmd {
        desktop_only: true,
        ..row("/journal", "Open the decision journal", "/journal")
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/learn",
            "Reflect chat, or build a skill from a URL, folder, PDF, or chat",
            "/learn",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/learn reflect",
            "Reflect this chat into memory",
            "/learn reflect",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row("/reflect", "Reflect this chat into memory", "/reflect")
    },
    ShellCmd {
        desktop_only: true,
        ..row("/learn chat", "Build a skill from this chat", "/learn chat")
    },
    row("/mcps", "Open Connectors", "/mcps"),
    ShellCmd {
        desktop_only: true,
        ..row("/plugins", "Open Plugins", "/plugins")
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/download",
            "Download a model for this computer…",
            "/download ",
        )
    },
    row("/resume", "Open History", "/resume"),
    row("/palette", "Command palette", "/palette"),
    ShellCmd {
        desktop_only: true,
        ..row("/sh", "Run a shell line in the project folder…", "/sh ")
    },
    row(
        "/scratch",
        "New scratch chat (no memory read or written)",
        "/scratch",
    ),
    ShellCmd {
        desktop_only: true,
        ..row(
            "/sync",
            "Sync with paired devices over encrypted mesh",
            "/sync",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row(
            "/inhabit",
            "Hand your soul, skills and goal to a paired computer…",
            "/inhabit ",
        )
    },
    ShellCmd {
        desktop_only: true,
        ..row("/room", "Bind a work folder named for a room…", "/room ")
    },
    row("/history", "Open History", "/history"),
    row(
        "/deep-research",
        "Research a question with cited sources…",
        "/deep-research ",
    ),
    ShellCmd {
        desktop_only: true,
        project_action: true,
        ..row(
            "/changes",
            "Open Changes card to review and undo edits",
            "/changes",
        )
    },
    ShellCmd {
        desktop_only: true,
        project_action: true,
        ..row("/diff", "Open Changes card (alias for /changes)", "/diff")
    },
    ShellCmd {
        desktop_only: true,
        project_action: true,
        ..row(
            "/review",
            "Have a helper read the change, without editing",
            "/review",
        )
    },
    ShellCmd {
        desktop_only: true,
        project_action: true,
        ..row("/test", "Run this project's tests", "/test")
    },
    ShellCmd {
        desktop_only: true,
        project_action: true,
        ..row(
            "/ship",
            "Open Ship card to commit, push, or open a PR",
            "/ship",
        )
    },
    ShellCmd {
        desktop_only: true,
        project_action: true,
        ..row("/commit", "Open Ship card (alias for /ship)", "/commit")
    },
];

/// One row of the composer's command list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub cmd: String,
    pub hint: String,
    pub insert: String,
    pub run_on_pick: bool,
    /// Why it can't run here, when it can't.
    pub disabled: Option<String>,
}

/// What a slash line asks the chat to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Effect {
    /// `/new` and `/clear`: start a fresh chat.
    NewChat,
    /// `/scratch`: start a chat that reads and writes no memory.
    NewScratch,
    /// `/chat` and `/plan` send as Chat, `/btw` as a side ask. Text after the
    /// command is sent in that mode. No mode plans and waits.
    Mode {
        mode: &'static str,
        text: Option<String>,
    },
    /// `/settings`, `/memory`, `/automations`, `/connectors`.
    Open { view: &'static str },
    /// `/import`: open the review of an OpenClaw workspace's notes. Nothing
    /// is written until the person saves.
    Import,
    /// A line to show in the chat log: help or a saved note.
    Notice { text: String },
    /// `/export`: the chat saves this conversation and shows where it went.
    Export,
    /// `/export html` and `/export json`.
    ExportAs { format: &'static str },
    /// `/retry`: ask the last message again.
    Retry,
    /// `/undo`: take back the reply in progress.
    Undo,
    /// `/stop`: stop the reply in progress.
    Stop,
    /// `/compact`: have the engine summarize the older turns.
    Compact,
    /// A destructive command waiting for its yes: show `prompt`, and run
    /// `yes` when the person agrees.
    Confirm { prompt: String, yes: String },
    /// `/delete yes` removed this chat.
    Deleted { id: String, title: String },
    /// `/deep-research <topic>`: the line goes to the agent as a turn of its own.
    Turn { text: String },
    /// `/palette`: open the command palette.
    Palette,
    /// `/view-plan`: show the plan an earlier version saved for this chat.
    ViewPlan,
    /// `/loop <words>`: save the words as an automation, then show the page.
    Loop { seed: String },
    /// A page opens, and `text` says why.
    OpenNote { view: &'static str, text: String },
    /// `/imagine` and `/imagine-video`. An empty prompt opens the page.
    Imagine { media: &'static str, prompt: String },
    /// `/plugins`: Settings → Labs, where the plugin list lives. `/download`
    /// alone: Settings → Local AI, where Download models lives.
    OpenSection { section: &'static str },
    /// `/download <model>`: queue that catalog model's download on this
    /// computer (the Yes of the card that offers a better model for a task).
    DownloadModel { id: String, name: String },
    /// `/sh <line>` or `$ <line>`: the host checks on the line. A queued
    /// line goes to the agent at once.
    Shell { check: crate::command_box::Verdict },
}

/// What `/sync` and `/inhabit` hand to the computers paired with this hub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "camelCase")]
pub enum HubSend {
    /// Chats, memory, skills, automations and the board, to every one.
    Sync,
    /// SOUL.md, skill names and the goal pin, for one to claim. `peer` is
    /// its device id, or the name or id typed after `/inhabit`.
    Inhabit { peer: String },
}

/// What `run` needs done outside this module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Effect(Effect),
    Remember(String),
    /// A command that acts on the saved chat or the project list.
    Op(Op),
    /// `/sh <line>` or `$ <line>`: one shell line for the agent to run.
    Shell(String),
    /// `/sync` or `/inhabit <computer>`: this computer's hub.
    Hub(HubSend),
}

/// What `slash_ops` runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Rename(String),
    Pin,
    Delete {
        yes: bool,
    },
    Sessions,
    Context,
    Usage,
    RewindNone,
    RewindList,
    RewindStep(u64),
    RewindFiles {
        yes: bool,
    },
    Project(crate::projects::Op),
    Recall(String),
    Forget {
        topic: Option<String>,
        yes: bool,
    },
    MemoryPrune {
        yes: bool,
    },
    MemoryDream,
    Dream,
    Learned(String),
    /// `/learn`: reflect this chat into memory.
    Learn,
    /// `/learn <url|path|chat|--save N>`: draft or save a skill from a source.
    LearnSkill(String),
    Skill(String),
    /// A skill bundle slash such as `/backend-dev …` (loads several skills).
    SkillBundle {
        slug: String,
        args: String,
    },
    SkillChanges,
    SkillUndo(String),
    SkillRestore(String),
    ConnectionChanges,
    AutomationChanges,
    Privacy,
    Brief,
    Health,
    Diagnose,
    Fix,
    Goal(String),
    HostStatus,
    /// `/send <task>`: an unattended read-only run.
    Send(String),
    /// `/bg [task|stop]`.
    Bg(String),
    /// `/consult <question>`.
    Consult(String),
}

/// The shell line after a leading `$ `. `$5 is cheap` and `$  ls` are
/// messages, not shell lines (the cabin took `$  ls` too; one space is
/// asked for here so fewer messages read as commands).
fn dollar_line(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix("$ ")?;
    rest.starts_with(|c: char| !c.is_whitespace())
        .then_some(rest)
}

/// The command word, when `line` is a slash command at all. `/usr/bin` and
/// `/ hi` are messages, not commands. A `$ ` line is `/sh`.
pub fn command_word(line: &str) -> Option<String> {
    if dollar_line(line).is_some() {
        return Some("/sh".into());
    }
    let t = line.trim_start();
    let word = t.split_whitespace().next()?;
    let name = word.strip_prefix('/')?;
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    Some(word.to_ascii_lowercase())
}

/// Whether the composer should run `line` instead of sending it.
pub fn is_command(line: &str) -> bool {
    command_word(line).is_some()
}

fn find(cmd: &str) -> Option<&'static ShellCmd> {
    SHELL_SLASH.iter().find(|c| c.cmd == cmd)
}

fn shell_hit(c: &ShellCmd, remote: bool, code_session: bool) -> Hit {
    let disabled = if remote && c.desktop_only {
        Some(ON_YOUR_COMPUTER.to_string())
    } else if c.project_action && !code_session {
        Some(ATTACH_PROJECT_FIRST.to_string())
    } else {
        None
    };
    Hit {
        cmd: c.cmd.into(),
        hint: c.hint.into(),
        insert: c.insert.into(),
        run_on_pick: c.run_on_pick,
        disabled,
    }
}

/// The list for a draft: the shell's commands that match, then enabled
/// skills/bundles, then the cabin's matching commands greyed. Empty when
/// the draft isn't a command. Pass `skills` so synced/bundled skills appear;
/// without it the list stays the built-in shell + cabin rows (tests).
pub fn hits(draft: &str, remote: bool) -> Vec<Hit> {
    hits_with(draft, remote, None)
}

/// Whether `word` (e.g. `"/vstack"`, `"/backend-dev"`) is a Code-only command.
pub fn is_code_only_command(word: &str) -> bool {
    find(word).is_some_and(|c| c.code_only)
}

/// Whether a loaded skill row belongs to vstack / coding skills (Code sessions only).
pub fn is_code_only_skill(row: &crate::skills::Row) -> bool {
    matches!(
        row.source,
        crate::skills::Source::Builtin
            | crate::skills::Source::Project
            | crate::skills::Source::Plugin
    ) || nyx_agent::is_vstack_skill_name(&row.name)
}

/// Whether a skill bundle belongs to vstack / coding skills (Code sessions only).
pub fn is_code_only_bundle(bundle: &nyx_core::SkillBundle) -> bool {
    bundle.slug().eq_ignore_ascii_case("backend-dev")
        || bundle
            .skills
            .iter()
            .any(|s| nyx_agent::is_vstack_skill_name(s))
}

/// Like [`hits`], and when `skills` is set includes every enabled loaded
/// skill and skill bundle as a selectable row (deduped against `SHELL_SLASH`).
/// Normal Chat (`code_session == false`) excludes `/vstack`, vstack built-in
/// skills, project/plugin coding skills, and coding bundles.
pub fn hits_with(draft: &str, remote: bool, skills: Option<HitsCtx<'_>>) -> Vec<Hit> {
    let t = draft.trim_start();
    if !t.starts_with('/') || t.split_whitespace().count() > 1 || t.ends_with(' ') {
        return Vec::new();
    }
    let needle = t.to_ascii_lowercase();
    let code_session = skills.is_some_and(|cx| cx.code_session);
    let mut out: Vec<Hit> = SHELL_SLASH
        .iter()
        .filter(|c| (!c.code_only || code_session) && c.cmd.starts_with(&needle))
        .map(|c| shell_hit(c, remote, code_session))
        .collect();
    let with_skills = skills.is_some();
    if let Some(cx) = skills {
        push_skill_hits(&mut out, &needle, cx);
    }
    for cabin in nyx_core::filter_slash_hits(t, &[]) {
        let word = cabin.cmd.split_whitespace().next().unwrap_or("");
        if find(word).is_some() || out.iter().any(|h| h.cmd == cabin.cmd) {
            continue;
        }
        out.push(Hit {
            cmd: cabin.cmd,
            hint: cabin.hint,
            insert: cabin.insert,
            run_on_pick: false,
            disabled: Some(NOT_IN_APP.to_string()),
        });
    }
    // Without a skills ctx (shell-only tests) keep the short list. With
    // skills loaded, keep every match so filtering never drops `/qa-walkthrough`
    // — SlashMenu already scrolls (`max-height: 40vh`).
    if !with_skills {
        out.truncate(12);
    }
    out
}

/// The command a skill runs by: its name, or the hyphenated form the skill
/// writer stores (`/clip-trimmer`) when the name isn't one command word.
pub fn skill_command(name: &str) -> String {
    let plain = format!("/{name}");
    if command_word(&plain).is_some_and(|word| word.len() == plain.len()) {
        return plain;
    }
    let slug = nyx_core::skill_dir_name(name);
    if slug.is_empty() {
        plain
    } else {
        format!("/{slug}")
    }
}

fn push_skill_hits(out: &mut Vec<Hit>, needle: &str, cx: HitsCtx<'_>) {
    let page = crate::skills::load(cx.config_dir, cx.workspace, cx.home);
    for row in &page.rows {
        if !row.on {
            continue;
        }
        if !cx.code_session && is_code_only_skill(row) {
            continue;
        }
        if cx.code_session && row.source == crate::skills::Source::Chat {
            continue;
        }
        let cmd = skill_command(&row.name);
        let lower = cmd.to_ascii_lowercase();
        if !lower.starts_with(needle) {
            continue;
        }
        if find(&cmd).is_some() || out.iter().any(|h| h.cmd.eq_ignore_ascii_case(&cmd)) {
            continue;
        }
        let hint = row.description.trim();
        out.push(Hit {
            cmd: cmd.clone(),
            hint: if hint.is_empty() {
                format!("Skill {}", row.name)
            } else {
                hint.to_string()
            },
            // Enter/click runs the skill; Tab still fills `insert` for args.
            insert: cmd.clone(),
            run_on_pick: true,
            disabled: None,
        });
    }
    for bundle in nyx_core::list_bundles(cx.config_dir) {
        if !cx.code_session && is_code_only_bundle(&bundle) {
            continue;
        }
        let cmd = format!("/{}", bundle.slug());
        let lower = cmd.to_ascii_lowercase();
        if !lower.starts_with(needle) {
            continue;
        }
        if find(&cmd).is_some() || out.iter().any(|h| h.cmd.eq_ignore_ascii_case(&cmd)) {
            continue;
        }
        let hint = bundle.description.trim();
        out.push(Hit {
            cmd: cmd.clone(),
            hint: if hint.is_empty() {
                format!("Skill bundle {}", bundle.slug())
            } else {
                hint.to_string()
            },
            insert: cmd.clone(),
            run_on_pick: true,
            disabled: None,
        });
    }
}

/// The `/help` text: the shell's commands, one per line (Chat default omits Code-only rows).
pub fn help() -> String {
    help_for(false)
}

/// The `/help` text for either normal Chat (`code_session = false`) or Code (`code_session = true`).
pub fn help_for(code_session: bool) -> String {
    let mut lines: Vec<String> = SHELL_SLASH
        .iter()
        .filter(|c| !c.cmd.contains(' ') && ((!c.code_only && !c.project_action) || code_session))
        .map(|c| format!("{} — {}", c.insert.trim_end(), c.hint.trim_end_matches('…')))
        .collect();
    lines.push("Greyed commands in the / menu say why they don't run here.".into());
    lines.join("\n")
}

/// Reads a slash line. `remote` is a paired browser.
pub fn parse(line: &str, remote: bool) -> Result<Action, String> {
    let dollar = dollar_line(line).map(|rest| format!("/sh {rest}"));
    // A browser sends a `$ ` line as a message; it never gets here as one.
    if remote && dollar.is_some() {
        return Err("That isn't a command.".into());
    }
    let line = dollar.as_deref().unwrap_or(line);
    let Some(word) = command_word(line) else {
        return Err("That isn't a command.".into());
    };
    let rest = line.trim_start()[word.len()..].trim();
    let word = match word.as_str() {
        "/title" => "/rename".to_string(),
        "/close" => "/delete".to_string(),
        "/background" => "/bg".to_string(),
        "/resume" | "/history" | "/dashboard" | "/agents-dashboard" => "/sessions".to_string(),
        "/status" | "/info" | "/session-info" | "/doctor" => "/inspect".to_string(),
        "/marketplace" | "/mcps" => "/connectors".to_string(),
        "/show-plan" | "/plan-view" => "/view-plan".to_string(),
        "/yolo" => "/always-approve".to_string(),
        "/workflows" => "/workflow".to_string(),
        other => other.to_string(),
    };
    if word == "/connections" {
        return match nyx_core::parse_slash(line) {
            Some(nyx_core::Slash::ConnectionChanges) => Ok(Action::Op(Op::ConnectionChanges)),
            _ => Err("Use /connections changes.".into()),
        };
    }
    // Not in the list: it only says why it's gone.
    if word == "/worktree" {
        return Ok(Action::Effect(Effect::Notice {
            text: WORKTREE_GONE.into(),
        }));
    }
    let Some(cmd) = find(&word) else {
        // Unknown `/<slug>`: skill bundles and loaded skills (hyphenated or
        // single-word). `slash_ops` resolves bundle → skill → Unknown command.
        let slug = word.trim_start_matches('/');
        let skillish = !slug.is_empty()
            && slug
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            && nyx_core::parse_slash(line).is_none();
        if skillish {
            return Ok(Action::Op(Op::SkillBundle {
                slug: slug.to_string(),
                args: rest.to_string(),
            }));
        }
        if nyx_core::parse_slash(line).is_some()
            || !nyx_core::filter_slash_hits(&word, &[]).is_empty()
        {
            return Err(format!("{word} is not in this app."));
        }
        return Err(format!("Unknown command {word}. Type /help for the list."));
    };
    if remote && cmd.desktop_only {
        return Err(format!("{word} works on your computer."));
    }
    if cmd.project_action {
        if rest.is_empty() {
            return Err(ATTACH_PROJECT_FIRST.into());
        }
        return Ok(Action::Op(Op::SkillBundle {
            slug: word.trim_start_matches('/').to_string(),
            args: rest.to_string(),
        }));
    }
    let text = (!rest.is_empty()).then(|| rest.to_string());
    if let Some(done) = more(line, &word, rest, remote) {
        return done;
    }
    let effect = match word.as_str() {
        "/help" => Effect::Notice { text: help() },
        "/new" | "/clear" => Effect::NewChat,
        "/scratch" => Effect::NewScratch,
        "/chat" => Effect::Mode { mode: "chat", text },
        // `/plan` is answered like any message: no mode plans and waits.
        "/plan" => Effect::Mode { mode: "chat", text },
        "/btw" => Effect::Mode { mode: "btw", text },
        "/settings" => Effect::Open { view: "settings" },
        "/memory" => Effect::Open { view: "memory" },
        "/skills" => Effect::Open { view: "skills" },
        "/automations" => Effect::Open {
            view: "automations",
        },
        "/connectors" => Effect::Open { view: "connectors" },
        "/import" => Effect::Import,
        "/export" => match nyx_core::ChatExport::parse(rest) {
            Some(nyx_core::ChatExport::Markdown) => Effect::Export,
            Some(nyx_core::ChatExport::Html) => Effect::ExportAs { format: "html" },
            Some(nyx_core::ChatExport::Json) => Effect::ExportAs { format: "json" },
            None => return Err(nyx_core::EXPORT_FORMATS_HINT.into()),
        },
        "/retry" => Effect::Retry,
        "/undo" => Effect::Undo,
        "/stop" => Effect::Stop,
        "/compact" => Effect::Compact,
        "/rename" | "/pin" | "/delete" | "/sessions" | "/context" | "/usage" | "/rewind"
        | "/project" | "/room" => return op(line, &word).map(Action::Op),
        "/remember" => {
            return match text {
                Some(note) => Ok(Action::Remember(note)),
                None => Err("Type the note after /remember.".into()),
            }
        }
        _ => return Err(format!("Unknown command {word}. Type /help for the list.")),
    };
    Ok(Action::Effect(effect))
}

/// Whether `action` writes the person's memory, which a scratch chat refuses.
pub fn writes_memory(action: &Action) -> bool {
    matches!(
        action,
        Action::Remember(_)
            | Action::Op(Op::Learn | Op::Dream | Op::Forget { .. } | Op::MemoryPrune { .. })
    )
}

/// A line ending in `yes` for a destructive command, without the yes.
fn split_yes(line: &str) -> (String, bool) {
    let t = line.trim();
    let lower = t.to_ascii_lowercase();
    if let Some(head) = lower.strip_suffix(" yes") {
        if matches!(
            head.trim(),
            "/delete"
                | "/close"
                | "/project delete"
                | "/rewind files"
                | "/rewind --files"
                | "/rewind --code"
                | "/memory prune"
        ) {
            return (t[..head.len()].to_string(), true);
        }
    }
    (t.to_string(), false)
}

const FORGET_USAGE: &str = "Use /forget <topic>, or /forget to empty MEMORY.md.";

/// The memory, learning, skill and ledger commands. `None` when `word` isn't
/// one of them. The ones that change anything are refused in a paired browser
/// and answer with a question first; the same line with `yes` runs them.
fn more(line: &str, word: &str, rest: &str, remote: bool) -> Option<Result<Action, String>> {
    use nyx_core::Slash;
    let mine = |op: Op| Some(Ok(Action::Op(op)));
    let on_computer = || Some(Err(format!("{word} works on your computer.")));
    match word {
        "/recall" if rest.is_empty() => Some(Err("Type what to recall after /recall.".into())),
        "/recall" => mine(Op::Recall(rest.to_string())),
        "/forget" => {
            let (yes, topic) = match rest.strip_prefix("--yes") {
                Some(after) if after.is_empty() || after.starts_with(' ') => (true, after.trim()),
                _ => (false, rest),
            };
            if rest.contains('\n') {
                return Some(Err(FORGET_USAGE.into()));
            }
            mine(Op::Forget {
                topic: (!topic.is_empty()).then(|| topic.to_string()),
                yes,
            })
        }
        "/memory" if rest.is_empty() => None,
        "/memory" => {
            let (line, yes) = split_yes(line);
            match nyx_core::parse_slash(&line) {
                Some(Slash::MemoryShow) => {
                    Some(Ok(Action::Effect(Effect::Open { view: "memory" })))
                }
                Some(Slash::MemoryDream) => mine(Op::MemoryDream),
                Some(Slash::MemoryPrune) if remote => on_computer(),
                Some(Slash::MemoryPrune) => mine(Op::MemoryPrune { yes }),
                Some(Slash::MemoryNote(note)) => Some(Ok(Action::Remember(note))),
                _ => Some(Err(
                    "Use /memory, /memory show, note <text>, prune or dream.".into(),
                )),
            }
        }
        "/dream" => mine(Op::Dream),
        "/learned" => mine(Op::Learned(rest.to_string())),
        "/skill" if rest.is_empty() => Some(Err("Type the skill's name after /skill.".into())),
        "/skill" => mine(Op::Skill(rest.to_string())),
        "/vstack" => mine(Op::SkillBundle {
            slug: "vstack-help".into(),
            args: rest.to_string(),
        }),
        "/backend-dev" => mine(Op::SkillBundle {
            slug: "backend-dev".into(),
            args: rest.to_string(),
        }),
        "/skills" if rest.is_empty() => None,
        "/skills" => match nyx_core::parse_slash(line) {
            Some(Slash::SkillChanges) => mine(Op::SkillChanges),
            Some(Slash::SkillUndo(_) | Slash::SkillRestore(_)) if remote => on_computer(),
            Some(Slash::SkillUndo(name)) => mine(Op::SkillUndo(name)),
            Some(Slash::SkillRestore(name)) => mine(Op::SkillRestore(name)),
            _ => Some(Ok(Action::Effect(Effect::Open { view: "skills" }))),
        },
        "/automations" if rest.is_empty() => None,
        "/automations" => match nyx_core::parse_slash(line) {
            Some(Slash::AutomationChanges) => mine(Op::AutomationChanges),
            _ => Some(Err("Use /automations changes.".into())),
        },
        "/privacy" => mine(Op::Privacy),
        "/brief" => mine(Op::Brief),
        "/health" => mine(Op::Health),
        _ => extras(word, rest),
    }
}

/// What the cabin's retired CLI features answer.
pub const WORKFLOWS_GONE: &str = "Workflows were a grok CLI feature and are not in this app";
pub const WORKTREE_GONE: &str = "There is no /worktree command. Chats run in the bound project \
     folder; only helpers work in worktrees of their own";
pub const PERMISSION_IN_SETTINGS: &str =
    "Permissions are set in Settings → Defaults, under When the AI wants to change things";

/// The background-work, view and routing commands. `None` when `word`
/// isn't one of them.
fn extras(word: &str, rest: &str) -> Option<Result<Action, String>> {
    let mine = |op: Op| Some(Ok(Action::Op(op)));
    let fx = |e: Effect| Some(Ok(Action::Effect(e)));
    let open = |view: &'static str| fx(Effect::Open { view });
    match word {
        "/sh" if rest.is_empty() => Some(Err("Type the command after /sh.".into())),
        "/sh" => Some(Ok(Action::Shell(rest.to_string()))),
        "/sync" if !rest.is_empty() => Some(Err("Type /sync on its own.".into())),
        "/sync" => Some(Ok(Action::Hub(HubSend::Sync))),
        "/inhabit" if rest.is_empty() => Some(Err(
            "Type the name of a paired computer after /inhabit.".into(),
        )),
        "/inhabit" => Some(Ok(Action::Hub(HubSend::Inhabit {
            peer: rest.to_string(),
        }))),
        "/deep-research" if rest.is_empty() => {
            Some(Err("Type what to research after /deep-research.".into()))
        }
        // A normal turn: the engine reads the line and works to its research
        // recipe, and the chat shows the line as typed.
        "/deep-research" => fx(Effect::Turn {
            text: format!("{word} {rest}"),
        }),
        "/send" if rest.is_empty() => Some(Err("Type the task after /send.".into())),
        "/send" => mine(Op::Send(rest.to_string())),
        "/bg" => mine(Op::Bg(rest.to_string())),
        "/loop" if rest.is_empty() => open("automations"),
        "/loop" => fx(Effect::Loop {
            seed: rest.to_string(),
        }),
        "/board" => open("workboard"),
        "/goal" => mine(Op::Goal(rest.to_string())),
        "/fix" => mine(Op::Fix),
        "/diagnose" => mine(Op::Diagnose),
        "/consult" if rest.is_empty() => Some(Err("Type the question after /consult.".into())),
        "/consult" => mine(Op::Consult(rest.to_string())),
        "/inspect" | "/hooks" => open("connectors"),
        "/workflow" => fx(Effect::Notice {
            text: WORKFLOWS_GONE.into(),
        }),
        "/view-plan" => fx(Effect::ViewPlan),
        "/always-approve" | "/auto" => fx(Effect::OpenNote {
            view: "settings",
            text: PERMISSION_IN_SETTINGS.into(),
        }),
        "/hub" => open("devices"),
        "/host" => mine(Op::HostStatus),
        "/update" => open("updates"),
        "/palette" => fx(Effect::Palette),
        "/imagine" => fx(Effect::Imagine {
            media: "image",
            prompt: rest.to_string(),
        }),
        "/imagine-video" => fx(Effect::Imagine {
            media: "video",
            prompt: rest.to_string(),
        }),
        "/journal" => open("journal"),
        "/learn"
            if rest.is_empty()
                || rest.eq_ignore_ascii_case("reflect")
                || rest.eq_ignore_ascii_case("now") =>
        {
            mine(Op::Learn)
        }
        "/learn" => mine(Op::LearnSkill(rest.to_string())),
        "/reflect" if rest.is_empty() || rest.eq_ignore_ascii_case("now") => mine(Op::Learn),
        "/reflect" => Some(Err("Type /reflect on its own.".into())),
        "/plugins" => fx(Effect::OpenSection { section: "labs" }),
        "/download" if rest.is_empty() => fx(Effect::OpenSection { section: "localAi" }),
        "/download" => Some(download_model(rest).map(Action::Effect)),
        _ => None,
    }
}

/// The catalog model `/download` names, by id or by name, any case.
fn download_model(named: &str) -> Result<Effect, String> {
    nyx_core::local_setup::local_models()
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(named) || m.name.eq_ignore_ascii_case(named))
        .map(|m| Effect::DownloadModel {
            id: m.id.into(),
            name: m.name.into(),
        })
        .ok_or_else(|| {
            format!("{named} isn't in the model list. /download alone opens Download models.")
        })
}

const PROJECT_USAGE: &str =
    "Use /project new <name>, show, bind <folder>, clear, rename <name>, move <folder>, folder <name> or delete.";

/// Reads the commands that act on a saved chat or the project list, through
/// the registry the cabin parses with.
fn op(line: &str, word: &str) -> Result<Op, String> {
    use crate::projects::Op as P;
    use nyx_core::Slash;
    let (line, yes) = split_yes(line);
    let parsed = nyx_core::parse_slash(&line);
    Ok(match parsed {
        Some(Slash::Rename(title)) => Op::Rename(title),
        Some(Slash::Pin) => Op::Pin,
        Some(Slash::Delete) => Op::Delete { yes },
        Some(Slash::Sessions) => Op::Sessions,
        Some(Slash::Context) => Op::Context,
        Some(Slash::Usage) => Op::Usage,
        Some(Slash::Rewind) => Op::RewindNone,
        Some(Slash::RewindStep(None)) => Op::RewindList,
        Some(Slash::RewindStep(Some(n))) => Op::RewindStep(n),
        Some(Slash::RewindFiles) => Op::RewindFiles { yes },
        Some(Slash::ProjectShow) => Op::Project(P::Show),
        Some(Slash::ProjectNew(name)) => Op::Project(P::New(name)),
        Some(Slash::ProjectBind(Some(path))) => Op::Project(P::Bind(path)),
        Some(Slash::ProjectClear) => Op::Project(P::Clear),
        Some(Slash::ProjectRename(name)) => Op::Project(P::Rename(name)),
        Some(Slash::ProjectMove(folder)) => Op::Project(P::Move(folder)),
        Some(Slash::ProjectFolder(name)) => Op::Project(P::Folder(name)),
        Some(Slash::ProjectDelete) => Op::Project(P::Delete { yes }),
        Some(Slash::Room(name)) => Op::Project(P::Room(name)),
        // `/history` reads as the cabin's own History command, which is this.
        _ if word == "/sessions" => Op::Sessions,
        _ if word == "/rename" => return Err("Type the new name after /rename.".into()),
        _ if word == "/room" => return Err("Type the room's name after /room.".into()),
        _ => return Err(PROJECT_USAGE.into()),
    })
}

/// Runs what `parse` read. A note goes to `workspace`'s memory with its
/// secrets redacted.
pub fn apply(action: Action, workspace: &std::path::Path) -> Result<Effect, String> {
    match action {
        Action::Effect(effect) => Ok(effect),
        Action::Remember(note) => Ok(Effect::Notice {
            text: crate::memory::add(workspace, &note, false)?,
        }),
        Action::Op(_) => Err("That command needs a saved chat.".into()),
        Action::Shell(_) => Err("A shell line needs this computer's project folder.".into()),
        Action::Hub(_) => Err("That needs this computer's hub.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmds(hits: &[Hit]) -> Vec<&str> {
        hits.iter().map(|h| h.cmd.as_str()).collect()
    }

    #[test]
    fn pl_lists_plan_and_plugins_ready() {
        let hits = hits("/pl", false);
        assert_eq!(cmds(&hits), vec!["/plan", "/plugins"]);
        assert_eq!(hits[0].disabled, None);
        assert!(hits[0].run_on_pick);
        for hit in &hits {
            assert_eq!(hit.disabled, None, "{}", hit.cmd);
        }
        let all = super::hits("/", false);
        assert!(cmds(&all).starts_with(&["/help", "/new", "/clear"]));
        assert!(all.len() <= 12);
    }

    #[test]
    fn journal_opens_its_page_and_is_not_in_the_cabin() {
        let hits = hits("/jour", false);
        assert_eq!(cmds(&hits), vec!["/journal"]);
        assert_eq!(hits[0].disabled, None);
        assert!(hits[0].run_on_pick);
        assert_eq!(
            parse("/journal", false),
            Ok(Action::Effect(Effect::Open { view: "journal" }))
        );
        assert_eq!(
            parse("/journal", true),
            Err("/journal works on your computer.".into())
        );
    }

    #[test]
    fn unknown_commands_error_and_paths_are_not_commands() {
        // A skillish slug defers to slash_ops (bundle → skill → Unknown).
        assert_eq!(
            parse("/nope", false),
            Ok(Action::Op(Op::SkillBundle {
                slug: "nope".into(),
                args: String::new(),
            }))
        );
        assert_eq!(
            parse("/hepl", false),
            Ok(Action::Op(Op::SkillBundle {
                slug: "hepl".into(),
                args: String::new(),
            }))
        );
        assert_eq!(
            parse("/not-a-real-skill", false),
            Ok(Action::Op(Op::SkillBundle {
                slug: "not-a-real-skill".into(),
                args: String::new(),
            }))
        );
        assert!(!is_command("/usr/bin is slow"));
        assert!(!is_command("/ hi"));
        assert!(!is_command("hello /plan"));
        assert!(is_command("  /Plan write tests"));
        assert!(hits("/plan now", false).is_empty());
        assert!(hits("hello", false).is_empty());
    }

    #[test]
    fn skill_slugs_parse_to_skill_bundle_with_args() {
        assert_eq!(
            parse("/qa-walkthrough", false),
            Ok(Action::Op(Op::SkillBundle {
                slug: "qa-walkthrough".into(),
                args: String::new(),
            }))
        );
        assert_eq!(
            parse("/qa-walkthrough check project chat", false),
            Ok(Action::Op(Op::SkillBundle {
                slug: "qa-walkthrough".into(),
                args: "check project chat".into(),
            }))
        );
        assert_eq!(
            parse("/arena", false),
            Ok(Action::Op(Op::SkillBundle {
                slug: "arena".into(),
                args: String::new(),
            }))
        );
    }

    #[test]
    fn modes_views_and_new_chat() {
        assert_eq!(
            parse("/plan", false),
            Ok(Action::Effect(Effect::Mode {
                mode: "chat",
                text: None
            }))
        );
        assert_eq!(
            parse("/plan the backup drive", false),
            Ok(Action::Effect(Effect::Mode {
                mode: "chat",
                text: Some("the backup drive".into())
            }))
        );
        assert_eq!(
            parse("/BTW what does this repo do", false),
            Ok(Action::Effect(Effect::Mode {
                mode: "btw",
                text: Some("what does this repo do".into())
            }))
        );
        assert_eq!(parse("/clear", false), Ok(Action::Effect(Effect::NewChat)));
        assert_eq!(
            parse("/connectors", true),
            Ok(Action::Effect(Effect::Open { view: "connectors" }))
        );
        assert_eq!(
            parse("/remember   ", false),
            Err("Type the note after /remember.".into())
        );
        assert_eq!(
            parse("/remember ship on fridays", false),
            Ok(Action::Remember("ship on fridays".into()))
        );
    }

    #[test]
    fn the_browser_cant_open_settings() {
        assert_eq!(
            parse("/settings", true),
            Err("/settings works on your computer.".into())
        );
        let hit = hits("/sett", true)
            .into_iter()
            .find(|h| h.cmd == "/settings")
            .expect("settings row");
        assert_eq!(hit.disabled.as_deref(), Some(ON_YOUR_COMPUTER));
    }

    #[test]
    fn routing_commands_are_unknown_here() {
        // Cabin routing verbs are not SHELL_SLASH rows. They parse as
        // SkillBundle so slash_ops can try a skill, then Unknown command.
        for (line, slug, args) in [
            ("/model grok-x", "model", "grok-x"),
            ("/model", "model", ""),
            ("/mode fast", "mode", "fast"),
            ("/models", "models", ""),
            ("/effort high", "effort", "high"),
            ("/why", "why", ""),
        ] {
            assert_eq!(
                parse(line, false),
                Ok(Action::Op(Op::SkillBundle {
                    slug: slug.into(),
                    args: args.into(),
                })),
                "{line}"
            );
            assert_eq!(parse(line, true), parse(line, false), "{line}");
        }
        for draft in ["/model", "/mode", "/models", "/effort", "/why"] {
            assert_eq!(cmds(&hits(draft, false)), Vec::<&str>::new(), "{draft}");
        }
        assert!(!help().contains("/model"));
    }

    #[test]
    fn export_runs_here_in_markdown_and_not_in_the_browser() {
        for line in ["/export", "/export md", "/EXPORT Markdown"] {
            assert_eq!(
                parse(line, false),
                Ok(Action::Effect(Effect::Export)),
                "{line}"
            );
        }
        assert_eq!(
            parse("/export html", false),
            Ok(Action::Effect(Effect::ExportAs { format: "html" }))
        );
        assert_eq!(
            parse("/export", true),
            Err("/export works on your computer.".into())
        );
        let hit = hits("/exp", false)
            .into_iter()
            .find(|h| h.cmd == "/export")
            .expect("export row");
        assert_eq!(hit.disabled, None);
        assert!(hit.run_on_pick);
        assert!(help().contains("/export — Save this chat"));
    }

    #[test]
    fn history_opens_history_and_help_lists_what_runs() {
        assert_eq!(parse("/history", false), Ok(Action::Op(Op::Sessions)));
        assert_eq!(parse("/History", true), Ok(Action::Op(Op::Sessions)));
        let hit = hits("/hist", false);
        assert_eq!(cmds(&hit), vec!["/history"]);
        assert_eq!(hit[0].disabled, None);
        let help = help();
        assert!(help.contains("/plan — Answer the next message like any other"));
        assert!(help.contains("/remember — Save a memory note"));
        assert!(help.contains("/history — Open History"));
        assert!(help.contains("/deep-research — Research a question with cited sources"));
    }

    #[test]
    fn scratch_starts_a_chat_with_no_memory_and_refuses_memory_writes() {
        assert_eq!(
            parse("/scratch", false),
            Ok(Action::Effect(Effect::NewScratch))
        );
        assert_eq!(
            parse("/scratch", true),
            Ok(Action::Effect(Effect::NewScratch))
        );
        let hit = hits("/scr", false);
        assert_eq!(cmds(&hit), vec!["/scratch"]);
        assert_eq!(hit[0].disabled, None);
        assert!(hit[0].run_on_pick);
        for line in [
            "/remember a",
            "/memory note a",
            "/learn",
            "/dream",
            "/forget a",
            "/memory prune",
        ] {
            let action = parse(line, false).expect(line);
            assert!(writes_memory(&action), "{line}");
        }
        for line in ["/recall a", "/memory dream", "/learned", "/new", "/help"] {
            let action = parse(line, false).expect(line);
            assert!(!writes_memory(&action), "{line}");
        }
    }

    #[test]
    fn room_binds_a_named_folder_on_this_computer_only() {
        use crate::projects::Op as P;
        assert_eq!(
            parse("/room Harbor Lab", false),
            Ok(Action::Op(Op::Project(P::Room("Harbor Lab".into()))))
        );
        assert_eq!(
            parse("/room", false),
            Err("Type the room's name after /room.".into())
        );
        assert_eq!(
            parse("/room harbor", true),
            Err("/room works on your computer.".into())
        );
        let hit = hits("/roo", false);
        assert_eq!(cmds(&hit), vec!["/room"]);
        assert_eq!(hit[0].disabled, None);
        assert!(!hit[0].run_on_pick);
    }

    #[test]
    fn deep_research_sends_the_line_as_typed() {
        assert_eq!(
            parse("/deep-research  why is the sky blue ", false),
            Ok(Action::Effect(Effect::Turn {
                text: "/deep-research why is the sky blue".into()
            }))
        );
        assert_eq!(
            parse("/Deep-Research cats", true),
            Ok(Action::Effect(Effect::Turn {
                text: "/deep-research cats".into()
            }))
        );
        assert_eq!(
            parse("/deep-research", false),
            Err("Type what to research after /deep-research.".into())
        );
        let hit = hits("/deep", false);
        assert_eq!(cmds(&hit), vec!["/deep-research"]);
        assert_eq!(hit[0].insert, "/deep-research ");
        assert_eq!(hit[0].disabled, None);
    }

    fn workspace(name: &str) -> (std::path::PathBuf, nyx_agent::perm::ConfigGuard) {
        let root = std::env::temp_dir().join(format!(
            "grokhub-shell-slash-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (config, ws) = (root.join("cfg"), root.join("ws"));
        std::fs::create_dir_all(&config).expect("cfg");
        std::fs::create_dir_all(&ws).expect("ws");
        (ws, nyx_agent::perm::ConfigGuard::set(&config))
    }

    #[test]
    fn remember_stores_the_note_with_its_secret_redacted() {
        let (ws, _guard) = workspace("remember");
        let action = parse(
            "/remember the deploy key is sk-abcdefghijklmnopqrstuv",
            false,
        )
        .expect("parse");
        let effect = apply(action, &ws).expect("apply");
        assert!(matches!(effect, Effect::Notice { .. }));
        let notes = crate::memory::load(&ws).expect("load");
        assert!(notes.workspace.contains("the deploy key is [redacted]"));
        assert!(!notes.workspace.contains("sk-abcdefghijklmnopqrstuv"));
    }

    fn op_of(line: &str) -> Op {
        match parse(line, false) {
            Ok(Action::Op(op)) => op,
            other => panic!("{line}: {other:?}"),
        }
    }

    fn effect_of(line: &str) -> Effect {
        match parse(line, false) {
            Ok(Action::Effect(effect)) => effect,
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn chat_commands_read_the_same_as_the_cabin_reads_them() {
        use crate::projects::Op as P;
        // The cabin's own fixtures: each line parses to this `Slash` there.
        assert_eq!(nyx_core::parse_slash("/pin"), Some(nyx_core::Slash::Pin));
        assert_eq!(
            nyx_core::parse_slash("/delete"),
            Some(nyx_core::Slash::Delete)
        );
        assert_eq!(op_of("/rename Pier light"), Op::Rename("Pier light".into()));
        assert_eq!(op_of("/title Pier light"), Op::Rename("Pier light".into()));
        assert_eq!(
            parse("/rename", false),
            Err("Type the new name after /rename.".into())
        );
        assert_eq!(op_of("/pin"), Op::Pin);
        assert_eq!(op_of("/sessions"), Op::Sessions);
        assert_eq!(op_of("/context"), Op::Context);
        assert_eq!(op_of("/usage"), Op::Usage);
        assert_eq!(effect_of("/retry"), Effect::Retry);
        assert_eq!(effect_of("/undo"), Effect::Undo);
        assert_eq!(effect_of("/stop"), Effect::Stop);
        assert_eq!(effect_of("/compact"), Effect::Compact);
        assert_eq!(op_of("/rewind"), Op::RewindNone);
        assert_eq!(op_of("/rewind step"), Op::RewindList);
        assert_eq!(op_of("/rewind step 3"), Op::RewindStep(3));
        assert_eq!(op_of("/rewind files"), Op::RewindFiles { yes: false });
        assert_eq!(op_of("/rewind --files"), Op::RewindFiles { yes: false });
        assert_eq!(op_of("/project"), Op::Project(P::Show));
        assert_eq!(op_of("/project show"), Op::Project(P::Show));
        assert_eq!(
            op_of("/project new Night watch"),
            Op::Project(P::New("Night watch".into()))
        );
        assert_eq!(
            op_of("/project bind ~/code"),
            Op::Project(P::Bind("~/code".into()))
        );
        assert_eq!(
            op_of("/project ~/code"),
            Op::Project(P::Bind("~/code".into()))
        );
        assert_eq!(op_of("/project clear"), Op::Project(P::Clear));
        assert_eq!(
            op_of("/project rename Dawn"),
            Op::Project(P::Rename("Dawn".into()))
        );
        assert_eq!(
            op_of("/project move Cabin"),
            Op::Project(P::Move("Cabin".into()))
        );
        assert_eq!(
            op_of("/project folder Cabin"),
            Op::Project(P::Folder("Cabin".into()))
        );
        assert_eq!(
            op_of("/project delete"),
            Op::Project(P::Delete { yes: false })
        );
        assert_eq!(
            parse("/project nope", false),
            Err(PROJECT_USAGE.to_string())
        );
        assert_eq!(
            parse("/project bind", false),
            Err(PROJECT_USAGE.to_string())
        );
    }

    #[test]
    fn destructive_commands_change_nothing_without_a_yes() {
        use crate::projects::Op as P;
        assert_eq!(op_of("/delete"), Op::Delete { yes: false });
        assert_eq!(op_of("/delete please"), Op::Delete { yes: false });
        assert_eq!(op_of("/delete yes"), Op::Delete { yes: true });
        assert_eq!(op_of("/CLOSE Yes"), Op::Delete { yes: true });
        assert_eq!(op_of("/rewind files yes"), Op::RewindFiles { yes: true });
        assert_eq!(
            op_of("/project delete yes"),
            Op::Project(P::Delete { yes: true })
        );
        // A yes on a command that doesn't ask is just text it ignores.
        assert_eq!(op_of("/rename yes"), Op::Rename("yes".into()));
    }

    #[test]
    fn export_takes_md_html_and_json() {
        assert_eq!(effect_of("/export"), Effect::Export);
        assert_eq!(effect_of("/export md"), Effect::Export);
        assert_eq!(
            effect_of("/export html"),
            Effect::ExportAs { format: "html" }
        );
        assert_eq!(
            effect_of("/EXPORT JSON"),
            Effect::ExportAs { format: "json" }
        );
        assert_eq!(
            parse("/export xml", false),
            Err("Export takes md, html, or json".into())
        );
    }

    #[test]
    fn the_browser_gets_only_the_read_only_commands() {
        for line in ["/context", "/usage", "/sessions"] {
            assert!(parse(line, true).is_ok(), "{line}");
        }
        for line in [
            "/rename x",
            "/pin",
            "/delete",
            "/retry",
            "/undo",
            "/stop",
            "/compact",
            "/rewind",
            "/rewind files",
            "/project",
            "/project delete",
            "/export html",
        ] {
            let word = line.split_whitespace().next().expect("word");
            assert_eq!(
                parse(line, true),
                Err(format!("{word} works on your computer.")),
                "{line}"
            );
        }
    }

    #[test]
    fn help_ends_by_saying_where_the_other_commands_went() {
        assert_eq!(
            help().lines().last(),
            Some("Greyed commands in the / menu say why they don't run here.")
        );
    }

    #[test]
    fn none_of_these_say_not_in_this_app() {
        for word in [
            "/rename",
            "/pin",
            "/delete",
            "/sessions",
            "/retry",
            "/undo",
            "/rewind",
            "/compact",
            "/context",
            "/usage",
            "/stop",
            "/project",
            "/export",
        ] {
            let rows = hits(word, false);
            let row = rows
                .iter()
                .find(|h| h.cmd == word)
                .unwrap_or_else(|| panic!("{word} is listed"));
            assert_eq!(row.disabled, None, "{word}");
            assert!(
                rows.iter()
                    .all(|h| h.disabled.as_deref() != Some(NOT_IN_APP) || !h.cmd.starts_with(word)),
                "{word}"
            );
        }
        let rewind = hits("/rewind", false);
        assert_eq!(
            cmds(&rewind),
            vec!["/rewind", "/rewind files", "/rewind step"]
        );
        let project = hits("/proj", false);
        assert_eq!(
            cmds(&project),
            vec![
                "/project",
                "/project new",
                "/project bind",
                "/project clear",
                "/project rename",
                "/project move",
                "/project folder",
                "/project delete"
            ]
        );
        assert!(help().contains("/delete — Delete this chat (asks first)"));
        assert!(!help().contains("/project new"));
    }

    #[test]
    fn memory_learning_skill_and_ledger_commands_read_like_the_cabin() {
        assert_eq!(
            op_of("/recall ferry times"),
            Op::Recall("ferry times".into())
        );
        assert_eq!(
            parse("/recall", false),
            Err("Type what to recall after /recall.".into())
        );
        assert_eq!(
            op_of("/forget wifi"),
            Op::Forget {
                topic: Some("wifi".into()),
                yes: false
            }
        );
        assert_eq!(
            op_of("/forget --yes wifi"),
            Op::Forget {
                topic: Some("wifi".into()),
                yes: true
            }
        );
        assert_eq!(
            op_of("/forget"),
            Op::Forget {
                topic: None,
                yes: false
            }
        );
        // A topic that merely ends in the word yes is still a topic.
        assert_eq!(
            op_of("/forget say yes"),
            Op::Forget {
                topic: Some("say yes".into()),
                yes: false
            }
        );
        assert_eq!(op_of("/memory prune"), Op::MemoryPrune { yes: false });
        assert_eq!(op_of("/memory prune yes"), Op::MemoryPrune { yes: true });
        assert_eq!(op_of("/memory dream"), Op::MemoryDream);
        assert_eq!(
            parse("/memory note prefer nvim", false),
            Ok(Action::Remember("prefer nvim".into()))
        );
        assert_eq!(effect_of("/memory show"), Effect::Open { view: "memory" });
        assert_eq!(effect_of("/memory"), Effect::Open { view: "memory" });
        assert_eq!(op_of("/dream"), Op::Dream);
        assert_eq!(op_of("/learned forget n1"), Op::Learned("forget n1".into()));
        assert_eq!(op_of("/skill tidy"), Op::Skill("tidy".into()));
        assert_eq!(
            op_of("/backend-dev refactor the auth middleware"),
            Op::SkillBundle {
                slug: "backend-dev".into(),
                args: "refactor the auth middleware".into(),
            }
        );
        assert_eq!(effect_of("/skills"), Effect::Open { view: "skills" });
        assert_eq!(op_of("/skills changes"), Op::SkillChanges);
        assert_eq!(op_of("/skills undo tidy"), Op::SkillUndo("tidy".into()));
        assert_eq!(
            op_of("/skills restore tidy"),
            Op::SkillRestore("tidy".into())
        );
        assert_eq!(op_of("/connections changes"), Op::ConnectionChanges);
        assert_eq!(op_of("/connections"), Op::ConnectionChanges);
        assert_eq!(op_of("/automations changes"), Op::AutomationChanges);
        assert_eq!(
            effect_of("/automations"),
            Effect::Open {
                view: "automations"
            }
        );
        assert_eq!(
            parse("/connections nope", false),
            Err("Use /connections changes.".into())
        );
        assert_eq!(op_of("/privacy"), Op::Privacy);
        assert_eq!(op_of("/brief"), Op::Brief);
        assert_eq!(op_of("/health"), Op::Health);
    }

    #[test]
    fn the_browser_can_read_but_not_change_memory_or_skills() {
        for line in [
            "/recall x",
            "/memory dream",
            "/skills changes",
            "/privacy",
            "/health",
            "/brief",
        ] {
            assert!(parse(line, true).is_ok(), "{line}");
        }
        for line in [
            "/forget wifi",
            "/dream",
            "/learned",
            "/memory prune",
            "/skills undo tidy",
            "/skills restore tidy",
        ] {
            let word = line.split_whitespace().next().expect("word");
            assert_eq!(
                parse(line, true),
                Err(format!("{word} works on your computer.")),
                "{line}"
            );
        }
    }

    #[test]
    fn these_commands_are_listed_ready_and_the_rest_of_learn_stays_in_the_cabin() {
        for word in [
            "/recall", "/forget", "/dream", "/learned", "/skills", "/privacy", "/brief", "/health",
        ] {
            let row = hits(word, false)
                .into_iter()
                .find(|h| h.cmd == word)
                .unwrap_or_else(|| panic!("{word} is listed"));
            assert_eq!(row.disabled, None, "{word}");
        }
        assert_eq!(
            cmds(&hits("/skills", false)),
            vec![
                "/skills",
                "/skills changes",
                "/skills undo",
                "/skills restore"
            ]
        );
        assert_eq!(parse("/learn reflect", false), Ok(Action::Op(Op::Learn)));
        assert_eq!(parse("/reflect", false), Ok(Action::Op(Op::Learn)));
        assert_eq!(parse("/reflect now", false), Ok(Action::Op(Op::Learn)));
        assert_eq!(
            parse("/reflect extra", false),
            Err("Type /reflect on its own.".into())
        );
        assert_eq!(
            parse("/reflect", true),
            Err("/reflect works on your computer.".into())
        );
        assert_eq!(
            parse("/learn", true),
            Err("/learn works on your computer.".into())
        );
        let help = help();
        assert!(help.contains("/recall — Search chats and memory"));
        assert!(!help.contains("/skills undo"));
    }

    #[test]
    fn background_work_commands_read_their_words() {
        assert_eq!(
            parse("/send", false),
            Err("Type the task after /send.".into())
        );
        assert_eq!(
            parse("/send audit the logs", false),
            Ok(Action::Op(Op::Send("audit the logs".into())))
        );
        assert_eq!(
            parse("/background", false),
            Ok(Action::Op(Op::Bg(String::new())))
        );
        assert_eq!(
            parse("/bg stop", false),
            Ok(Action::Op(Op::Bg("stop".into())))
        );
        assert_eq!(
            parse("/bg", true),
            Err("/bg works on your computer.".into())
        );
        assert_eq!(
            parse("/loop every day at 9 summarize my inbox", false),
            Ok(Action::Effect(Effect::Loop {
                seed: "every day at 9 summarize my inbox".into()
            }))
        );
        assert_eq!(
            parse("/loop", false),
            Ok(Action::Effect(Effect::Open {
                view: "automations"
            }))
        );
        assert_eq!(
            parse("/consult", false),
            Err("Type the question after /consult.".into())
        );
        assert_eq!(
            parse("/consult tabs or spaces", false),
            Ok(Action::Op(Op::Consult("tabs or spaces".into())))
        );
    }

    #[test]
    fn view_and_routing_commands_open_what_the_cabin_opens() {
        let open = |view| Ok(Action::Effect(Effect::Open { view }));
        assert_eq!(parse("/board", false), open("workboard"));
        assert_eq!(parse("/inspect", false), open("connectors"));
        assert_eq!(parse("/doctor", false), open("connectors"));
        assert_eq!(parse("/hooks", false), open("connectors"));
        assert_eq!(parse("/mcps", false), open("connectors"));
        assert_eq!(parse("/hub", false), open("devices"));
        assert_eq!(parse("/update", false), open("updates"));
        assert_eq!(parse("/resume", false), Ok(Action::Op(Op::Sessions)));
        assert_eq!(parse("/palette", true), Ok(Action::Effect(Effect::Palette)));
        assert_eq!(
            parse("/show-plan", false),
            Ok(Action::Effect(Effect::ViewPlan))
        );
        for line in ["/auto", "/always-approve", "/yolo"] {
            assert_eq!(
                parse(line, false),
                Ok(Action::Effect(Effect::OpenNote {
                    view: "settings",
                    text: PERMISSION_IN_SETTINGS.into()
                })),
                "{line}"
            );
        }
        assert_eq!(parse("/diagnose", false), Ok(Action::Op(Op::Diagnose)));
        assert_eq!(
            parse("/diagnose", true),
            Err("/diagnose works on your computer.".into())
        );
        assert_eq!(parse("/fix", false), Ok(Action::Op(Op::Fix)));
        assert_eq!(parse("/host", false), Ok(Action::Op(Op::HostStatus)));
        assert_eq!(
            parse("/goal ship the harbor", false),
            Ok(Action::Op(Op::Goal("ship the harbor".into())))
        );
    }

    #[test]
    fn the_browser_cant_open_devices() {
        assert_eq!(
            parse("/hub", true),
            Err("/hub works on your computer.".into())
        );
        let hit = hits("/hub", true)
            .into_iter()
            .find(|h| h.cmd == "/hub")
            .expect("hub row");
        assert_eq!(hit.disabled.as_deref(), Some(ON_YOUR_COMPUTER));
    }

    #[test]
    fn the_browser_schedules_and_is_refused_the_desktop_only_commands() {
        assert_eq!(
            parse("/loop every day at 9 summarize my inbox", true),
            Ok(Action::Effect(Effect::Loop {
                seed: "every day at 9 summarize my inbox".into()
            }))
        );
        assert_eq!(
            parse("/loop", true),
            Ok(Action::Effect(Effect::Open {
                view: "automations"
            }))
        );
        assert_eq!(
            parse("/board", true),
            Ok(Action::Effect(Effect::Open { view: "workboard" }))
        );
        for (line, word) in [
            ("/send audit the logs", "/send"),
            ("/bg stop", "/bg"),
            ("/background index the repo", "/bg"),
            ("/goal ship the harbor", "/goal"),
            ("/fix", "/fix"),
            ("/host", "/host"),
            ("/update", "/update"),
        ] {
            assert_eq!(
                parse(line, true),
                Err(format!("{word} works on your computer.")),
                "{line}"
            );
            let hit = hits(word, true)
                .into_iter()
                .find(|h| h.cmd == word)
                .expect(word);
            assert_eq!(hit.disabled.as_deref(), Some(ON_YOUR_COMPUTER), "{word}");
        }
    }

    #[test]
    fn retired_cli_features_answer_in_the_cabins_words() {
        for line in ["/workflow", "/workflows", "/workflow pause nightly"] {
            assert_eq!(
                parse(line, false),
                Ok(Action::Effect(Effect::Notice {
                    text: "Workflows were a grok CLI feature and are not in this app".into()
                })),
                "{line}"
            );
        }
        assert_eq!(
            parse("/worktree", false),
            Ok(Action::Effect(Effect::Notice {
                text: "There is no /worktree command. Chats run in the bound project folder; \
                       only helpers work in worktrees of their own"
                    .into()
            }))
        );
    }

    #[test]
    fn a_dollar_or_sh_line_is_one_shell_line_on_this_computer() {
        assert_eq!(command_word("$ git status").as_deref(), Some("/sh"));
        assert_eq!(command_word("  $ ls").as_deref(), Some("/sh"));
        for message in ["$5 is cheap", "$ ", "$  ls", "$", "costs $ 5"] {
            assert_eq!(command_word(message), None, "{message:?}");
        }
        for line in ["$ git status", "/sh git status", "/SH   git status  "] {
            assert_eq!(
                parse(line, false),
                Ok(Action::Shell("git status".into())),
                "{line}"
            );
        }
        assert_eq!(
            parse("/sh", false),
            Err("Type the command after /sh.".into())
        );
        assert_eq!(
            parse("/sh   ", false),
            Err("Type the command after /sh.".into())
        );
        assert_eq!(
            parse("/sh ls", true),
            Err("/sh works on your computer.".into())
        );
        assert_eq!(parse("$ ls", true), Err("That isn't a command.".into()));
        // No yes word: the line is checked as typed, every word of it.
        assert_eq!(
            parse("/sh --yes rm -rf build", false),
            Ok(Action::Shell("--yes rm -rf build".into()))
        );
        assert_eq!(
            parse("/sh rm x yes", false),
            Ok(Action::Shell("rm x yes".into()))
        );
        let hit = |remote| {
            hits("/sh", remote)
                .into_iter()
                .find(|h| h.cmd == "/sh")
                .expect("/sh")
        };
        assert_eq!(hit(true).disabled.as_deref(), Some(ON_YOUR_COMPUTER));
        assert_eq!(hit(false).disabled, None);
        assert!(help().contains("/sh — Run a shell line in the project folder"));
        // A shell line on its own never reaches memory or the workspace.
        assert_eq!(
            apply(Action::Shell("ls".into()), std::path::Path::new(".")),
            Err("A shell line needs this computer's project folder.".into())
        );
    }

    #[test]
    fn sync_and_inhabit_ask_this_computers_hub() {
        assert_eq!(parse("/sync", false), Ok(Action::Hub(HubSend::Sync)));
        assert_eq!(
            parse("/sync now", false),
            Err("Type /sync on its own.".into())
        );
        assert_eq!(
            parse("/inhabit  Desk PC ", false),
            Ok(Action::Hub(HubSend::Inhabit {
                peer: "Desk PC".into()
            }))
        );
        assert_eq!(
            parse("/inhabit", false),
            Err("Type the name of a paired computer after /inhabit.".into())
        );
        for cmd in ["/sync", "/inhabit"] {
            let hit = |remote| {
                hits(cmd, remote)
                    .into_iter()
                    .find(|h| h.cmd == cmd)
                    .expect(cmd)
            };
            assert_eq!(hit(false).disabled, None, "{cmd}");
            assert_eq!(
                hit(true).disabled.as_deref(),
                Some(ON_YOUR_COMPUTER),
                "{cmd}"
            );
            assert_eq!(
                parse(&format!("{cmd} desk"), true),
                Err(format!("{cmd} works on your computer.")),
                "{cmd}"
            );
        }
        assert!(help().contains("/sync — Sync with paired devices over encrypted mesh"));
        assert!(help().contains("/inhabit — Hand your soul, skills and goal to a paired computer"));
        assert_eq!(
            apply(Action::Hub(HubSend::Sync), std::path::Path::new(".")),
            Err("That needs this computer's hub.".into())
        );
        // What goes keeps its wire shape.
        assert_eq!(
            serde_json::to_value(HubSend::Inhabit { peer: "d-1".into() }).unwrap(),
            serde_json::json!({ "what": "inhabit", "peer": "d-1" })
        );
        assert_eq!(
            serde_json::from_value::<HubSend>(serde_json::json!({ "what": "sync" })).unwrap(),
            HubSend::Sync
        );
    }

    #[test]
    fn the_scope_commands_are_runnable_rows() {
        for cmd in [
            "/send",
            "/bg",
            "/loop",
            "/board",
            "/goal",
            "/fix",
            "/diagnose",
            "/consult",
            "/inspect",
            "/hooks",
            "/workflow",
            "/view-plan",
            "/always-approve",
            "/auto",
            "/hub",
            "/host",
            "/update",
            "/palette",
        ] {
            let hit = hits(cmd, false)
                .into_iter()
                .find(|h| h.cmd == cmd)
                .expect(cmd);
            assert_eq!(hit.disabled, None, "{cmd}");
        }
        assert!(help().contains("/palette — Command palette"));
        assert!(
            !help().contains("/worktree"),
            "it only answers that it's gone"
        );
        assert!(hits("/worktree", false)
            .iter()
            .all(|h| h.cmd != "/worktree"));
    }

    #[test]
    fn imagine_journal_learn_mcps_plugins_and_resume_run_here() {
        let open = |view| Ok(Action::Effect(Effect::Open { view }));
        assert_eq!(
            parse("/imagine", false),
            Ok(Action::Effect(Effect::Imagine {
                media: "image",
                prompt: String::new()
            }))
        );
        assert_eq!(
            parse("/imagine a snowy cabin", false),
            Ok(Action::Effect(Effect::Imagine {
                media: "image",
                prompt: "a snowy cabin".into()
            }))
        );
        assert_eq!(
            parse("/imagine-video waves", false),
            Ok(Action::Effect(Effect::Imagine {
                media: "video",
                prompt: "waves".into()
            }))
        );
        assert_eq!(
            cmds(&hits("/imag", false)),
            vec!["/imagine", "/imagine-video"]
        );
        assert_eq!(parse("/journal", false), open("journal"));
        assert_eq!(parse("/learn", false), Ok(Action::Op(Op::Learn)));
        assert_eq!(parse("/LEARN now", false), Ok(Action::Op(Op::Learn)));
        assert_eq!(parse("/mcps", false), open("connectors"));
        assert_eq!(parse("/marketplace", false), open("connectors"));
        assert_eq!(
            parse("/plugins", false),
            Ok(Action::Effect(Effect::OpenSection { section: "labs" }))
        );
        assert_eq!(
            parse("/plugins", true),
            Err("/plugins works on your computer.".into())
        );
        let mid = nyx_core::local_setup::model_by_id("gemma-4-e4b-it-abliterated-q4_k").unwrap();
        let get = Ok(Action::Effect(Effect::DownloadModel {
            id: mid.id.into(),
            name: mid.name.into(),
        }));
        assert_eq!(
            parse("/download gemma-4-e4b-it-abliterated-q4_k", false),
            get
        );
        assert_eq!(
            parse(&format!("/download {}", mid.name.to_uppercase()), false),
            get
        );
        assert_eq!(
            parse("/download", false),
            Ok(Action::Effect(Effect::OpenSection { section: "localAi" }))
        );
        assert_eq!(
            parse("/download nope-7b", false),
            Err("nope-7b isn't in the model list. /download alone opens Download models.".into())
        );
        assert_eq!(
            parse("/download gemma-4-e4b-it-abliterated-q4_k", true),
            Err("/download works on your computer.".into())
        );
        assert_eq!(parse("/resume", false), Ok(Action::Op(Op::Sessions)));
        for word in [
            "/imagine",
            "/imagine-video",
            "/journal",
            "/learn",
            "/mcps",
            "/plugins",
            "/resume",
        ] {
            let row = hits(word, false)
                .into_iter()
                .find(|h| h.cmd == word)
                .unwrap_or_else(|| panic!("{word} is listed"));
            assert_eq!(row.disabled, None, "{word}");
        }
        let reflect = hits("/learn", false)
            .into_iter()
            .find(|h| h.cmd == "/learn reflect")
            .expect("/learn reflect is listed");
        assert_eq!(reflect.disabled, None);
        let direct_reflect = hits("/reflect", false)
            .into_iter()
            .find(|h| h.cmd == "/reflect")
            .expect("/reflect is listed");
        assert_eq!(direct_reflect.disabled, None);
        let help = help();
        assert!(help.contains("/imagine — Make an image in chat"));
        assert!(help.contains("/journal — Open the decision journal"));
        assert!(help
            .contains("/learn — Reflect chat, or build a skill from a URL, folder, PDF, or chat"));
        assert!(help.contains("/mcps — Open Connectors"));
        assert!(help.contains("/plugins — Open Plugins"));
        assert!(help.contains("/resume — Open History"));
        assert!(!help.contains("/learn reflect"));
        assert_eq!(
            parse("/learn chat", false),
            Ok(Action::Op(Op::LearnSkill("chat".into())))
        );
        assert_eq!(
            parse("/learn https://example.com/docs", false),
            Ok(Action::Op(Op::LearnSkill(
                "https://example.com/docs".into()
            )))
        );
        assert_eq!(
            parse("/learn --save 2", false),
            Ok(Action::Op(Op::LearnSkill("--save 2".into())))
        );
    }

    fn hits_home(
        name: &str,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        nyx_agent::perm::ConfigGuard,
    ) {
        let root = std::env::temp_dir().join(format!(
            "grokhub-shell-slash-hits-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (config, ws) = (root.join("cfg"), root.join("ws"));
        std::fs::create_dir_all(&config).expect("cfg");
        std::fs::create_dir_all(&ws).expect("ws");
        let guard = nyx_agent::perm::ConfigGuard::set(&config);
        (config, ws, guard)
    }

    #[test]
    fn chat_skills_are_listed_in_chat_not_code_and_removed_ones_drop_out() {
        let (config, ws, _guard) = hits_home("chat-skills");
        let chat_ctx = HitsCtx {
            config_dir: &config,
            workspace: &ws,
            home: None,
            code_session: false,
        };
        let code_ctx = HitsCtx {
            code_session: true,
            ..chat_ctx
        };
        assert_eq!(
            cmds(&hits_with("/game", false, Some(chat_ctx))),
            vec!["/game-master"]
        );
        assert_eq!(
            cmds(&hits_with("/game", false, Some(code_ctx))),
            Vec::<&str>::new()
        );
        assert_eq!(
            cmds(&hits_with("/summ", false, Some(chat_ctx))),
            vec!["/summarize"]
        );
        assert_eq!(
            cmds(&hits_with("/trip", false, Some(chat_ctx))),
            vec!["/trip-planner"]
        );
        assert_eq!(
            cmds(&hits_with("/trip", false, Some(code_ctx))),
            Vec::<&str>::new()
        );
        assert_eq!(
            cmds(&hits_with("/roast", false, Some(chat_ctx))),
            vec!["/roast-and-banter"]
        );
        crate::skills::remove_chat(&config, &ws, None, "game-master").expect("remove");
        assert_eq!(
            cmds(&hits_with("/game", false, Some(chat_ctx))),
            Vec::<&str>::new()
        );
        crate::skills::restore_chat(&config, &ws, None, "game-master").expect("restore");
        assert_eq!(
            cmds(&hits_with("/game", false, Some(chat_ctx))),
            vec!["/game-master"]
        );
    }

    #[test]
    fn hits_list_synced_skills_in_code_and_gate_vstack_out_of_chat() {
        let (config, ws, _guard) = hits_home("skills");
        let chat_ctx = HitsCtx {
            config_dir: &config,
            workspace: &ws,
            home: None,
            code_session: false,
        };
        let code_ctx = HitsCtx {
            config_dir: &config,
            workspace: &ws,
            home: None,
            code_session: true,
        };

        // Normal Chat: /vstack, /vstack-help, /viper-mode, /qa-walkthrough, /arena, /architect,
        // and /backend-dev are absent from the command list and autocomplete.
        let chat_all = hits_with("/", false, Some(chat_ctx));
        let chat_all_cmds = cmds(&chat_all);
        for forbidden in [
            "/vstack",
            "/vstack-help",
            "/viper-mode",
            "/qa-walkthrough",
            "/arena",
            "/architect",
            "/backend-dev",
        ] {
            assert!(
                !chat_all_cmds.contains(&forbidden),
                "normal Chat must not list {forbidden}: {chat_all_cmds:?}"
            );
        }
        assert_eq!(
            cmds(&hits_with("/vstack", false, Some(chat_ctx))),
            Vec::<&str>::new()
        );
        assert_eq!(
            cmds(&hits_with("/qa", false, Some(chat_ctx))),
            Vec::<&str>::new()
        );
        assert_eq!(
            cmds(&hits_with("/backend", false, Some(chat_ctx))),
            Vec::<&str>::new()
        );
        // Non-coding commands stay available in Chat.
        for kept in [
            "/help",
            "/new",
            "/clear",
            "/remember",
            "/memory",
            "/imagine",
        ] {
            assert!(
                chat_all_cmds.contains(&kept),
                "normal Chat must keep {kept}: {chat_all_cmds:?}"
            );
        }

        // Code session: /vstack and all vstack coding skills are present in the command list.
        let code_vstack = hits_with("/vstack", false, Some(code_ctx));
        assert!(
            cmds(&code_vstack).contains(&"/vstack"),
            "expected /vstack in Code: {code_vstack:?}"
        );
        assert!(
            cmds(&code_vstack).contains(&"/vstack-help"),
            "expected /vstack-help in Code: {code_vstack:?}"
        );
        let qa = hits_with("/qa", false, Some(code_ctx));
        assert!(
            cmds(&qa).contains(&"/qa-walkthrough"),
            "expected /qa-walkthrough in {qa:?}"
        );
        let ar = hits_with("/ar", false, Some(code_ctx));
        assert!(cmds(&ar).contains(&"/arena"), "expected /arena in {ar:?}");
        assert!(
            cmds(&ar).contains(&"/architect"),
            "expected /architect in {ar:?}"
        );

        // Built-in /backend-dev stays a single SHELL_SLASH row in Code (no bundle dup).
        let be = hits_with("/backend", false, Some(code_ctx));
        assert_eq!(
            be.iter().filter(|h| h.cmd == "/backend-dev").count(),
            1,
            "{be:?}"
        );

        // A user's own non-coding Cabin skill stays available in normal Chat unless switched off.
        let custom_dir = config.join("skills").join("daily-brief");
        std::fs::create_dir_all(&custom_dir).expect("dir");
        std::fs::write(
            custom_dir.join("SKILL.md"),
            "---\nname: daily-brief\ndescription: Summarize my morning notes\n---\n\n# daily-brief\n",
        )
        .expect("skill");
        let custom_chat = hits_with("/daily", false, Some(chat_ctx));
        assert_eq!(cmds(&custom_chat), vec!["/daily-brief"]);

        let off_dir = config.join("skills").join("off-skill");
        std::fs::create_dir_all(&off_dir).expect("dir");
        std::fs::write(
            off_dir.join("SKILL.md"),
            "---\nname: off-skill\ndescription: Switched off skill\n---\n\n# off-skill\n\n## Steps\nnone\n",
        )
        .expect("skill");
        nyx_agent::set_skill_off_in(&config.join("skills"), "off-skill", true).expect("off");
        let off = hits_with("/off", false, Some(code_ctx));
        assert!(
            !cmds(&off).contains(&"/off-skill"),
            "disabled skill must not appear: {off:?}"
        );
        let _ = std::fs::remove_dir_all(config.parent().expect("root"));
    }

    #[test]
    fn diff_and_commit_aliases_are_disabled_without_project_and_enabled_in_project_chat() {
        let dir = std::env::temp_dir().join(format!("slash-proj-act-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let plain = HitsCtx {
            config_dir: &dir,
            workspace: &dir,
            home: None,
            code_session: false,
        };
        let code = HitsCtx {
            code_session: true,
            ..plain
        };

        for cmd in ["/diff", "/commit", "/changes", "/ship"] {
            let no_proj = hits_with(cmd, false, Some(plain));
            let hit = no_proj.iter().find(|h| h.cmd == cmd).expect("row");
            assert_eq!(hit.disabled.as_deref(), Some(ATTACH_PROJECT_FIRST));

            let with_proj = hits_with(cmd, false, Some(code));
            let hit_on = with_proj.iter().find(|h| h.cmd == cmd).expect("row");
            assert_eq!(hit_on.disabled, None);
            assert!(hit_on.run_on_pick);

            assert_eq!(parse(cmd, false), Err(ATTACH_PROJECT_FIRST.into()));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
