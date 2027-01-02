//! Chats on the user's own Claude plan (`nyx_agent::claude_plan`):
//! whether Settings allowed it, and which chats the user moved to it in their
//! own words ("from now on, use Claude"; see [`steer`]), in
//! `{config}/claude-plan-chats.json`. There is no switch for it. No
//! credential is ever kept here; Claude Code signs itself in.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nyx_agent::claude_plan::stream::Headroom;
use nyx_agent::claude_plan::{self, ClaudePlan};
use serde::{Deserialize, Serialize};

const FILE: &str = "claude-plan-chats.json";

pub const NOT_ALLOWED: &str =
    "Allow chats on your Claude plan in Settings → AI models → Claude (your plan) first.";
pub const NO_CLI: &str = "This chat runs on your Claude plan, but Claude Code didn't answer on this computer, so nothing was sent. Settings → AI models → Claude (your plan) shows what's wrong.";
pub const SIGNED_OUT: &str = "This chat runs on your Claude plan, but Claude Code isn't signed in, so nothing was sent. In a terminal, run claude auth login, then send again.";
pub const NO_SIDE: &str =
    "Side answers don't run on Claude (your plan) yet. Ask it in the chat instead.";
pub const NOT_PLAN: &str = "This chat runs on your Claude plan, but Claude Code is signed in another way now, so nothing was sent. Sign in with your plan (claude auth login), or tell this chat \"stop using Claude\".";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeChats {
    /// Settings' Allow for chats on the plan.
    pub allowed: bool,
    /// The chats moved to it by the user's words, by conversation id.
    pub chats: Vec<String>,
    /// The chat list was set by words. Without it the list came from the
    /// old tab menu switch, so it reads as empty: those chats are back on Auto.
    #[serde(default)]
    pub by_words: bool,
    /// Each chat's Claude Code session and the folder it lives under, so
    /// the chat goes on with it after the app restarts.
    #[serde(default)]
    pub sessions: BTreeMap<String, SavedSession>,
    /// The plan's newest limit reading from a chat turn, for Settings.
    #[serde(default)]
    pub headroom: Option<SeenHeadroom>,
}

/// A limit reading and when it came (Unix seconds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeenHeadroom {
    #[serde(flatten)]
    pub reading: Headroom,
    pub seen_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSession {
    pub id: String,
    pub cwd: PathBuf,
    /// How many of the chat's saved messages the session has seen. `None`
    /// for a session saved before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<usize>,
}

/// What decides, besides its words, whether a turn of a chat on the plan
/// stays there.
#[derive(Debug, Clone, Default)]
pub struct TurnContext {
    /// Earlier user messages of the chat, oldest first.
    pub prior_user: Vec<String>,
    /// Claude answered the chat's last turn.
    pub after_plan: bool,
    /// The turn carries a file or a picture.
    pub attached: bool,
    /// The turn carries a picture.
    pub image: bool,
    /// The chat works on a project.
    pub project: bool,
    /// The turn says yes to a step Claude's last turn was refused.
    pub agrees: bool,
}

impl TurnContext {
    /// The chat's history as saved, so it holds after a restart too.
    pub fn read(dir: &Path, id: &str) -> Self {
        let Ok(info) = nyx_agent::load_session(id) else {
            return Self::default();
        };
        let input = info.input();
        let said = nyx_agent::message_pairs(&info).len();
        let after_plan = read(dir)
            .sessions
            .get(id)
            .is_some_and(|saved| match saved.seen {
                Some(seen) => seen > 0 && seen == said,
                None => info.model == claude_plan::engine::MODEL,
            });
        Self {
            prior_user: nyx_agent::route::action_intent::prior_user_texts(&input, input.len()),
            after_plan,
            ..Self::default()
        }
    }
}

