//! Chat-only Hangout (Order 0.5): a greeting or banter answers as chat.
//!
//! A turn keeps its tools unless it is clearly small talk. When the model
//! calls a tool on a turn that was read as small talk, the run re-runs the
//! step with the tools on (see `run/mod.rs`); it is never refused. An identical
//! web_search / web_fetch / image_generate call in the same session reuses the
//! earlier result (see [`crate::perm::earlier_result`]).

use crate::brain::{is_picture_ask, is_video_ask, Brief, Intent};

/// Most words a rules-read chat line can have and still be banter.
const BANTER_WORDS_MAX: usize = 12;

/// Word starts that name work on the user's own PC, apps, accounts or setup.
/// A turn with one of them keeps its tools, whatever the Brief says.
const WORK_STEMS: &[&str] = &[
    "fix",
    "repair",
    "troubleshoot",
    "crash",
    "driver",
    "wifi",
    "network",
    "audio",
    "optimi",
    "connect",
    "configur",
    "mcp",
    "connector",
    "customi",
    "theme",
    "startup",
    "updat",
];

/// Phrases that name the same kind of work.
const WORK_PHRASES: &[&str] = &[
    "clean up", "cleanup", "set up", "setup", "hook up", "hookup",
];

/// Verbs / phrases that ask for a web lookup.
const SEARCH_ASK: &[&str] = &[
    "search",
    "google",
    "look up",
    "lookup",
    "look it up",
    "find online",
    "search for",
    "search the web",
    "web search",
];

/// Verbs that ask for a file or folder action.
const FILE_ASK: &[&str] = &[
    "read",
    "open",
    "list",
    "write",
    "edit",
    "create",
    "delete",
    "rename",
    "save",
    "grep",
    "find file",
    "show file",
    "show the file",
];

/// Nouns that make a file ask concrete.
const FILE_NOUN: &[&str] = &[
    "file",
    "files",
    "folder",
    "folders",
    "directory",
    "dir",
    "path",
    "note",
    "notes",
    "readme",
    "code",
    "script",
];

/// Verbs that ask for a shell command.
const COMMAND_ASK: &[&str] = &[
    "run",
    "execute",
    "shell",
    "terminal",
    "command",
    "bash",
    "powershell",
];

/// Words that ask for work on the user's own PC (apps and packages).
const PC_WORDS: &[&str] = &[
    "install",
    "uninstall",
    "reinstall",
    "winget",
    "brew",
    "homebrew",
    "flatpak",
    "snap",
    "chocolatey",
];

/// Phrases that put a task on the user's own computer.
const PC_PHRASES: &[&str] = &[
    "package manager",
    "microsoft store",
    "app store",
    "on my pc",
    "on my computer",
    "on my mac",
    "on my laptop",
    "on this pc",
    "on this computer",
    "work on the pc",
    "work on my pc",
];

/// True when the ask names an action that needs a tool: search, file, command,
/// PC task, or image.
pub fn asks_for_action(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    if t.is_empty() {
        return false;
    }
    if is_picture_ask(&t) || is_video_ask(&t) {
        return true;
    }
    if SEARCH_ASK.iter().any(|p| t.contains(p)) {
        return true;
    }
    if PC_PHRASES.iter().any(|p| t.contains(p))
        || WORK_PHRASES.iter().any(|p| t.contains(p))
        || t.split(|c: char| !c.is_alphanumeric())
            .any(|w| PC_WORDS.contains(&w) || WORK_STEMS.iter().any(|stem| w.starts_with(stem)))
    {
        return true;
    }
    if COMMAND_ASK.iter().any(|p| {
        t.contains(p)
            && (t.contains("command")
                || t.contains("shell")
                || t.contains("terminal")
                || t.contains("bash")
                || t.contains("powershell")
                || t.contains("script"))
    }) {
        return true;
    }
    let has_file_verb = FILE_ASK.iter().any(|p| t.contains(p));
    let has_file_noun = FILE_NOUN.iter().any(|p| t.contains(p));
    has_file_verb && has_file_noun
}

/// True when the first step may skip tools for `text`: a greeting, thanks or
/// laughter by its own words, or a short line the Brief rules (not a guess from
/// the local scorer or a model) read as chat.
fn is_banter(brief: &Brief, text: &str) -> bool {
    nyx_core::small_talk::is_small_talk(text)
        || (brief.by == "rules"
            && !text.trim().is_empty()
            && text.split_whitespace().count() <= BANTER_WORDS_MAX)
}