/// A short reply that agrees to, picks from or goes on with what the last
/// turn said: "yes", "option 2", "undo that".
pub fn follows_up(text: &str) -> bool {
    const AGREE: &[&str] = &[
        "yes",
        "yep",
        "yeah",
        "yup",
        "yea",
        "ya",
        "y",
        "sure",
        "ok",
        "okay",
        "k",
        "alright",
        "absolutely",
        "definitely",
        "certainly",
        "correct",
        "confirm",
        "confirmed",
        "approve",
        "approved",
        "affirmative",
        "agreed",
        "lgtm",
        "proceed",
        "continue",
        "resume",
        "retry",
        "redo",
        "undo",
        "revert",
        "rollback",
        "apply",
        "implement",
        "both",
        "neither",
        "next",
        "why",
        "again",
        "explain",
        "no",
        "nope",
    ];
    const LEAD: &[&str] = &["please", "pls", "oh", "well", "and", "then", "now", "just"];
    const PHRASES: &[&str] = &[
        "go ahead",
        "is it fixed",
        "is it done",
        "did it work",
        "what happened",
        "what now",
        "what else",
        "whats next",
        "go on",
        "go for it",
        "go with",
        "go back",
        "keep going",
        "carry on",
        "do it",
        "do that",
        "do this",
        "do so",
        "do the",
        "do both",
        "lets do",
        "lets go",
        "make it",
        "make that",
        "make the change",
        "sounds good",
        "sounds great",
        "sounds right",
        "that works",
        "works for me",
        "looks good",
        "of course",
        "try again",
        "try it",
        "try that",
        "try the",
        "one more",
        "roll back",
        "run it",
        "run that",
        "fix it",
        "fix that",
        "ship it",
        "push it",
        "commit it",
        "send it",
        "delete it",
        "remove it",
        "use it",
        "use that",
        "use the",
        "start it",
        "get it done",
        "have at it",
        "what about",
        "how about",
        "same for",
        "same thing",
        "the first",
        "the second",
        "the third",
        "the last",
        "the other",
        "first one",
        "second one",
        "third one",
        "that one",
        "this one",
        "all right",
    ];
    const PICKS: &[&str] = &["option", "choice", "number", "approach", "step"];
    let lower = text.to_lowercase().replace(['\'', '\u{2019}'], "");
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() || words.len() > 8 {
        return false;
    }
    let from = words
        .iter()
        .position(|w| !LEAD.contains(w))
        .unwrap_or(words.len());
    let rest = &words[from..];
    let Some(first) = rest.first() else {
        // "please" alone agrees too.
        return words.iter().any(|w| matches!(*w, "please" | "pls"));
    };
    let numbered = |w: &str| w.len() <= 2 && w.chars().all(|c| c.is_ascii_digit());
    let joined = format!("{} ", rest.join(" "));
    AGREE.contains(first)
        || PHRASES.iter().any(|p| joined.starts_with(&format!("{p} ")))
        || (rest.len() == 1 && numbered(first))
        || (PICKS.contains(first) && rest.get(1).is_some_and(|w| numbered(w) || w.len() == 1))
}

/// One writer at a time, so two quick switches don't drop one.
static LOCK: Mutex<()> = Mutex::new(());

pub fn read(dir: &Path) -> ClaudeChats {
    let mut chats: ClaudeChats = std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    if !chats.by_words {
        chats.chats.clear();
        chats.by_words = true;
    }
    chats
}

/// Words that move a chat onto the plan from its next turn on.
const ONTO_PLAN: &[&str] = &[
    "from now on, use claude",
    "from now on use claude",
    "use my claude plan",
    "switch this chat to claude",
    "run this chat on claude",
];

/// Words that move a chat back to Auto.
const OFF_PLAN: &[&str] = &[
    "stop using claude",
    "switch this chat off claude",
    "back to auto",
];

/// What the user's words in a turn do to the chat: `Some(true)` moves it
/// onto the plan, `Some(false)` back to Auto, `None` leaves it as it is.
pub fn steer(text: &str) -> Option<bool> {
    let words = text.to_lowercase().replace('\u{2019}', "'");
    if OFF_PLAN.iter().any(|p| words.contains(p)) {
        Some(false)
    } else if ONTO_PLAN.iter().any(|p| words.contains(p)) {
        Some(true)
    } else {
        None
    }
}

fn change(
    dir: &Path,
    edit: impl FnOnce(&mut ClaudeChats) -> Result<(), String>,
) -> Result<ClaudeChats, String> {
    let _held = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut chats = read(dir);
    edit(&mut chats)?;
    let body = serde_json::to_vec_pretty(&chats).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't save: {e}"))?;
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, body).map_err(|e| format!("Couldn't save: {e}"))?;
    std::fs::rename(&tmp, dir.join(FILE)).map_err(|e| format!("Couldn't save: {e}"))?;
    Ok(chats)
}

/// Settings' Allow, or its revoke. Revoking moves every chat back to the
/// app's own models, so allowing again later switches none on by itself.
pub fn set_allowed(dir: &Path, on: bool) -> Result<ClaudeChats, String> {
    change(dir, |chats| {
        chats.allowed = on;
        if !on {
            chats.chats.clear();
            chats.sessions.clear();
            chats.headroom = None;
        }
        Ok(())
    })
}

/// Move a chat onto the plan or back to Auto, from the user's words.
pub fn set_chat(dir: &Path, id: &str, on: bool) -> Result<ClaudeChats, String> {
    change(dir, |chats| {
        if on && !chats.allowed {
            return Err(NOT_ALLOWED.into());
        }
        chats.chats.retain(|c| c != id);
        if on {
            chats.chats.push(id.to_string());
        } else {
            // Turns on the app's own models come next, which that Claude Code
            // session never saw: switching back on starts a new one.
            chats.sessions.remove(id);
        }
        Ok(())
    })
}

/// The Claude Code session this chat goes on with in `cwd`, if it has one.
pub fn session_of(dir: &Path, id: &str, cwd: &Path) -> Option<String> {
    read(dir)
        .sessions
        .get(id)
        .filter(|saved| saved.cwd == cwd)
        .map(|saved| saved.id.clone())
}

/// Keeps the session a turn started or went on with. A chat no longer on
/// the plan keeps none.
pub fn remember_session(dir: &Path, id: &str, session: &str, cwd: &Path) -> Result<(), String> {
    if read(dir)
        .sessions
        .get(id)
        .is_some_and(|s| s.id == session && s.cwd == cwd)
    {
        return Ok(());
    }
    change(dir, |chats| {
        if chats.chats.iter().any(|c| c == id) {
            chats.sessions.insert(
                id.to_string(),
                SavedSession {
                    id: session.to_string(),
                    cwd: cwd.to_path_buf(),
                    seen: None,
                },
            );
        }
        Ok(())
    })
    .map(|_| ())
}

/// Keeps how many of the chat's saved messages `session` has seen.
pub fn remember_seen(dir: &Path, id: &str, session: &str, seen: usize) -> Result<(), String> {
    change(dir, |chats| {
        if let Some(saved) = chats.sessions.get_mut(id).filter(|s| s.id == session) {
            saved.seen = Some(seen);
        }
        Ok(())
    })
    .map(|_| ())
}

/// The chat's saved messages that the session its next turn in `cwd` runs
/// on hasn't seen: those answered elsewhere since its last turn, or all of
/// them when that turn starts a new session.
pub fn missed(dir: &Path, id: &str, cwd: &Path) -> Vec<(String, String)> {
    let from = match read(dir).sessions.get(id).filter(|s| s.cwd == cwd) {
        Some(saved) => match saved.seen {
            Some(seen) => seen,
            None => return Vec::new(),
        },
        None => 0,
    };
    let Ok(info) = nyx_agent::load_session(id) else {
        return Vec::new();
    };
    let said = nyx_agent::message_pairs(&info);
    // Fewer messages than seen: a compaction folded them into a summary.
    let from = if from > said.len() { 0 } else { from };
    said.into_iter()
        .skip(from)
        .map(|(role, text)| (role, nyx_core::redact_secret_words(&text)))
        .collect()
}

/// Keeps a turn's limit reading for Settings, while chats are allowed.
/// `seen_at` is when Claude Code sent it: chats run side by side, so one
/// that ends later with an older reading leaves the newer one in place.
pub fn remember_headroom(dir: &Path, reading: Headroom, seen_at: u64) -> Result<(), String> {
    change(dir, |chats| {
        let newer = chats.headroom.as_ref().is_none_or(|h| h.seen_at <= seen_at);
        if chats.allowed && newer {
            chats.headroom = Some(SeenHeadroom { reading, seen_at });
        }
        Ok(())
    })
    .map(|_| ())
}