/// True when this turn's first step should send no tools: it is clearly small
/// talk (a greeting, thanks, laughter or banter) or creative play, with no
/// action ask in it. Anything else keeps its tools: a question may be about a
/// file or an earlier chat, a task, repair, research, background or picture ask
/// is work, and an unclear ask (a `default` Brief) is a guess, not a read that
/// the turn is small talk. A wrong read costs one step, since a tool call on a
/// chat-only turn re-runs it with tools on.
pub fn chat_only(brief: &Brief, text: &str) -> bool {
    if brief.by == "default" || asks_for_action(text) {
        return false;
    }
    match brief.intent {
        Intent::Chat | Intent::Creative => is_banter(brief, text),
        Intent::Question
        | Intent::Task
        | Intent::Repair
        | Intent::Research
        | Intent::Background
        | Intent::Image => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::Brief;

    fn brief(intent: Intent) -> Brief {
        Brief {
            intent,
            confidence: 100,
            ..Default::default()
        }
    }

    fn ruled_brief(intent: Intent) -> Brief {
        Brief {
            by: "rules".into(),
            ..brief(intent)
        }
    }

    fn guessed(intent: Intent) -> Brief {
        Brief {
            by: "local".into(),
            ..brief(intent)
        }
    }

    #[test]
    fn misclassified_pc_and_connector_asks_keep_their_tools() {
        for ask in [
            "my PC is acting weird",
            "hook up Spotify",
            "my wifi keeps dropping",
            "fix my audio",
            "clean up my downloads",
            "set up the MCP connector",
            "customize the theme",
            "optimize startup",
            "the driver crashed again",
            "update my graphics driver",
            "troubleshoot the network",
        ] {
            for by in ["local", "model", ""] {
                let chat = Brief {
                    by: by.into(),
                    ..brief(Intent::Chat)
                };
                assert!(
                    !chat_only(&chat, ask),
                    "{ask} read by {by:?} lost its tools"
                );
            }
        }
        assert!(!chat_only(&guessed(Intent::Chat), "my PC is acting weird"));
        assert!(!chat_only(&brief(Intent::Creative), "hook up Spotify"));
    }

    #[test]
    fn the_rules_brief_of_a_pc_or_connector_ask_keeps_its_tools_even_mid_banter() {
        let recent = ["lol".to_string(), "haha same".to_string()];
        for ask in ["my PC is acting weird", "hook up Spotify"] {
            for history in [&[][..], &recent[..]] {
                let read = crate::brain::rules(&crate::brain::BriefInput {
                    text: ask,
                    recent: history,
                    ..Default::default()
                });
                if let Some(read) = read {
                    assert!(!chat_only(&read, ask), "{ask}: {read:?}");
                }
            }
        }
    }

    #[test]
    fn only_clear_small_talk_skips_tools() {
        for line in ["hey how are you", "lol", "thanks!", "good morning"] {
            assert!(chat_only(&guessed(Intent::Chat), line), "{line}");
        }
        let ruled = ruled_brief(Intent::Chat);
        assert!(chat_only(&ruled, "lol same"));
        assert!(chat_only(&ruled, "how do I flirt with someone"));
        assert!(!chat_only(
            &guessed(Intent::Chat),
            "how do I flirt with someone"
        ));
        assert!(!chat_only(
            &ruled,
            "so the other day my friend told me this whole long story about a trip they took \
             and I have no idea what to say back to them"
        ));
    }

    #[test]
    fn an_unclear_ask_keeps_its_tools() {
        let guess = Brief {
            intent: Intent::Chat,
            by: "default".into(),
            ..Default::default()
        };
        assert!(!chat_only(&guess, "do the thing"));
    }

    #[test]
    fn a_question_keeps_its_tools() {
        assert!(!chat_only(&brief(Intent::Question), "what does a.txt say?"));
        assert!(!chat_only(
            &brief(Intent::Question),
            "why is my fan so loud"
        ));
    }

    #[test]
    fn casual_chat_is_chat_only_and_a_search_ask_is_not() {
        assert!(chat_only(&brief(Intent::Chat), "hey how are you"));
        assert!(chat_only(&ruled_brief(Intent::Chat), "lol same"));
        assert!(chat_only(
            &ruled_brief(Intent::Chat),
            "how do I flirt with someone"
        ));
        assert!(!chat_only(
            &brief(Intent::Chat),
            "search the web for rust release notes"
        ));
        assert!(!chat_only(&brief(Intent::Task), "hey how are you"));
        assert!(!chat_only(&brief(Intent::Image), "draw me a fox"));
        assert!(!asks_for_action("hey how are you"));
        assert!(asks_for_action("search for the weather"));
        assert!(asks_for_action("read the notes file"));
        assert!(asks_for_action("run a shell command to list files"));
        assert!(asks_for_action("draw me a red fox"));
        assert!(!chat_only(
            &brief(Intent::Chat),
            "can you uninstall raycast for me"
        ));
        assert!(!chat_only(&brief(Intent::Chat), "lets work on the pc"));
        assert!(asks_for_action("brew install firefox"));
        assert!(!asks_for_action("my snapshot was lovely"));
        assert!(!asks_for_action("I installed a mod yesterday lol"));
        assert!(!chat_only(
            &brief(Intent::Chat),
            "Nyx send me a picture of yourself"
        ));
        assert!(!chat_only(&brief(Intent::Chat), "send a selfie"));
        assert!(!chat_only(
            &brief(Intent::Chat),
            "make a short video of ocean waves"
        ));
    }
}