/// A message was deleted from this chat: Claude Code's session still holds
/// it, so the next turn starts a new session rather than bring it back.
pub fn forget_session(dir: &Path, id: &str) -> Result<(), String> {
    if !read(dir).sessions.contains_key(id) {
        return Ok(());
    }
    change(dir, |chats| {
        chats.sessions.remove(id);
        Ok(())
    })
    .map(|_| ())
}

/// These chats were deleted: they're no longer switched or kept.
pub fn forget_chats(dir: &Path, ids: &[String]) {
    let held = read(dir);
    if !ids
        .iter()
        .any(|id| held.chats.contains(id) || held.sessions.contains_key(id))
    {
        return;
    }
    let _ = change(dir, |chats| {
        chats.chats.retain(|c| !ids.contains(c));
        chats.sessions.retain(|c, _| !ids.contains(c));
        Ok(())
    });
}

/// This chat was switched to the plan, and Settings still allows it.
pub fn is_on(dir: &Path, id: &str) -> bool {
    let chats = read(dir);
    chats.allowed && chats.chats.iter().any(|c| c == id)
}

/// How this chat's next turn runs: `None` on the app's own models, the CLI
/// when it's switched to the plan and Claude Code is signed in with one,
/// and why not otherwise. Checked every turn from the chat's folder, so a
/// sign-out or a switch to an API key (the user's or the project's Claude
/// Code settings) sends nothing rather than billing somewhere else.
pub fn turn_cli(dir: &Path, id: &str, workspace: &Path) -> Option<Result<PathBuf, String>> {
    if !is_on(dir, id) || nyx_agent::route::user_bench::load(dir).blocks_claude_plan() {
        return None;
    }
    Some(plan_cli(claude_plan::find(), |cli| {
        claude_plan::detect_in(cli, workspace)
    }))
}

fn plan_cli(cli: Option<PathBuf>, detect: impl Fn(&Path) -> ClaudePlan) -> Result<PathBuf, String> {
    let cli = cli.ok_or(NO_CLI)?;
    match detect(&cli) {
        ClaudePlan::Plan { .. } => Ok(cli),
        ClaudePlan::SignedOut { .. } => Err(SIGNED_OUT.into()),
        ClaudePlan::OtherBilling { .. } => Err(NOT_PLAN.into()),
        ClaudePlan::Missing | ClaudePlan::NoAnswer => Err(NO_CLI.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gh-claude-chats-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_chat_switches_on_only_once_settings_allowed_it() {
        let dir = scratch("allow");
        let empty = ClaudeChats {
            by_words: true,
            ..ClaudeChats::default()
        };
        assert_eq!(read(&dir), empty);
        assert_eq!(set_chat(&dir, "chat-a", true), Err(NOT_ALLOWED.to_string()));
        assert_eq!(turn_cli(&dir, "chat-a", &dir), None);

        set_allowed(&dir, true).unwrap();
        set_chat(&dir, "chat-a", true).unwrap();
        set_chat(&dir, "chat-a", true).unwrap();
        let both = set_chat(&dir, "chat-b", true).unwrap();
        assert_eq!(
            both,
            ClaudeChats {
                allowed: true,
                chats: vec!["chat-a".into(), "chat-b".into()],
                by_words: true,
                sessions: BTreeMap::new(),
                headroom: None,
            }
        );
        assert_eq!(read(&dir), both);
        assert_eq!(
            set_chat(&dir, "chat-a", false).unwrap().chats,
            vec!["chat-b".to_string()]
        );
        assert!(is_on(&dir, "chat-b"));
        // Another chat never runs on the plan.
        assert_eq!(turn_cli(&dir, "chat-a", &dir), None);

        // Benching Claude skips Claude Plan CLI execution.
        let bench_cmd =
            nyx_agent::route::user_bench::parse_chat_command("stop using Claude").unwrap();
        nyx_agent::route::user_bench::apply_and_save(&dir, bench_cmd, 1).unwrap();
        assert_eq!(turn_cli(&dir, "chat-b", &dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_chat_goes_on_with_its_session_in_the_same_folder_only() {
        let dir = scratch("sessions");
        let (app, other) = (
            Path::new("/home/user/my-app"),
            Path::new("/home/user/other"),
        );
        set_allowed(&dir, true).unwrap();
        // Not on the plan: nothing kept.
        remember_session(&dir, "chat-a", "sid-1", app).unwrap();
        assert_eq!(session_of(&dir, "chat-a", app), None);

        set_chat(&dir, "chat-a", true).unwrap();
        remember_session(&dir, "chat-a", "sid-1", app).unwrap();
        assert_eq!(session_of(&dir, "chat-a", app), Some("sid-1".into()));
        assert_eq!(session_of(&dir, "chat-a", other), None);
        assert_eq!(session_of(&dir, "chat-b", app), None);

        // Switched off and on again: a new session.
        set_chat(&dir, "chat-a", false).unwrap();
        set_chat(&dir, "chat-a", true).unwrap();
        assert_eq!(session_of(&dir, "chat-a", app), None);

        remember_session(&dir, "chat-a", "sid-2", app).unwrap();
        set_allowed(&dir, false).unwrap();
        assert_eq!(read(&dir).sessions, BTreeMap::new());
    }

    #[test]
    fn messages_answered_elsewhere_are_missed_until_a_plan_turn_saw_them() {
        let dir = scratch("missed");
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        let app = Path::new("/home/user/my-app");
        let id = "shell-missed";
        let say = |ask: &str, reply: &str| {
            let item = |role: &str, text: &str| nyx_agent::InputItem::Message {
                role: role.into(),
                content: vec![nyx_agent::ContentPart::InputText(text.into())],
            };
            nyx_agent::record_turn(
                id,
                "/home/user/my-app",
                "grok",
                &[item("user", ask), item("assistant", reply)],
                &nyx_agent::Usage::default(),
                "",
                ask,
            )
            .unwrap();
        };
        let pair = |role: &str, text: &str| (role.to_string(), text.to_string());
        set_allowed(&dir, true).unwrap();
        set_chat(&dir, id, true).unwrap();
        assert!(missed(&dir, id, app).is_empty());

        say("hi", "hello");
        assert_eq!(
            missed(&dir, id, app),
            vec![pair("user", "hi"), pair("assistant", "hello")],
            "a new session has seen nothing"
        );
        assert!(!TurnContext::read(&dir, id).after_plan);

        say("fix the parser", "fixed");
        remember_session(&dir, id, "sid-1", app).unwrap();
        assert!(
            missed(&dir, id, app).is_empty(),
            "an older save says nothing"
        );
        remember_seen(&dir, id, "sid-1", 4).unwrap();
        remember_session(&dir, id, "sid-1", app).unwrap();
        assert!(missed(&dir, id, app).is_empty());
        let cx = TurnContext::read(&dir, id);
        assert!(cx.after_plan);
        assert_eq!(cx.prior_user, ["hi", "fix the parser"]);

        say("thanks", "anytime");
        assert_eq!(
            missed(&dir, id, app),
            vec![pair("user", "thanks"), pair("assistant", "anytime")]
        );
        assert!(!TurnContext::read(&dir, id).after_plan);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deleted_message_or_chat_lets_go_of_its_session() {
        let dir = scratch("forget");
        let app = Path::new("/home/user/my-app");
        set_allowed(&dir, true).unwrap();
        for id in ["chat-a", "chat-b", "chat-c"] {
            set_chat(&dir, id, true).unwrap();
            remember_session(&dir, id, &format!("sid-{id}"), app).unwrap();
        }
        forget_session(&dir, "chat-a").unwrap();
        assert_eq!(session_of(&dir, "chat-a", app), None);
        assert!(is_on(&dir, "chat-a"), "the chat stays on the plan");

        forget_chats(&dir, &["chat-b".to_string()]);
        assert!(!is_on(&dir, "chat-b"));
        assert_eq!(session_of(&dir, "chat-b", app), None);
        // A deleted chat's late turn doesn't bring it back.
        remember_session(&dir, "chat-b", "sid-late", app).unwrap();
        assert_eq!(session_of(&dir, "chat-b", app), None);
        assert_eq!(session_of(&dir, "chat-c", app), Some("sid-chat-c".into()));
    }

    #[test]
    fn a_chat_the_old_tab_menu_switched_is_back_on_auto_and_allow_stays() {
        let dir = scratch("old-store");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), r#"{"allowed":true,"chats":["chat-a"]}"#).unwrap();
        assert!(!is_on(&dir, "chat-a"));
        assert!(read(&dir).allowed);
        // A list set by words reads as saved.
        std::fs::write(
            dir.join(FILE),
            r#"{"allowed":true,"chats":["chat-a"],"byWords":true}"#,
        )
        .unwrap();
        assert!(is_on(&dir, "chat-a"));
    }

    #[test]
    fn words_move_a_chat_onto_the_plan_and_back() {
        assert_eq!(steer("From now on, use Claude for this"), Some(true));
        assert_eq!(steer("please use my Claude plan"), Some(true));
        assert_eq!(steer("Switch this chat to Claude"), Some(true));
        assert_eq!(steer("Stop using Claude."), Some(false));
        assert_eq!(steer("ok, back to auto"), Some(false));
        assert_eq!(steer("What does Claude think of Rust?"), None);
        assert_eq!(steer("use claude's api in my-app"), None);
    }

    fn week(used: u8) -> Headroom {
        Headroom {
            window: "seven_day".into(),
            used_pct: Some(used),
            resets_at: Some(1_795_341_600),
            limited: false,
        }
    }

    #[test]
    fn the_newest_limit_reading_is_kept_only_while_allowed() {
        let dir = scratch("headroom");
        remember_headroom(&dir, week(10), 1_000).unwrap();
        assert_eq!(read(&dir).headroom, None, "not allowed yet");

        set_allowed(&dir, true).unwrap();
        remember_headroom(&dir, week(43), 2_000).unwrap();
        remember_headroom(&dir, week(44), 3_000).unwrap();
        // A chat that ends later with a reading from before.
        remember_headroom(&dir, week(40), 2_500).unwrap();
        assert_eq!(
            read(&dir).headroom,
            Some(SeenHeadroom {
                reading: week(44),
                seen_at: 3_000
            })
        );
        let saved = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(
            saved.contains(r#""window": "seven_day""#) && saved.contains(r#""usedPct": 44"#),
            "{saved}"
        );
    }

    #[test]
    fn revoking_moves_every_chat_back() {
        let dir = scratch("revoke");
        set_allowed(&dir, true).unwrap();
        set_chat(&dir, "chat-a", true).unwrap();
        remember_headroom(&dir, week(43), 1_000).unwrap();
        assert_eq!(
            set_allowed(&dir, false).unwrap(),
            ClaudeChats {
                by_words: true,
                ..ClaudeChats::default()
            }
        );
        assert!(!is_on(&dir, "chat-a"));
        assert_eq!(set_allowed(&dir, true).unwrap().chats, Vec::<String>::new());
        assert_eq!(turn_cli(&dir, "chat-a", &dir), None);
    }

    #[test]
    fn a_turn_runs_only_while_claude_code_is_signed_in_with_a_plan() {
        let cli = || Some(PathBuf::from("/home/user/.local/bin/claude"));
        let v = || "2.1.325".to_string();
        assert_eq!(
            plan_cli(cli(), |_| ClaudePlan::Plan { version: v() }),
            Ok(PathBuf::from("/home/user/.local/bin/claude"))
        );
        assert_eq!(
            plan_cli(cli(), |_| ClaudePlan::SignedOut { version: v() }),
            Err(SIGNED_OUT.to_string())
        );
        assert_eq!(
            plan_cli(cli(), |_| ClaudePlan::OtherBilling {
                version: v(),
                method: "api_key".into()
            }),
            Err(NOT_PLAN.to_string())
        );
        assert_eq!(
            plan_cli(cli(), |_| ClaudePlan::NoAnswer),
            Err(NO_CLI.to_string())
        );
        assert_eq!(
            plan_cli(None, |_| ClaudePlan::Plan { version: v() }),
            Err(NO_CLI.to_string())
        );
    }
}
