//! The Brief: plain rules on the ask, then a local scorer (`local_sort`) when
//! the rules can't tell, and one fast-model call only when that scorer is
//! unsure and the opt-in fallback is on. The ask's text is read here and never stored: a Brief
//! holds only fixed words (intent, care, mood, domain, and a done list from a
//! fixed table), so `brain/briefs.jsonl` carries nothing the user typed.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

mod project_ask;
pub(crate) use project_ask::project_style;

/// The router class the fallback call goes through.
pub const BRIEF_CLASS: &str = "background:classify";

/// The fallback call's instructions: a tiny JSON answer, nothing else.
pub const BRIEF_PROMPT: &str = "Sort the user's request. Reply with one line of JSON and nothing else: \
{\"intent\":\"chat|question|task|repair|creative|research|background\",\"care\":\"casual|careful|critical\",\
\"mood\":\"calm|urgent|frustrated|low\",\"domain\":\"system|pc-health|code|files|desktop|web|media|gaming|game-help|loadout|library|planning|general\"}";

/// Lines kept in `briefs.jsonl`; older ones are dropped when it passes [`BRIEF_TRIM_AT`].
const BRIEF_KEEP: usize = 400;
const BRIEF_TRIM_AT: usize = 500;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    #[default]
    Chat,
    Question,
    Task,
    Repair,
    Creative,
    /// A clear ask for a new picture ("draw me a fox"): the run offers
    /// `image_generate` up front and the model writes its prompt.
    Image,
    Research,
    Background,
}

impl Intent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Question => "question",
            Self::Task => "task",
            Self::Repair => "repair",
            Self::Creative => "creative",
            Self::Image => "image",
            Self::Research => "research",
            Self::Background => "background",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "chat" => Self::Chat,
            "question" => Self::Question,
            "task" => Self::Task,
            "repair" => Self::Repair,
            "creative" => Self::Creative,
            "image" => Self::Image,
            "research" => Self::Research,
            "background" => Self::Background,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Care {
    #[default]
    Casual,
    Careful,
    Critical,
}

impl Care {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Casual => "casual",
            Self::Careful => "careful",
            Self::Critical => "critical",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "casual" => Self::Casual,
            "careful" => Self::Careful,
            "critical" => Self::Critical,
            _ => return None,
        })
    }
}

/// What a run is for, decided before it starts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brief {
    pub intent: Intent,
    pub care: Care,
    /// `calm`, `urgent`, `frustrated` or `low` (tired, stressed, venting).
    pub mood: String,
    /// What the run checks before it calls the ask done.
    pub done: Vec<String>,
    /// `system`, `app-update`, `code`, `files`, `desktop`, `web`, `media`, `gaming`,
    /// `game-help`, `loadout`, `library`, `planning` or `general`.
    pub domain: String,
    /// `rules`, `local` (the in-process scorer), `model`, or `default`
    /// (unclear and no model call).
    pub by: String,
    /// 0..=100: how sure the in-process sort is. The rules are 100; otherwise
    /// it is the local scorer's lead over its runner-up, kept on a `model` or
    /// `default` Brief too so a reader can see the guess was weak.
    #[serde(default)]
    pub confidence: u8,
}

impl Brief {
    /// "repair × critical, done = services, packages, boot errors, ports"
    pub fn label(&self) -> String {
        let done = if self.done.is_empty() {
            "answered".to_string()
        } else {
            self.done.join(", ")
        };
        format!(
            "{} × {}, done = {}",
            self.intent.as_str(),
            self.care.as_str(),
            done
        )
    }
}

/// What the rules look at. Nothing here is stored.
#[derive(Debug, Clone, Copy, Default)]
pub struct BriefInput<'a> {
    pub text: &'a str,
    /// Attached files or images.
    pub files: usize,
    /// Tools the caller already knows the run will use.
    pub tools: &'a [String],
    /// Earlier user texts in this chat, oldest first.
    pub recent: &'a [String],
    /// A scheduled, proactive or `/bg` run.
    pub background: bool,
    /// What this chat is about, when it was opened from a Pulse card: the
    /// card's finding ("bluetoothd crashed several times recently"). A line
    /// that points back at it ("check into it for me") is read as that ask,
    /// and earlier small talk never makes it chat.
    pub anchor: Option<&'a str>,
    /// True when this chat is bound to a code project or coding session
    /// (`code_guard::is_set` or `code_guard::is_project_chat`).
    pub code_project: bool,
}

const SYSTEM_WORDS: &[&str] = &[
    "sudo",
    "systemctl",
    "systemd",
    "service",
    "services",
    "daemon",
    "package",
    "packages",
    "apt",
    "pacman",
    "dnf",
    "yum",
    "flatpak",
    "snap",
    "install",
    "reinstall",
    "uninstall",
    "driver",
    "drivers",
    "kernel",
    "boot",
    "bootloader",
    "grub",
    "firewall",
    "ufw",
    "iptables",
    "registry",
    "regedit",
    "partition",
    "fstab",
    "mount",
    "port",
    "ports",
    "chmod",
    "chown",
    "permissions",
    "bios",
    "uefi",
    "upgrade",
    "cron",
];
const REPAIR_WORDS: &[&str] = &[
    "fix", "broken", "broke", "crash", "crashes", "crashed", "crashing", "error", "errors",
    "fails", "failed", "failing", "bug", "debug", "freeze", "freezes", "frozen", "hangs", "stuck",
    "repair",
];
const REPAIR_PHRASES: &[&str] = &[
    "not working",
    "won't",
    "doesn't work",
    "stopped working",
    "can't start",
];
/// Diagnostics is repair work: the design's "repair/diagnostics" intent.
const DIAGNOSE_WORDS: &[&str] = &["scan", "diagnose", "diagnostics", "troubleshoot", "checkup"];
/// A feature or config ask ("use X for Y", "you should ..."): new work, never a
/// repair, even when it says "scan". Repair is for something reported broken.
const FEATURE_PHRASES: &[&str] = &[
    "you should",
    "it should",
    "it would be nice",
    "i want it to",
    "add support",
    "feature",
    "to the app",
    "in the app",
];
/// The machine as a whole: the system domain, without being a change to it.
const MACHINE_WORDS: &[&str] = &[
    "computer", "pc", "laptop", "machine", "os", "windows", "linux",
];
/// A check-up of the machine as a whole: named on their own, these are
/// always about this PC ("run a health check", "give it a tune-up").
const PC_HEALTH_PHRASES: &[&str] = &[
    "health check",
    "checkup",
    "check-up",
    "check up",
    "tune-up",
    "tune up",
    "tuneup",
];
/// With a machine word these make a check-up too ("why is my pc slow",
/// "speed up my laptop", "optimize windows"); alone they're too vague.
const PC_HEALTH_WORDS: &[&str] = &[
    "tune",
    "optimize",
    "optimise",
    "slow",
    "slower",
    "slowly",
    "sluggish",
    "laggy",
    "lagging",
    "bloat",
    "bloated",
    "bloatware",
    "declutter",
    "maintenance",
    "healthy",
    "health",
    "cleanup",
    "temps",
    "temperatures",
    "overheating",
];
const PC_HEALTH_MACHINE_PHRASES: &[&str] = &["speed up", "clean up", "running hot"];
/// Freeing space is a check-up with or without a machine word.
const STORAGE_PHRASES: &[&str] = &[
    "free up storage",
    "free up space",
    "free up disk",
    "free up some space",
    "free up some storage",
    "free up some disk",
    "low on space",
    "low on storage",
    "out of space",
    "out of storage",
    "running out of space",
    "running out of storage",
    "clear up space",
    "make some space",
    "drive is full",
    "disk is full",
    "drive is almost full",
    "disk is almost full",
    "drive is nearly full",
    "disk is nearly full",
    "storage is full",
    "storage is almost full",
    "filling up my drive",
];
const CREATIVE_WORDS: &[&str] = &[
    "poem",
    "story",
    "lyrics",
    "song",
    "draw",
    "sketch",
    "logo",
    "image",
    "picture",
    "imagine",
    "haiku",
    "slogan",
    "wallpaper",
];
/// Draw a picture: these verbs ask for one when they lead the ask and act on
/// something new ("draw me a fox", not "draw the curtains").
const DRAW_VERBS: &[&str] = &["draw", "sketch", "paint"];
/// These verbs ask for a picture when a picture word follows soon after
/// ("make a picture of", "generate an image", "send me a selfie").
const PICTURE_VERBS: &[&str] = &[
    "make", "create", "generate", "render", "produce", "give", "send", "show", "take", "snap",
];
const PICTURE_NOUNS: &[&str] = &[
    "picture",
    "pictures",
    "pic",
    "pics",
    "image",
    "images",
    "photo",
    "photos",
    "selfie",
    "selfies",
    "snapshot",
    "drawing",
    "drawings",
    "illustration",
    "illustrations",
    "painting",
    "portrait",
    "wallpaper",
];
/// Verbs that ask for a new short video when a video word follows soon after.
const VIDEO_VERBS: &[&str] = &[
    "make", "create", "generate", "render", "produce", "give", "send", "film",
];
const VIDEO_NOUNS: &[&str] = &[
    "video",
    "videos",
    "clip",
    "clips",
    "animation",
    "animations",
    "reel",
];
/// A line that opens with these asks about something, never for a picture.
const ASKS_ABOUT: &[&str] = &[
    "how", "why", "what", "what's", "where", "when", "which", "who", "is", "are", "does", "do",
    "did",
];
/// A picture that is already there ("make the image bigger"): not a new one.
const PICTURE_THERE: &[&str] = &[
    "the", "this", "that", "these", "those", "my", "your", "it", "its", "our",
];
const RESEARCH_WORDS: &[&str] = &[
    "research",
    "compare",
    "sources",
    "latest",
    "news",
    "investigate",
];
const RESEARCH_PHRASES: &[&str] = &["look up", "find out"];
const TASK_VERBS: &[&str] = &[
    "make", "build", "create", "set", "install", "move", "rename", "delete", "remove", "organize",
    "automate", "open", "run", "add", "update", "convert", "write", "send", "download", "clean",
    "sort", "copy", "schedule", "edit", "change", "turn", "close", "start", "stop", "restart",
    "click",
];
/// After a leading "do", these make the line a question.
const DO_SUBJECTS: &[&str] = &["you", "u", "ya", "i", "we", "they", "yall", "y'all"];
const QUESTION_WORDS: &[&str] = &[
    "what", "why", "how", "when", "where", "who", "which", "is", "are", "can", "could", "does",
    "do", "should", "will", "would", "explain",
];
const CHAT_WORDS: &[&str] = &[
    "hi", "hello", "hey", "thanks", "thank", "thx", "yo", "morning", "lol", "cool", "nice", "bye",
];
/// Laughing or teasing: a short line with one of these is banter.
const BANTER_WORDS: &[&str] = &[
    "lol", "lmao", "lmfao", "rofl", "haha", "hahaha", "hehe", "jk", "kidding", "joking", "omg",
    "bruh",
];
/// Small talk that reads like a question or an order but is neither.
const SMALL_TALK_PHRASES: &[&str] = &[
    "how are you",
    "how are u",
    "how's it going",
    "hows it going",
    "what's up",
    "whats up",
    "wyd",
    "what are you up to",
    "what you up to",
    "how was your",
    "tell me a joke",
    "make me laugh",
    "you there",
    "miss me",
    "about yourself",
];
/// Words after a task verb that are nothing to act on: "turn around",
/// "stop it lol", "make me laugh" are banter, "turn off the lights" is a task.
/// Words that point back at what the chat is about.
const POINT_BACK: &[&str] = &["it", "this", "that", "them", "these", "those"];
/// "check into it", "look at that": asks to look at something already named.
const LOOK_VERBS: &[&str] = &[
    "check",
    "look",
    "dig",
    "investigate",
    "see",
    "handle",
    "deal",
    "sort",
    "try",
];
/// A thing that crashes or hangs with no other domain is the computer's.
/// A program that keeps failing ("keeps crashing"). The nouns "crash" and
/// "freeze" are left out: "fix the crash in the pulse feed" is about the app.
const CRASH_WORDS: &[&str] = &[
    "crashes", "crashed", "crashing", "freezes", "freezing", "frozen", "hangs",
];
const NOT_AN_OBJECT: &[&str] = &[
    "around", "it", "that", "this", "me", "you", "us", "talking", "joking", "kidding", "laughing",
    "laugh", "smile", "lying", "yapping", "being", "over", "already", "now", "please", "lol",
    "lmao", "haha", "bro", "dude", "man", "ok", "okay", "then", "so",
];
/// A question about the ask's subject, not about the assistant.
const SUBJECT_WORDS: &[&str] = &[
    "about",
    "explain",
    "mean",
    "means",
    "difference",
    "work",
    "works",
    "recommend",
];
const FOLLOW_UPS: &[&str] = &[
    "yes",
    "yeah",
    "yep",
    "go",
    "do it",
    "ok",
    "okay",
    "sure",
    "continue",
    "try again",
    "again",
    "go on",
    "go ahead",
    "keep going",
    "carry on",
];
/// Words that open a go-ahead: "yeah could use that info".
const GO_AHEAD_LEADS: &[&str] = &[
    "yes", "yeah", "yea", "yep", "yup", "sure", "ok", "okay", "please", "continue",
];
/// What may follow a go-ahead lead and still name nothing new.
const GO_AHEAD_FILLER: &[&str] = &[
    "could",
    "would",
    "use",
    "that",
    "this",
    "it",
    "info",
    "information",
    "please",
    "go",
    "ahead",
    "do",
    "the",
    "me",
    "be",
    "great",
    "nice",
    "good",
    "helpful",
    "help",
    "keep",
    "going",
    "on",
    "look",
    "up",
    "search",
    "find",
    "out",
    "for",
    "sure",
    "i",
    "id",
    "i'd",
    "that'd",
    "love",
    "like",
    "want",
    "need",
    "yes",
    "yeah",
    "yep",
    "ok",
    "okay",
    "pls",
    "plz",
    "lol",
    "bro",
    "dude",
    "man",
    "again",
    "try",
    "a",
    "an",
    "and",
    "to",
    "of",
];
const POLITE: &[&str] = &[
    "please",
    "can you",
    "could you",
    "would you",
    "will you",
    "i want you to",
    "i need you to",
];
const DESTRUCTIVE_WORDS: &[&str] = &[
    "delete", "remove", "wipe", "erase", "format", "rm", "password", "payment", "bank",
];
const CODE_WORDS: &[&str] = &[
    "code",
    "function",
    "compile",
    "cargo",
    "git",
    "script",
    "python",
    "rust",
    "javascript",
];
/// Uses of those words that name no program.
const NOT_CODE_PHRASES: &[&str] = &[
    "zip code",
    "area code",
    "promo code",
    "discount code",
    "coupon code",
    "dress code",
    "qr code",
    "postal code",
    "verification code",
    "gift code",
    "what is the function of",
    "what's the function of",
    "video script",
    "movie script",
    "script for my video",
    "script for a video",
    "youtube script",
    "podcast script",
    "sales script",
    "call script",
    "pet python",
    "cargo pants",
    "ball python",
];
/// Working an app on screen: clicks, windows, buttons.
const DESKTOP_WORDS: &[&str] = &[
    "click", "window", "screen", "desktop", "app", "button", "taskbar",
];
/// Making or choosing an app, or a real window: nothing to click on screen.
const NOT_DESKTOP_PHRASES: &[&str] = &[
    "build an app",
    "build a app",
    "make an app",
    "create an app",
    "write an app",
    "design an app",
    "develop an app",
    "app idea",
    "app ideas",
    "best app",
    "time window",
    "window of time",
    "launch window",
    "window seat",
    "screen time",
];
/// A game or people to play it with. Only context: a title or "find a duo"
/// alone is never game tuning. Broad words like `steam` alone stay out so a
/// Pulse/library feature ask is not about a game.
const GAME_WORDS: &[&str] = &[
    // Finding people to play with.
    "duo",
    "squad",
    "teammate",
    "teammates",
    "lfg",
    "game",
    "games",
    "gaming",
    "fortnite",
    "cyberpunk",
    "warzone",
    "valorant",
    "overwatch",
    "minecraft",
    "apex",
    // MMOs and other lookup-heavy games.
    "warcraft",
    "mmo",
    "mmorpg",
    "ffxiv",
    "runescape",
    "osrs",
    "diablo",
    "destiny",
    "hearthstone",
    "dota",
    "skyrim",
    "pokemon",
];
/// Game titles of more than one word ("wow" alone is too often a gasp).
const GAME_TITLE_PHRASES: &[&str] = &[
    "in wow",
    "play wow",
    "playing wow",
    "for wow",
    "on wow",
    "tune wow",
    "tuning wow",
    "optimize wow",
    "optimise wow",
    "wow night",
    "wow session",
    "wow settings",
    "wow graphics",
    "wow raid",
    "wow classic",
    "wow retail",
    "world of warcraft",
    "elden ring",
    "league of legends",
    "path of exile",
    "baldur's gate",
];
/// Performance and upscaling words that are game tuning on their own.
const TUNING_WORDS: &[&str] = &[
    "fps",
    "framerate",
    "frametime",
    "frametimes",
    "stutter",
    "stutters",
    "stuttery",
    "stuttering",
    "stuttered",
    "microstutter",
    "dlss",
    "fsr",
    "xess",
    "vsync",
    "vrr",
    "upscaling",
    "upscaler",
];
const TUNING_PHRASES: &[&str] = &[
    "frame rate",
    "frame-rate",
    "frame rates",
    "frame time",
    "frame times",
    "frame-time",
    "frame pacing",
    "frame cap",
    "cap frames",
    "cap the frame",
    "frame drop",
    "frame drops",
    "frames per second",
    "dropping frames",
    "drops frames",
    "frame generation",
    "v-sync",
    "graphics settings",
    "graphics setting",
    "ray tracing",
    "raytracing",
];
/// With a game named, these ask to fit it to the machine. Bare "boost" and
/// "cap" stay out: "level boost" and "level cap" are about the game itself.
const GAME_TUNING_WORDS: &[&str] = &[
    "tune",
    "tuning",
    "tuned",
    "optimize",
    "optimise",
    "optimized",
    "optimised",
    "optimizing",
    "optimising",
    "optimization",
    "optimisation",
    "tweak",
    "tweaking",
    "uncap",
    "graphics",
    "graphical",
    "performance",
    "gpu",
    "vram",
    "lag",
    "lags",
    "laggy",
    "lagging",
    "choppy",
    "benchmark",
];
const GAME_TUNING_PHRASES: &[&str] = &[
    "run better",
    "runs better",
    "running better",
    "run faster",
    "runs faster",
    "runs slow",
    "running slow",
    "runs poorly",
    "running poorly",
    "runs badly",
    "refresh rate",
    "input lag",
    "low settings",
    "high settings",
    "ultra settings",
];
/// Softer words: game tuning beside a game, unless the ask is about when to play.
const GAME_SETTING_WORDS: &[&str] = &[
    "settings",
    "setting",
    "preset",
    "presets",
    "visuals",
    "smooth",
    "smoother",
    "resolution",
];
/// Settings that are not about how the game runs on this machine.
const OTHER_SETTINGS: &[&str] = &[
    "account",
    "audio",
    "controls",
    "control",
    "keybind",
    "keybinds",
    "privacy",
    "voice",
    "chat",
    "sensitivity",
    "crosshair",
    "hud",
    "calendar",
];
/// Arranging when to play. Weak tuning words lose to these; an FPS or
/// stutter ask in the same line is still tuning.
const SCHEDULE_WORDS: &[&str] = &[
    "schedule",
    "scheduled",
    "scheduling",
    "reschedule",
    "rescheduling",
    "calendar",
    "meetup",
    "invite",
    "invites",
    "rsvp",
    "tonight",
    "tomorrow",
    "weekend",
    "session",
    "sessions",
    "duo",
    "squad",
    "teammate",
    "teammates",
    "lfg",
];
const SCHEDULE_PHRASES: &[&str] = &[
    "game night",
    "gaming night",
    "wow night",
    "raid night",
    "night out",
    "when to play",
    "when can we",
    "when should we",
    "let's play",
    "lets play",
    "play together",
    "play with",
];
const GAMING_TASK_WORDS: &[&str] = &[
    "tune", "tuning", "optimize", "optimise", "tweak", "tweaking", "boost", "uncap",
];
/// Tips, mods, spoilers — gaming help, not FPS tuning on this PC.
const GAME_HELP_WORDS: &[&str] = &[
    "tips",
    "tip",
    "mods",
    "mod",
    "modding",
    "spoiler",
    "spoilers",
    "walkthrough",
    "guide",
    "guides",
    // In-game lookups: where a quest, item or boss is.
    "quest",
    "quests",
    "questline",
    "boss",
    "bosses",
    "raid",
    "dungeon",
    "lore",
    "vendor",
    "reputation",
    "achievement",
    "farm",
];
const GAME_HELP_PHRASES: &[&str] = &[
    "where do i",
    "where can i",
    "where to",
    "how to get",
    "how do i get",
    "turn in",
    "turn them in",
    "how do i",
    "how do you",
    "how to",
    "best settings for",
    "settings tip",
    "settings tips",
    "game tip",
    "game tips",
    "no spoilers",
    "without spoilers",
    "patch version",
    "this patch",
    "current patch",
    "current season",
];
/// PC parts or in-game loadout compare — dated prices, 2–3 options.
/// Phrases only: bare "loadout" is the cabin app name, not this playbook.
const LOADOUT_PHRASES: &[&str] = &[
    "pc build",
    "roast my build",
    "rate my build",
    "my build",
    "pc parts",
    "parts list",
    "build a pc",
    "build my pc",
    "upgrade my pc",
    "compare gpus",
    "compare cpus",
    "compare gpu",
    "in-game loadout",
    "best loadout",
    "weapon loadout",
    "class loadout",
    "motherboard and",
];
/// Steam library, sales, patch notes — read-only; buys still ask.
/// Phrases only: bare "steam" is a launcher repair, not the library playbook.
const LIBRARY_PHRASES: &[&str] = &[
    "steam library",
    "game library",
    "patch notes",
    "patch note",
    "steam sale",
];
/// One day plan: "plan my day", schedule today. Not a calendar booking.
const PLAN_DAY_PHRASES: &[&str] = &[
    "plan my day",
    "plan the day",
    "plan today",
    "plan for today",
    "plan my today",
    "schedule my day",
    "organize my day",
    "organise my day",
    "what should i do today",
    "what should i do for today",
    "day plan",
    "today's plan",
    "todays plan",
    "plan my week",
    "plan the week",
    "plan this week",
    "plan my weekend",
    "plan the weekend",
    "plan this weekend",
    "week plan",
    "weekly plan",
];
const URGENT_WORDS: &[&str] = &["asap", "urgent", "urgently", "quick", "quickly", "now"];
const FRUSTRATED_WORDS: &[&str] = &["ugh", "wtf", "again", "still", "seriously", "annoying"];
/// Tired, stressed or venting: the person needs company, not a fix.
const LOW_WORDS: &[&str] = &[
    "tired",
    "exhausted",
    "stressed",
    "drained",
    "overwhelmed",
    "burnt",
    "burned",
    "sad",
    "lonely",
    "vent",
    "venting",
];
const LOW_PHRASES: &[&str] = &[
    "crashing out",
    "crash out",
    "crashed out",
    "rough day",
    "long day",
    "bad day",
    "fed up",
];

/// The ask names a game or people to play with.
fn names_game(t: &str, ws: &[&str]) -> bool {
    any_word(ws, GAME_WORDS) || whole_phrase(t, GAME_TITLE_PHRASES)
}

/// Finding people to play with or arranging a session: conversational, not a
/// file/system change. Tuning, breakage, code, and desktop asks stay out.
fn is_social_play(t: &str, ws: &[&str]) -> bool {
    if is_gaming(t, ws) || system_change(t, ws) || any_word(ws, CODE_WORDS) {
        return false;
    }
    if any_word(ws, DESKTOP_WORDS) && !whole_phrase(t, NOT_DESKTOP_PHRASES) {
        return false;
    }
    let people = any_word(
        ws,
        &["duo", "squad", "teammate", "teammates", "lfg"],
    );
    people || (is_scheduling(t, ws) && (names_game(t, ws) || people))
}

/// The ask is about when or with whom to play.
fn is_scheduling(t: &str, ws: &[&str]) -> bool {
    any_word(ws, SCHEDULE_WORDS) || whole_phrase(t, SCHEDULE_PHRASES)
}

/// Performance or upscaling named outright ("120 fps", "144fps", "stutter").
fn tuning_outright(t: &str, ws: &[&str]) -> bool {
    any_word(ws, TUNING_WORDS)
        || ws.iter().any(|w| {
            w.strip_suffix("fps")
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        })
        || whole_phrase(t, TUNING_PHRASES)
}

/// A tuning word that needs a game beside it.
fn tuning_beside_game(t: &str, ws: &[&str]) -> bool {
    any_word(ws, GAME_TUNING_WORDS)
        || whole_phrase(t, GAME_TUNING_PHRASES)
        || (any_word(ws, GAME_SETTING_WORDS)
            && !any_word(ws, OTHER_SETTINGS)
            && !is_scheduling(t, ws))
}

/// Tuning a game to this PC: an explicit performance, graphics or settings
/// ask. A game's title, or arranging a session, is never enough.
fn is_gaming(t: &str, ws: &[&str]) -> bool {
    tuning_outright(t, ws) || (names_game(t, ws) && tuning_beside_game(t, ws))
}

fn is_game_help(t: &str, ws: &[&str]) -> bool {
    if !names_game(t, ws) && !tuning_outright(t, ws) {
        return false;
    }
    if !(any_word(ws, GAME_HELP_WORDS) || whole_phrase(t, GAME_HELP_PHRASES)) {
        return false;
    }
    // "schedule a raid night" arranges a game; it asks for no guide.
    if whole_phrase(
        t,
        &["raid night", "game night", "gaming night", "wow night"],
    ) || any_word(
        ws,
        &[
            "schedule",
            "scheduled",
            "scheduling",
            "reschedule",
            "calendar",
        ],
    ) {
        return false;
    }
    // A tuning ask outranks a help word; "best settings for" and mods keep theirs.
    if is_gaming(t, ws) {
        let modded = any_word(ws, &["mod", "mods", "modding"]);
        let tips = whole_phrase(t, &["best settings for", "settings tip", "settings tips"]);
        return (modded || tips) && !tuning_outright(t, ws) && !any_word(ws, GAMING_TASK_WORDS);
    }
    true
}

const LOADOUT_CHOICE: &[&str] = &[
    "buy",
    "get",
    "pick",
    "choose",
    "best",
    "better",
    "upgrade",
    "worth",
    "recommend",
    "should",
];

fn is_loadout(t: &str, ws: &[&str]) -> bool {
    // A broken or compiled build is repair or code work.
    if any_word(ws, REPAIR_WORDS)
        || any_word(ws, DIAGNOSE_WORDS)
        || any_phrase(t, REPAIR_PHRASES)
        || any_word(ws, CODE_WORDS)
        || t.contains("```")
    {
        return false;
    }
    whole_phrase(t, LOADOUT_PHRASES)
        || (whole_phrase(t, &["which gpu", "which cpu"]) && any_word(ws, LOADOUT_CHOICE))
}

/// Library phrases that are about games only with a game or store beside them.
const LOOSE_LIBRARY_PHRASES: &[&str] = &[
    "my library",
    "in my library",
    "what's on sale",
    "whats on sale",
    "store page",
];
const STORE_WORDS: &[&str] = &["steam", "epic", "gog", "xbox", "playstation", "nintendo"];

fn is_library(t: &str, ws: &[&str]) -> bool {
    // Skip when the ask is a repair ("Steam won't launch") so library never steals it.
    if any_word(ws, REPAIR_WORDS) || any_phrase(t, REPAIR_PHRASES) {
        return false;
    }
    whole_phrase(t, LIBRARY_PHRASES)
        || (whole_phrase(t, LOOSE_LIBRARY_PHRASES)
            && (names_game(t, ws) || any_word(ws, STORE_WORDS)))
}

fn is_plan_day(t: &str) -> bool {
    whole_phrase(t, PLAN_DAY_PHRASES)
}

/// A check-up of this PC: a tune-up, a health check, "it's slow", freeing
/// space. "check" counts only with a machine word right after it ("check this
/// pc", not "check my email on this computer").
fn is_pc_health(t: &str, ws: &[&str]) -> bool {
    let machine = any_word(ws, MACHINE_WORDS);
    // A doctor's, a car's or a pet's check-up, or a booking for one.
    if !machine
        && any_word(
            ws,
            &[
                "doctor",
                "dentist",
                "dental",
                "medical",
                "vet",
                "car",
                "bike",
                "appointment",
                "annual",
                "body",
                "team",
                "employee",
                "family",
                "friend",
                "friends",
                "mom",
                "dad",
                "patient",
                "patients",
                "schedule",
                "book",
            ],
        )
    {
        return false;
    }
    let check_machine = ws.iter().enumerate().any(|(i, w)| {
        *w == "check"
            && ws
                .iter()
                .skip(i + 1)
                .take(3)
                .any(|n| MACHINE_WORDS.contains(n))
    });
    whole_phrase(t, PC_HEALTH_PHRASES)
        || whole_phrase(t, STORAGE_PHRASES)
        || check_machine
        || (machine
            && (any_word(ws, PC_HEALTH_WORDS) || whole_phrase(t, PC_HEALTH_MACHINE_PHRASES)))
}

pub(super) fn words(t: &str) -> Vec<&str> {
    t.split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .collect()
}

fn any_word(ws: &[&str], list: &[&str]) -> bool {
    ws.iter().any(|w| list.contains(w))
}

fn any_phrase(t: &str, list: &[&str]) -> bool {
    list.iter().any(|p| t.contains(p))
}

/// [`any_phrase`] on word boundaries: "check up" is not in "check uploads".
pub(super) fn whole_phrase(t: &str, list: &[&str]) -> bool {
    list.iter().any(|p| {
        t.match_indices(p).any(|(at, _)| {
            let before = t[..at].chars().next_back();
            let after = t[at + p.len()..].chars().next();
            !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
        })
    })
}

const APP_UPDATE_VERBS: &[&str] = &["update", "upgrade"];
/// Names the thing as one program: "the grok bot app", "the discord client".
const APP_WORDS: &[&str] = &[
    "app",
    "apps",
    "application",
    "program",
    "client",
    "launcher",
    "appimage",
];
const VERSION_WORDS: &[&str] = &["version", "latest", "newest"];
/// The machine or its package manager, not one app: these stay `system`.
const NOT_ONE_APP: &[&str] = &[
    "package",
    "packages",
    "apt",
    "pacman",
    "dnf",
    "yum",
    "driver",
    "drivers",
    "kernel",
    "boot",
    "bootloader",
    "grub",
    "bios",
    "uefi",
    "firmware",
    "os",
    "system",
    "everything",
    "all",
    "computer",
    "pc",
    "laptop",
    "machine",
    "windows",
    "linux",
    "sudo",
    "systemctl",
    "systemd",
    "service",
    "services",
    "daemon",
];

/// "update the grok bot app", "install the latest discord": bring one app to
/// a newer version. Its own updater or official download comes first, so it
/// gets that playbook instead of the screen-checking desktop one or a system
/// fix's services and ports checks.
fn is_app_update(t: &str, ws: &[&str]) -> bool {
    // Changing data inside an app, or telling someone news of it.
    if whole_phrase(
        t,
        &[
            "update me",
            "update us",
            "update on",
            "give me an update",
            "an update on",
            "status update",
            "in the app",
            "on the app",
            "in my app",
            "inside the app",
        ],
    ) || any_word(ws, NOT_APP_UPDATE)
    {
        return false;
    }
    let version = any_word(ws, VERSION_WORDS);
    // A plain install is no update, so "install" needs a version word.
    ((any_word(ws, APP_UPDATE_VERBS) && (any_word(ws, APP_WORDS) || version))
        || (any_word(ws, &["install", "reinstall"]) && version))
        && !any_word(ws, NOT_ONE_APP)
}

/// What an app holds or what is being written, not the app's own version.
const NOT_APP_UPDATE: &[&str] = &[
    "code",
    "script",
    "function",
    "profile",
    "settings",
    "preferences",
    "account",
    "email",
    "address",
    "resume",
    "document",
    "description",
    "record",
    "records",
    "status",
    "readme",
    "docs",
    "theme",
    "icon",
];

/// "continue. Complete the goal fully. Act now": a nudge to carry on that
/// names nothing new. It opens with a go-on word, and what follows, read on
/// its own, is no ask the rules know.
fn carries_on(t: &str, input: &BriefInput<'_>) -> bool {
    const LEADS: &[&str] = &[
        "continue",
        "keep going",
        "go on",
        "carry on",
        "resume",
        "proceed",
        "finish it",
        "keep at it",
    ];
    let Some(lead) = LEADS.iter().find(|l| t.starts_with(**l)) else {
        return stalled_nudge(t);
    };
    let rest = t[lead.len()..].trim_start_matches(|c: char| !c.is_alphanumeric());
    rest.is_empty()
        || rules(&BriefInput {
            text: rest,
            recent: &[],
            anchor: None,
            ..*input
        })
        .is_none()
}

/// Phrases a person says to an agent that stopped before it was done.
const STALLED_NUDGES: &[&str] = &[
    "keep going",
    "continue",
    "dont stop",
    "don't stop",
    "you stopped",
    "until done",
    "until it's done",
    "until its done",
];

/// "you stopped again keep going", "dont stop until done": a short line that
/// holds a stalled-agent nudge anywhere in it. A question, a line that opens
/// with a task verb ("fix the stop button label") and a long line are asks.
fn stalled_nudge(t: &str) -> bool {
    let plain = t.replace('\u{2019}', "'");
    let spoken: String = plain
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '\'' {
                c
            } else {
                ' '
            }
        })
        .collect();
    let ws: Vec<&str> = spoken.split_whitespace().collect();
    let Some(first) = ws.first() else {
        return false;
    };
    if ws.len() > 8
        || plain.contains('?')
        || QUESTION_WORDS.contains(first)
        || TASK_VERBS.contains(first)
    {
        return false;
    }
    let padded = format!(" {} ", ws.join(" "));
    STALLED_NUDGES
        .iter()
        .any(|n| padded.contains(&format!(" {n} ")))
}

/// "continue", "keep going, act now": the person asks to go on with the open
/// work (not just "ok"), so a checklist left open stays the run's to finish.
pub fn is_go_on(text: &str) -> bool {
    carries_on(&text.trim().to_lowercase(), &BriefInput::default())
}

/// The earlier real ask a go-on line carries on ("you stopped again keep
/// going" after "you have a card in the notion command center"), or `None`
/// when the line is a new ask, there is no earlier ask, or the run is background.
pub fn carried_ask<'a>(input: &BriefInput<'a>) -> Option<&'a str> {
    if input.background || input.recent.is_empty() {
        return None;
    }
    if !carries_on(&input.text.trim().to_lowercase(), input) {
        return None;
    }
    last_real_ask(input)
}

/// A line that only says go on: a bare follow-up, a go-ahead or a nudge.
fn only_goes_on(t: &str, input: &BriefInput<'_>) -> bool {
    FOLLOW_UPS.contains(&t.trim_end_matches(['.', '!']).trim())
        || go_ahead(&words(t))
        || carries_on(t, input)
}

/// The newest earlier line that asks for something: lines that only say go
/// on are skipped, so "continue" after "continue, act now" still means the
/// ask before both.
fn last_real_ask<'a>(input: &BriefInput<'a>) -> Option<&'a str> {
    input
        .recent
        .iter()
        .rev()
        .map(String::as_str)
        .find(|r| !only_goes_on(&r.trim().to_lowercase(), input))
}

/// The ask touches the machine itself: services, packages, boot, ports, permissions.
fn system_change(t: &str, ws: &[&str]) -> bool {
    any_word(ws, SYSTEM_WORDS) || t.contains("/etc/")
}

/// A system repair's done-list as its brief label reads, on this OS.
#[cfg(test)]
pub(crate) const SYSTEM_DONE_TEXT: &str = if cfg!(windows) {
    "services, boot errors"
} else {
    "services, packages, boot errors, ports"
};

/// Check-up / suggest turn for this PC: diagnose and offer, never a terminal
/// "changed nothing" goal models parrot back instead of applying fixes.
const PC_HEALTH_CHECK_DONE: &[&str] = &[
    "this PC checked with real numbers",
    "findings explained plainly",
    "fixes ranked and offered to run",
];

/// Apply turn: the user approved (or asked to apply). Execute, re-check, report.
const PC_HEALTH_APPLY_DONE: &[&str] = &[
    "approved fixes applied",
    "same checks re-run to verify",
    "before/after results reported",
];

/// Phrases that approve applying the ranked tune-up fixes.
const PC_HEALTH_APPLY_PHRASES: &[&str] = &[
    "do all three",
    "do all 3",
    "do all of them",
    "apply them",
    "apply those",
    "apply the fixes",
    "apply the changes",
    "apply the suggested fixes",
    "apply the tune-up",
    "apply the tune up",
    "run them",
    "run the fixes",
    "run the tune-up",
    "run the tune up",
    "go ahead and apply",
    "go ahead and fix",
    "make the changes",
    "do the fixes",
    "fix them all",
    "fix the tune-up",
    "fix the tune up",
    "yes do all",
    "yes apply",
];

/// Negations that refuse applying ranked fixes (must never become apply turns).
const PC_HEALTH_APPLY_REFUSALS: &[&str] = &[
    "don't apply",
    "dont apply",
    "do not apply",
    "never apply",
    "don't fix",
    "dont fix",
    "do not fix",
    "don't run",
    "dont run",
    "do not run",
    "don't do",
    "dont do",
    "do not do",
];

/// Bare yes that means "apply the ranked fixes", not "keep checking".
const PC_HEALTH_YES: &[&str] = &[
    "yes", "yeah", "yea", "yep", "yup", "go", "do it", "ok", "okay", "sure", "go ahead",
];

/// Yes-leads for a short go-ahead that still means apply ("yeah go ahead").
/// "continue" / "please" alone are not approvals.
const PC_HEALTH_YES_LEADS: &[&str] = &[
    "yes", "yeah", "yea", "yep", "yup", "sure", "ok", "okay",
];

/// A question about the ranked fixes, or a refusal to apply them — never an
/// apply turn. "do it" must not trip this just because "do" is a question word.
fn refuses_or_asks_about_pc_health_apply(t: &str, ws: &[&str]) -> bool {
    let first = ws.first().copied().unwrap_or_default();
    let about_fixes = any_word(
        ws,
        &["fixes", "fix", "changes", "suggestions", "them", "those"],
    );
    (t.contains('?') && about_fixes)
        || (QUESTION_WORDS.contains(&first) && about_fixes)
        || whole_phrase(t, PC_HEALTH_APPLY_REFUSALS)
        || (any_word(ws, &["don't", "dont", "never", "not"])
            && any_word(ws, &["apply", "fix", "run"]))
}

/// The line asks Nyx to apply / run tune-up fixes, not only check and suggest.
/// Bare "fix my PC" / "run a health check" are not apply asks.
fn wants_pc_health_apply(t: &str, ws: &[&str]) -> bool {
    if refuses_or_asks_about_pc_health_apply(t, ws) {
        return false;
    }
    // "run …" apply forms are listed in PC_HEALTH_APPLY_PHRASES only — a
    // loose "run" + "health check" must stay a check-up, not an apply.
    whole_phrase(t, PC_HEALTH_APPLY_PHRASES)
        || (any_word(ws, &["apply"])
            && (whole_phrase(t, PC_HEALTH_PHRASES)
                || any_word(
                    ws,
                    &[
                        "fixes",
                        "changes",
                        "suggestions",
                        "tune",
                        "tuneup",
                        "them",
                        "those",
                    ],
                )))
        || (any_word(ws, &["fix"]) && whole_phrase(t, PC_HEALTH_PHRASES))
}

/// A short approval of the prior tune-up suggestions ("yes", "do all 3",
/// "apply them") so the turn brief becomes apply, not check-only.
/// "continue" / "keep going" stay on the prior check brief — they nudge a
/// stalled scan, they don't approve changes. Negations and questions never apply.
fn approves_pc_health_fixes(t: &str, ws: &[&str]) -> bool {
    if refuses_or_asks_about_pc_health_apply(t, ws) {
        return false;
    }
    // Stalled-scan nudges keep the check brief.
    if carries_on(t, &BriefInput::default()) || stalled_nudge(t) {
        return false;
    }
    let bare = t.trim_end_matches(['.', '!']).trim();
    if PC_HEALTH_YES.contains(&bare) {
        return true;
    }
    // "yeah go ahead" / "yes please" — yes-led go-ahead only, never "continue".
    if go_ahead(ws) && ws.first().is_some_and(|w| PC_HEALTH_YES_LEADS.contains(w)) {
        return true;
    }
    wants_pc_health_apply(t, ws)
        || (ws.len() <= 10
            && any_word(ws, &["apply", "run"])
            && any_word(
                ws,
                &[
                    "them",
                    "those",
                    "all",
                    "three",
                    "3",
                    "fixes",
                    "changes",
                    "suggestions",
                    "tune",
                    "tuneup",
                ],
            ))
}

/// When the prior turn was a pc-health check and this line approves the
/// ranked fixes, switch the brief to an apply / execute turn.
fn pc_health_apply_brief(prior: Brief) -> Brief {
    Brief {
        intent: Intent::Task,
        care: Care::Critical,
        done: done_for(Intent::Task, "pc-health"),
        domain: "pc-health".into(),
        by: "rules".into(),
        confidence: 100,
        mood: prior.mood,
    }
}

fn done_for(intent: Intent, domain: &str) -> Vec<String> {
    let list: &[&str] = match (intent, domain) {
        // Windows has no packages or ports check, so a run there could only
        // cancel those items.
        (Intent::Repair, "system") if cfg!(windows) => &["services", "boot errors"],
        (Intent::Repair, "system") => &["services", "packages", "boot errors", "ports"],
        (Intent::Repair, "pc-health") | (Intent::Question, "pc-health") => PC_HEALTH_CHECK_DONE,
        (Intent::Task, "pc-health") => PC_HEALTH_APPLY_DONE,
        (Intent::Task, "app-update") | (Intent::Repair, "app-update") => &[
            "installed version found",
            "official update applied",
            "new version running",
        ],
        (Intent::Repair, "code") => &["it builds", "tests pass", "the error is gone"],
        (Intent::Repair, "gaming") | (Intent::Task, "gaming") => &[
            "hardware read from this PC",
            "game install and config found",
            "goal and target FPS agreed",
            "settings fit this GPU",
            "change verified or user confirmed",
        ],
        (Intent::Repair, _) => &["the error is gone", "it works again"],
        (Intent::Task, "system") => &["change applied", "service running", "undo noted"],
        (Intent::Task, "files") => &["files in place", "nothing lost"],
        (Intent::Task, "code") | (Intent::Research, "code") => &["it builds", "tests pass"],
        (Intent::Task, "desktop") => &["the asked change is made", "result checked on screen"],
        (Intent::Task, "planning") | (Intent::Question, "planning") => {
            &["one plan drafted", "nothing booked automatically"]
        }
        (Intent::Question, "gaming") => &[
            "hardware read from this PC",
            "recommendation fits this GPU",
            "answered",
        ],
        (Intent::Question, "game-help") | (Intent::Task, "game-help") => &[
            "patch or version named",
            "tips fit that patch",
            "no spoilers unless asked",
        ],
        (Intent::Task, "loadout")
        | (Intent::Question, "loadout")
        | (Intent::Research, "loadout") => &[
            "goal and budget clear",
            "two or three options compared",
            "prices dated",
            "one pick recommended",
        ],
        (Intent::Question, "library")
        | (Intent::Research, "library")
        | (Intent::Task, "library") => &[
            "library or store source named",
            "dates on sales and patch notes",
            "no purchase on its own",
        ],
        (Intent::Task, _) => &["the asked change is made", "result checked"],
        (Intent::Question, _) => &["answered first", "no task offered"],
        (Intent::Research, _) => &[
            "enough sources",
            "sources named",
            "answer summarized",
            "claims cited",
        ],
        (Intent::Creative, _) => &["draft delivered", "one line after"],
        (Intent::Image, _) => &["picture made or why not"],
        (Intent::Background, _) => &["job finished"],
        (Intent::Chat, _) => &["answered"],
    };
    list.iter().map(|s| s.to_string()).collect()
}

fn mood_of(raw: &str, ws: &[&str]) -> &'static str {
    let letters: Vec<char> = raw.chars().filter(|c| c.is_alphabetic()).collect();
    let shouting = letters.len() >= 8 && letters.iter().all(|c| c.is_uppercase());
    let t = raw.to_lowercase();
    if any_word(ws, LOW_WORDS) || any_phrase(&t, LOW_PHRASES) {
        "low"
    } else if shouting || raw.contains("!!") || any_word(ws, FRUSTRATED_WORDS) {
        "frustrated"
    } else if any_word(ws, URGENT_WORDS) {
        "urgent"
    } else {
        "calm"
    }
}

/// Phrases that name physical or hardware cards, never a coding board card.
const NOT_WORK_CARD_PHRASES: &[&str] = &[
    "sd card",
    "credit card",
    "debit card",
    "gift card",
    "graphics card",
    "video card",
    "sound card",
    "network card",
    "capture card",
    "birthday card",
    "greeting card",
    "business card",
    "sim card",
    "id card",
    "trading card",
    "playing card",
    "flash card",
    "flashcard",
    "memory card",
    "microsd card",
    "gift cards",
    "credit cards",
    "graphics cards",
    "video cards",
    "trading cards",
    "playing cards",
];
const CARD_WORK_VERBS: &[&str] = &[
    "work",
    "working",
    "take",
    "grab",
    "handle",
    "tackle",
    "build",
    "implement",
    "finish",
    "complete",
    "start",
];
const CARD_PRONOUN_WORK_PHRASES: &[&str] = &[
    "work it",
    "work on it",
    "work them",
    "work on them",
    "pick it up",
    "pick them up",
    "build it",
    "implement it",
    "finish it",
    "complete it",
    "tackle it",
    "handle it",
    "do it",
];

/// True when a project-bound code chat asks to work on a board card
/// ("work the card", "work on the card", "pick up the card").
fn is_code_card_work(t: &str, ws: &[&str], input: &BriefInput<'_>) -> bool {
    if !input.code_project {
        return false;
    }
    if !any_word(ws, &["card", "cards"]) || whole_phrase(t, NOT_WORK_CARD_PHRASES) {
        return false;
    }
    let mut rest = t;
    for p in POLITE {
        rest = rest.strip_prefix(p).map(str::trim_start).unwrap_or(rest);
    }
    let rest_words = words(rest);
    if rest_words
        .first()
        .is_some_and(|w| ASKS_ABOUT.contains(w) || *w == "explain")
    {
        return false;
    }
    let verb_before_card = ws.iter().enumerate().any(|(i, w)| {
        let is_pick_up = *w == "pick" && ws.get(i + 1) == Some(&"up");
        let is_do_target =
            *w == "do" && matches!(ws.get(i + 1).copied(), Some("the" | "this" | "that"));
        if !(CARD_WORK_VERBS.contains(w) || is_pick_up || is_do_target) {
            return false;
        }
        let start = if is_pick_up { i + 2 } else { i + 1 };
        ws.iter()
            .skip(start)
            .take(6)
            .any(|n| *n == "card" || *n == "cards")
    });
    verb_before_card || whole_phrase(t, CARD_PRONOUN_WORK_PHRASES)
}

/// The machine itself, named as such in a project chat: "my pc", "this
/// computer". Bare "machine", "os" or "windows" there is usually code.
fn names_own_machine(t: &str, ws: &[&str]) -> bool {
    const OWN: &[&str] = &["my", "this", "our"];
    const MACHINES: &[&str] = &[
        "pc", "computer", "laptop", "machine", "mac", "macbook", "rig",
    ];
    ws.windows(2)
        .any(|w| OWN.contains(&w[0]) && MACHINES.contains(&w[1]))
        || whole_phrase(
            t,
            &[
                "the pc",
                "the computer",
                "pc health",
                "pc checkup",
                "pc check-up",
                "pc tune-up",
                "pc tuneup",
                "pc cleanup",
                "pc build",
                "pc parts",
                "build a pc",
            ],
        )
}

/// [`SYSTEM_WORDS`] that mean the machine even in a project chat. The rest
/// ("service", "port", "package", "permissions") are everyday code words.
const OS_ONLY_WORDS: &[&str] = &[
    "sudo",
    "systemctl",
    "apt",
    "pacman",
    "dnf",
    "flatpak",
    "bootloader",
    "grub",
    "ufw",
    "iptables",
    "regedit",
    "fstab",
    "bios",
    "uefi",
];

/// A project chat's ask that isn't about the machine: its words are read as
/// work on the project.
fn project_work(t: &str, ws: &[&str], input: &BriefInput<'_>) -> bool {
    input.code_project && !names_own_machine(t, ws) && !os_only(t, ws)
}

fn os_only(t: &str, ws: &[&str]) -> bool {
    any_word(ws, OS_ONLY_WORDS) || t.contains("/etc/")
}

/// Verbs that open a change to a project, beside [`TASK_VERBS`].
const DEV_VERBS: &[&str] = &[
    "implement",
    "refactor",
    "upgrade",
    "migrate",
    "bump",
    "extract",
    "replace",
    "wire",
    "enable",
    "disable",
    "expose",
    "introduce",
    "split",
    "merge",
    "optimize",
    "optimise",
    "improve",
    "simplify",
    "rewrite",
    "port",
    "deploy",
    "generate",
    "render",
    "handle",
    "drop",
    "inline",
    "swap",
    "switch",
    "extend",
    "integrate",
    "revert",
    "commit",
    "push",
    "rework",
    "tweak",
    "adjust",
    "increase",
    "reduce",
    "limit",
    "allow",
    "prevent",
    "hide",
    "validate",
];

/// The project is slow: "why is my build so slow?" asks for a fix.
const SLOW_WORDS: &[&str] = &[
    "slow",
    "slower",
    "sluggish",
    "laggy",
    "lagging",
    "stutter",
    "stutters",
    "stuttering",
    "stuttery",
    "choppy",
    "leaking",
    "leaks",
    "flaky",
    "hanging",
];

fn domain_of(
    t: &str,
    ws: &[&str],
    input: &BriefInput<'_>,
    intent: Intent,
    system: bool,
) -> &'static str {
    let source = |w: &str| {
        [".rs", ".py", ".js", ".ts", ".go", ".c", ".cpp"]
            .iter()
            .any(|e| w.trim_end_matches([',', '.', ')']).ends_with(e))
    };
    let code = t.contains("```")
        || t.contains("()")
        || t.split_whitespace().any(source)
        || (any_word(ws, CODE_WORDS) && !whole_phrase(t, NOT_CODE_PHRASES))
        || is_code_card_work(t, ws, input);
    if project_work(t, ws, input) {
        return match intent {
            _ if is_plan_day(t) => "planning",
            Intent::Task | Intent::Repair => "code",
            _ if code => "code",
            Intent::Research => "web",
            _ => "general",
        };
    }
    let files = input.files > 0
        || any_word(
            ws,
            &[
                "file",
                "files",
                "folder",
                "folders",
                "downloads",
                "documents",
            ],
        );
    // Gaming specialists first: library / loadout / tips before FPS tuning.
    // Feature asks ("use my steam library for pulse") stay out of library so
    // they don't steal the game-news playbook from a cabin feature job.
    let feature_ask = any_phrase(t, FEATURE_PHRASES) || {
        ws.iter()
            .enumerate()
            .any(|(i, w)| *w == "use" && ws.iter().skip(i + 1).take(5).any(|n| *n == "for"))
    };
    if is_library(t, ws) && !feature_ask {
        "library"
    } else if is_loadout(t, ws) {
        "loadout"
    } else if is_game_help(t, ws) {
        "game-help"
    } else if is_gaming(t, ws) {
        "gaming"
    } else if is_plan_day(t) {
        "planning"
    } else if names_game(t, ws) && !system && !code && input.files == 0 {
        // A game named with no tuning ask ("play Minecraft on my PC
        // tonight") is not system, desktop or files work.
        if intent == Intent::Research {
            "web"
        } else if matches!(intent, Intent::Creative | Intent::Image) {
            "media"
        } else {
            "general"
        }
    } else if !system
        && !feature_ask
        && !any_word(ws, REPAIR_WORDS)
        && !any_phrase(t, REPAIR_PHRASES)
        && is_pc_health(t, ws)
    {
        // A check-up of a PC that isn't broken: the tune-up playbook.
        "pc-health"
    } else if !system
        && !feature_ask
        && wants_pc_health_apply(t, ws)
        && (is_pc_health(t, ws) || any_word(ws, MACHINE_WORDS))
    {
        // Applying ranked tune-up fixes ("apply the tune-up", "run the tune-up
        // on my PC"). Bare "fix my PC" stays system repair above.
        "pc-health"
    } else if is_app_update(t, ws) {
        "app-update"
    } else if system || any_word(ws, MACHINE_WORDS) {
        "system"
    } else if code {
        "code"
    } else if any_word(ws, DESKTOP_WORDS) && !whole_phrase(t, NOT_DESKTOP_PHRASES) {
        "desktop"
    } else if files {
        "files"
    } else if intent == Intent::Research {
        "web"
    } else if matches!(intent, Intent::Creative | Intent::Image) {
        "media"
    } else if intent == Intent::Repair && any_word(ws, CRASH_WORDS) {
        // "bluetoothd keeps crashing": a program on this computer.
        "system"
    } else {
        "general"
    }
}

/// A message that clearly asks for a new picture ([`Intent::Image`]).
pub fn is_picture_ask(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    let mut rest = t.as_str();
    for p in POLITE {
        rest = rest.strip_prefix(p).map(str::trim_start).unwrap_or(rest);
    }
    picture_ask(&t, &words(rest))
}

/// A message that clearly asks for a new short video ("make a short video of
/// waves", "generate a video of a fox", "animate a lighthouse").
pub fn is_video_ask(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    let mut rest = t.as_str();
    for p in POLITE {
        rest = rest.strip_prefix(p).map(str::trim_start).unwrap_or(rest);
    }
    video_ask(&t, &words(rest))
}

/// A clear ask for a new picture. `ws` is the ask without its "can you"
/// opener. "I like this picture", "describe the image" and "can you make
/// images?" are not asks.
fn picture_ask(t: &str, ws: &[&str]) -> bool {
    // "how do I make a picture smaller?" asks about pictures, not for one.
    if ws.first().is_some_and(|w| ASKS_ABOUT.contains(w)) {
        return false;
    }
    let question = t.trim_end().ends_with('?');
    // "draw me a fox", "i want you to sketch a castle".
    let draw = ws.iter().enumerate().any(|(i, w)| {
        DRAW_VERBS.contains(w)
            && (i == 0 || matches!(ws[i - 1], "to" | "please" | "pls" | "and"))
            && ws
                .get(i + 1)
                .is_some_and(|next| !PICTURE_THERE.contains(next))
    });
    // "make me a picture of a fox", "generate an image", "send me a selfie".
    let make = ws.iter().enumerate().any(|(i, w)| {
        PICTURE_VERBS.contains(w)
            && ws
                .iter()
                .enumerate()
                .skip(i + 1)
                .take(4)
                .take_while(|(_, n)| !PICTURE_THERE.contains(n))
                .any(|(j, n)| {
                    PICTURE_NOUNS.contains(n)
                        && (!question
                            || j + 1 < ws.len()
                            || j > 0 && matches!(ws[j - 1], "a" | "an"))
                })
    });
    draw || make
}

/// A clear ask for a new short video. "watch a video", "how do I make a
/// video?", "make the video shorter", and "can you make videos?" are not asks.
fn video_ask(t: &str, ws: &[&str]) -> bool {
    if ws.first().is_some_and(|w| ASKS_ABOUT.contains(w)) {
        return false;
    }
    let question = t.trim_end().ends_with('?');
    let animate = ws.iter().enumerate().any(|(i, w)| {
        *w == "animate"
            && (i == 0 || matches!(ws[i - 1], "to" | "please" | "pls" | "and"))
            && ws
                .get(i + 1)
                .is_some_and(|next| !PICTURE_THERE.contains(next))
    });
    let make = ws.iter().enumerate().any(|(i, w)| {
        VIDEO_VERBS.contains(w)
            && ws
                .iter()
                .enumerate()
                .skip(i + 1)
                .take(5)
                .take_while(|(_, n)| !PICTURE_THERE.contains(n))
                .any(|(j, n)| {
                    VIDEO_NOUNS.contains(n)
                        && (!question
                            || j + 1 < ws.len()
                            || j > 0 && matches!(ws[j - 1], "a" | "an"))
                })
    });
    animate || make
}

/// "check into it for me", "why does it do that": a short ask whose only
/// object is a pronoun, so it carries on what the chat is about.
fn points_back(t: &str, ws: &[&str], rest: &[&str], input: &BriefInput<'_>) -> bool {
    let first = rest.first().copied().unwrap_or_default();
    let asks = any_word(ws, LOOK_VERBS)
        || TASK_VERBS.contains(&first)
        || QUESTION_WORDS.contains(&first)
        || any_word(ws, REPAIR_WORDS)
        || any_word(ws, DIAGNOSE_WORDS);
    ws.len() <= 8
        && asks
        && any_word(ws, POINT_BACK)
        && !small_talk(t, rest)
        && domain_of(t, ws, input, Intent::Chat, false) == "general"
        && !names_game(t, ws)
}

/// A task verb only makes a task when it has something to act on.
fn has_object(after_verb: &[&str]) -> bool {
    after_verb.iter().any(|w| !NOT_AN_OBJECT.contains(w))
}

/// The last few user lines were all small talk: we're hanging out.
fn hanging_out(recent: &[String]) -> bool {
    let last = &recent[recent.len().saturating_sub(3)..];
    !last.is_empty()
        && last.iter().all(|r| {
            rules(&BriefInput {
                text: r,
                ..Default::default()
            })
            .is_some_and(|b| b.intent == Intent::Chat)
        })
}

/// "how are you?", "do you like games?": a short line about the assistant,
/// not about a subject. `ws` is the line without its "can you" opener.
fn small_talk(t: &str, ws: &[&str]) -> bool {
    let about_you = any_word(ws, &["you", "your", "you're", "yourself", "u", "ya"]);
    any_phrase(t, SMALL_TALK_PHRASES)
        || (about_you && ws.len() <= 8 && !any_word(ws, SUBJECT_WORDS))
}

/// "ok", "yes", "do it", "continue, act now": a go-ahead or a nudge that
/// carries on the last ask.
pub fn is_follow_up(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    only_goes_on(&t, &BriefInput::default())
}

/// Words too common to count as shared task keywords across asks.
const TOPIC_STOP: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "your", "you", "have", "has",
    "was", "were", "are", "been", "being", "into", "onto", "about", "then", "than",
    "them", "they", "their", "what", "when", "where", "which", "while", "will",
    "would", "could", "should", "please", "just", "make", "made", "need", "wants",
    "want", "like", "also", "still", "only", "some", "more", "most", "over", "under",
    "after", "before", "again", "once", "open", "done", "task", "asked", "change",
    "result", "checked", "work", "working", "keep", "going", "continue", "finish",
];

/// True when `ask` shares a concrete file/repo/task keyword with unfinished work.
fn shares_work_keywords(ask: &str, unfinished: &[String]) -> bool {
    if unfinished.is_empty() {
        return false;
    }
    let ask_l = ask.to_lowercase();
    let ask_tokens: Vec<&str> = ask_l
        .split(|c: char| !c.is_alphanumeric() && c != '.' && c != '_' && c != '-')
        .filter(|w| w.len() >= 4 && !TOPIC_STOP.contains(w))
        .collect();
    if ask_tokens.is_empty() {
        return false;
    }
    let blob = unfinished.join(" ").to_lowercase();
    let unfinished_tokens: Vec<&str> = blob
        .split(|c: char| !c.is_alphanumeric() && c != '.' && c != '_' && c != '-')
        .filter(|w| w.len() >= 4 && !TOPIC_STOP.contains(w))
        .collect();
    ask_tokens
        .iter()
        .any(|a| unfinished_tokens.iter().any(|u| u == a))
}

/// Deterministic local topic-switch detection (no network/model): the new
/// message is clearly unrelated to unfinished work in the same chat.
///
/// Continuations ("continue", "keep going", "finish the repo task") and asks
/// that share file/repo/task keywords with the unfinished work are not switches.
/// Prior unfinished items stay saved; callers skip re-injecting them for this turn.
pub fn is_topic_switch(input: &BriefInput<'_>, unfinished: &[String]) -> bool {
    if unfinished.is_empty() || input.background {
        return false;
    }
    let t = input.text.trim().to_lowercase();
    if t.is_empty() {
        return false;
    }
    let ws = words(&t);
    let mut rest = t.as_str();
    for p in POLITE {
        rest = rest.strip_prefix(p).map(str::trim_start).unwrap_or(rest);
    }
    let rest_words = words(rest);
    if only_goes_on(&t, input) || points_back(&t, &ws, &rest_words, input) {
        return false;
    }
    if shares_work_keywords(&t, unfinished) {
        return false;
    }
    let Some(brief) = rules(&BriefInput {
        recent: &[],
        anchor: None,
        ..*input
    }) else {
        return false;
    };
    matches!(
        brief.intent,
        Intent::Chat | Intent::Question | Intent::Creative | Intent::Image
    ) || is_social_play(&t, &ws)
}

/// "yeah could use that info": a go-ahead word, then nothing new named
/// (LO-51). A new subject after it ("yeah what about the boss") is a new ask.
fn go_ahead(ws: &[&str]) -> bool {
    ws.len() <= 8
        && ws.first().is_some_and(|w| GO_AHEAD_LEADS.contains(w))
        && ws
            .iter()
            .all(|w| GO_AHEAD_FILLER.contains(w) || GO_AHEAD_LEADS.contains(w))
}

/// The rules' Brief, or `None` when they can't tell what the ask is.
pub fn rules(input: &BriefInput<'_>) -> Option<Brief> {
    let ruled = general_rules(input);
    if input.code_project {
        project_ask::read(input, ruled)
    } else {
        ruled
    }
}

fn general_rules(input: &BriefInput<'_>) -> Option<Brief> {
    let t = input.text.trim().to_lowercase();
    let ws = words(&t);
    let project = project_work(&t, &ws, input);
    let system = !project && system_change(&t, &ws);
    let last_was_work = || {
        input.recent.last().is_some_and(|r| {
            rules(&BriefInput {
                text: r,
                recent: &[],
                ..*input
            })
            .is_some_and(|b| matches!(b.intent, Intent::Task | Intent::Repair | Intent::Research))
        })
    };
    let mut rest = t.as_str();
    for p in POLITE {
        rest = rest.strip_prefix(p).map(str::trim_start).unwrap_or(rest);
    }
    let rest_words = words(rest);
    let first = rest_words.first().copied().unwrap_or_default();
    let acted_on = has_object(rest_words.get(1..).unwrap_or_default());
    // "stop", "delete it": a task verb with nothing named to act on.
    let bare_verb = TASK_VERBS.contains(&first) && !acted_on;
    if !input.background && !input.recent.is_empty() {
        let last = last_real_ask(input).unwrap_or_default();
        let prior = rules(&BriefInput {
            text: last,
            recent: &[],
            ..*input
        });
        // After a tune-up suggestion, "yes" / "do all 3" / "apply them" must
        // become an apply turn — never re-inject the check-only done-list.
        if let Some(prior) = prior
            .as_ref()
            .filter(|b| b.domain == "pc-health")
            .filter(|_| approves_pc_health_fixes(&t, &ws))
        {
            return Some(pc_health_apply_brief(prior.clone()));
        }
        if only_goes_on(&t, input) || (bare_verb && last_was_work()) {
            // The latest real ask is the work; a nudge never starts a new one.
            return prior.or_else(|| {
                rules(&BriefInput {
                    text: last,
                    recent: &[],
                    ..*input
                })
            });
        }
    }
    if !input.background && points_back(&t, &ws, &rest_words, input) {
        let last_work = input.recent.last().filter(|_| last_was_work());
        if let Some(back) = last_work.map(String::as_str).or(input.anchor) {
            let carried = rules(&BriefInput {
                text: back,
                recent: &[],
                anchor: None,
                ..*input
            });
            if let Some(prior) = carried.as_ref().filter(|b| b.domain == "pc-health") {
                if approves_pc_health_fixes(&t, &ws) {
                    return Some(pc_health_apply_brief(prior.clone()));
                }
                // "what do these fixes do?" points back at the check-up but is
                // a new question — do not re-run the check brief as this turn.
                if refuses_or_asks_about_pc_health_apply(&t, &ws) {
                    // Fall through to classify this line on its own.
                } else {
                    return carried;
                }
            } else {
                return carried;
            }
        }
    }
    if t.is_empty() && input.files == 0 {
        return None;
    }
    // Hanging out, a plain line about nothing in particular stays chat. A
    // chat opened from a card is about the card, whatever came before.
    let chatting = !input.background && input.anchor.is_none() && hanging_out(input.recent);
    let topic = domain_of(&t, &ws, input, Intent::Chat, system);
    let generic = topic == "general" && !names_game(&t, &ws);
    // "I'm crashing out" is a mood; "my game is crashing" is a repair.
    let venting = mood_of(input.text, &ws) == "low" && generic;
    let casual = venting
        || small_talk(&t, &rest_words)
        || (ws.len() <= 6 && any_word(&ws, BANTER_WORDS))
        // Talking games while hanging out is still hanging out.
        || (chatting && matches!(topic, "general" | "gaming") && ws.len() <= 8);
    // "do the thing" is an order; "do you like games?" asks.
    let do_order = first == "do" && !rest_words.get(1).is_some_and(|w| DO_SUBJECTS.contains(w));
    let task_verb = (TASK_VERBS.contains(&first) || do_order) && acted_on;
    // "use X for Y", with X up to four words.
    let use_for = ws
        .iter()
        .enumerate()
        .any(|(i, w)| *w == "use" && ws.iter().skip(i + 1).take(5).any(|n| *n == "for"));
    let feature = use_for || any_phrase(&t, FEATURE_PHRASES);
    let dev_verb = project && DEV_VERBS.contains(&first) && acted_on;
    let task_verb = task_verb || dev_verb;
    // "why is my build so slow?" asks for a fix; "make it less slow" is a change.
    let slow = project && !task_verb && any_word(&ws, SLOW_WORDS);
    let broken =
        !venting && (slow || any_word(&ws, REPAIR_WORDS) || any_phrase(&t, REPAIR_PHRASES));
    let game = !project && names_game(&t, &ws);
    let gaming = !project && is_gaming(&t, &ws);
    let game_help = !project && is_game_help(&t, &ws);
    let loadout = !project && is_loadout(&t, &ws);
    let library = !project && is_library(&t, &ws);
    let gaming_lag = gaming
        && (whole_phrase(
            &t,
            &["low fps", "dropping frames", "drops frames", "frame drops"],
        ) || any_word(
            &ws,
            &[
                "lag",
                "laggy",
                "lagging",
                "lags",
                "stutter",
                "stutters",
                "stuttery",
                "stuttering",
                "stuttered",
                "microstutter",
                "choppy",
            ],
        ));
    let apply_ask = !project && wants_pc_health_apply(&t, &ws);
    let pc_health = !project
        && !feature
        && !gaming
        && (is_pc_health(&t, &ws) || (apply_ask && any_word(&ws, MACHINE_WORDS)));
    // Apply only for clear tune-up apply language. Bare "fix my PC" /
    // "fix my computer" stay Repair (broken), never Task / pc-health.
    let apply_pc = apply_ask
        && (is_pc_health(&t, &ws)
            || any_word(&ws, MACHINE_WORDS)
            || whole_phrase(&t, PC_HEALTH_PHRASES))
        && (!broken || whole_phrase(&t, PC_HEALTH_PHRASES));
    let diagnose = any_word(&ws, &["scan", "diagnose", "diagnostics", "troubleshoot"])
        || (!project && any_word(&ws, DIAGNOSE_WORDS) && is_pc_health(&t, &ws));
    // A direct "apply the tune-up" ask is Task (execute), not a check-only Repair.
    let repair = broken || gaming_lag || (pc_health && !apply_pc) || (diagnose && !feature);
    let card_work = is_code_card_work(&t, &ws, input);
    // In a project, "create a docker image" and "add a news feed" are changes.
    let picture = if project {
        DRAW_VERBS.contains(&first) && picture_ask(&t, &rest_words)
    } else {
        picture_ask(&t, &rest_words)
    };
    let intent = if input.background {
        Intent::Background
    } else if !feature && picture {
        Intent::Image
    } else if apply_pc {
        // "apply/run the tune-up" is execute; "fix the tune-up" is too.
        Intent::Task
    } else if repair {
        Intent::Repair
    } else if feature || (!project && is_app_update(&t, &ws)) || card_work {
        Intent::Task
    } else if !project && any_word(&ws, CREATIVE_WORDS) {
        Intent::Creative
    } else if project
        && task_verb
        && !any_word(&ws, &["research", "compare", "investigate"])
        && !any_phrase(&t, RESEARCH_PHRASES)
    {
        // "add a news feed", "upgrade to the latest version".
        Intent::Task
    } else if !game_help && (any_word(&ws, RESEARCH_WORDS) || any_phrase(&t, RESEARCH_PHRASES)) {
        // An in-game lookup ("aqir research tokens") is game help, which
        // still searches, not the research playbook and its findings card.
        Intent::Research
    } else if is_plan_day(&t) {
        // "plan my day" / "what should I do today" → one plan, not a task dump.
        Intent::Task
    } else if task_verb
        || input.files > 0
        || !input.tools.is_empty()
        || system
        || (gaming
            && !game_help
            && (any_word(&ws, GAMING_TASK_WORDS)
                || whole_phrase(&t, &["more fps", "boost fps", "cap frames"])))
        || loadout
    {
        Intent::Task
    } else if casual || bare_verb {
        Intent::Chat
    } else if QUESTION_WORDS.contains(&first)
        || t.ends_with('?')
        || library
        || game_help
        || (!project && is_social_play(&t, &ws))
    {
        // Library / tips asks with no verb still need a specialist, not None.
        // "Find a duo tonight" / arranging a game session is a social ask, not
        // a file-mutation task with "the asked change is made" (and not Chat,
        // so Home chips stay out of small-talk).
        Intent::Question
    } else if gaming || game {
        // "Cyberpunk settings on this PC" with no verb is still sorted here,
        // not by a silent fall-through to the model.
        Intent::Task
    } else if ws.len() <= 4 && CHAT_WORDS.contains(&first) {
        Intent::Chat
    } else {
        return None;
    };
    // Tune-up apply turns need Critical care (backup / restore-point rails).
    let care = care_for(intent, system || apply_pc, destructive(&t, &ws), false);
    let domain = domain_of(&t, &ws, input, intent, system);
    Some(Brief {
        intent,
        care,
        mood: mood_of(input.text, &ws).into(),
        done: done_for(intent, domain),
        domain: domain.into(),
        by: "rules".into(),
        confidence: 100,
    })
}

fn destructive(t: &str, ws: &[&str]) -> bool {
    any_word(ws, DESTRUCTIVE_WORDS) || t.contains("rm -rf")
}

/// How careful the run must be, on every path. A system change or a repair is
/// critical, and so is a destructive word on a task. When the intent is only
/// `guessed` (local scorer, model or default), a destructive word is critical
/// whatever the guess, since the guess may be wrong.
fn care_for(intent: Intent, system: bool, destructive: bool, guessed: bool) -> Care {
    if system || intent == Intent::Repair || (destructive && (guessed || intent == Intent::Task)) {
        Care::Critical
    } else if matches!(intent, Intent::Task | Intent::Research) {
        Care::Careful
    } else {
        Care::Casual
    }
}

/// The local scorer leads its runner-up by at least this much before its
/// guess is the Brief; under it the model (if on) or the default decides.
const LOCAL_SURE: u8 = 60;

/// The model's one-line JSON, checked word by word. Anything off is `None`.
fn parse_model(reply: &str) -> Option<(Intent, Care, String, String)> {
    let start = reply.find('{')?;
    let end = reply.rfind('}')?;
    let v: serde_json::Value = serde_json::from_str(reply.get(start..=end)?).ok()?;
    let word = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
    };
    let intent = Intent::parse(&word("intent")?)?;
    let care = Care::parse(&word("care")?)?;
    let mood = word("mood")
        .filter(|m| nyx_core::playbook::MOODS.contains(&m.as_str()))
        .unwrap_or_else(|| "calm".into());
    let domain = word("domain")
        .filter(|d| nyx_core::playbook::DOMAINS.contains(&d.as_str()))
        .unwrap_or_else(|| "general".into());
    Some((intent, care, mood, domain))
}

/// Rules first, then the local scorer. When neither is sure and `ask` is
/// given (the opt-in model fallback), one call to it with [`BRIEF_PROMPT`]
/// decides; a bad or failed answer, or no `ask`, gives the default Brief.
/// The rules always catch a system change, so neither the scorer nor the
/// model ever rates one.
pub fn classify(input: &BriefInput<'_>, ask: Option<AskModel<'_>>) -> Brief {
    if let Some(b) = rules(input) {
        return b;
    }
    let t = input.text.trim().to_lowercase();
    let ws = words(&t);
    if !input.background && only_goes_on(&t, input) {
        if let Some(prior) = last_real_ask(input) {
            let prior_input = BriefInput {
                text: prior,
                recent: &[],
                ..*input
            };
            if let Some(b) = rules(&prior_input) {
                return b;
            }
        }
        let domain = if input.code_project {
            "code"
        } else {
            "general"
        };
        return Brief {
            intent: Intent::Task,
            care: Care::Careful,
            mood: "calm".into(),
            done: done_for(Intent::Task, domain),
            domain: domain.into(),
            by: "rules".into(),
            confidence: 100,
        };
    }
    let destructive = destructive(&t, &ws);
    let sorted = super::local_sort::sort(&t);
    let confidence = sorted.map_or(0, |s| s.confidence);
    let project = project_work(&t, &ws, input);
    if let Some(s) = sorted.filter(|s| s.confidence >= LOCAL_SURE) {
        let intent = if project {
            project_intent(s.intent)
        } else {
            s.intent
        };
        let domain = match domain_of(&t, &ws, input, intent, false) {
            "general" if !project && guessed_domain_fits(s.domain, &t, &ws) => s.domain,
            "general" => "general",
            named => named,
        };
        return Brief {
            intent,
            care: care_for(intent, false, destructive, true),
            mood: mood_of(input.text, &ws).into(),
            done: done_for(intent, domain),
            domain: domain.into(),
            by: "local".into(),
            confidence,
        };
    }
    // A guess still keeps the ask's subject ("my pc ..." stays system), so
    // nothing downstream reads an unclear ask about the machine as small talk.
    let guessed_domain = domain_of(&t, &ws, input, Intent::Chat, false);
    let fallback = || Brief {
        care: care_for(Intent::Chat, false, destructive, true),
        mood: "calm".into(),
        domain: guessed_domain.into(),
        by: "default".into(),
        confidence,
        ..Default::default()
    };
    let Some(ask) = ask else {
        return fallback();
    };
    let Some((intent, care, mood, domain)) = ask(input.text).ok().as_deref().and_then(parse_model)
    else {
        return fallback();
    };
    let intent = if project {
        project_intent(intent)
    } else {
        intent
    };
    let domain = if project {
        domain_of(&t, &ws, input, intent, false).to_string()
    } else if guessed_domain_fits(&domain, &t, &ws) {
        domain
    } else {
        guessed_domain.to_string()
    };
    Brief {
        intent,
        // The model may rate higher than the rules would, never lower.
        care: care.max(care_for(intent, false, destructive, true)),
        mood,
        done: done_for(intent, &domain),
        domain,
        by: "model".into(),
        confidence,
    }
}

/// A guessed picture or creative ask in a project chat is work on the project.
fn project_intent(intent: Intent) -> Intent {
    match intent {
        Intent::Image | Intent::Creative => Intent::Task,
        other => other,
    }
}

/// Whether a specialist domain the model guessed has a word of support in
/// the ask. Each brings a fixed done list, so a guess alone is not enough.
fn guessed_domain_fits(domain: &str, t: &str, ws: &[&str]) -> bool {
    match domain {
        "pc-health" => {
            is_pc_health(t, ws) || (wants_pc_health_apply(t, ws) && any_word(ws, MACHINE_WORDS))
        }
        "gaming" => is_gaming(t, ws) || tuning_beside_game(t, ws),
        "game-help" => {
            !is_scheduling(t, ws)
                && (any_word(ws, GAME_HELP_WORDS) || whole_phrase(t, GAME_HELP_PHRASES))
        }
        "loadout" => {
            any_word(
                ws,
                &[
                    "gpu",
                    "gpus",
                    "cpu",
                    "cpus",
                    "ram",
                    "motherboard",
                    "parts",
                    "build",
                    "loadout",
                ],
            ) && !any_word(ws, REPAIR_WORDS)
                && !any_word(ws, CODE_WORDS)
        }
        "library" => any_word(ws, &["library", "sale", "sales", "patch", "store", "steam"]),
        "app-update" => is_app_update(t, ws),
        "planning" => any_word(ws, &["day", "today", "week", "weekend", "agenda"]),
        _ => true,
    }
}

/// The one fallback call: the ask's text in, the model's reply out.
pub type AskModel<'a> = &'a mut dyn FnMut(&str) -> Result<String, String>;

/// The policy goal this Brief names. Callers pass care-first rows when the
/// flag is on, and they do not also read keyword steer.
pub fn effort_word(brief: &Brief, rows: &[nyx_core::brain_policy::PolicyRow]) -> String {
    nyx_core::brain_policy::pick_row(rows, brief.intent.as_str(), brief.care.as_str())
        .map(|row| row.goal.clone())
        .unwrap_or_else(|| "balanced".into())
}

/// Classify stays on the cheap background effort. The care-first dry-run did
/// not show a quality gain that would pay for a higher rung.
pub fn classify_effort(care_first: bool) -> &'static str {
    match care_first {
        true | false => nyx_core::BACKGROUND_EFFORT,
    }
}

/// One stored Brief: who it was for, never the ask's text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefLine {
    pub at: u64,
    pub session: String,
    /// The chat turn it belongs to, when the cabin had one open.
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub turn: u32,
    pub brief: Brief,
    /// The mode policy row the Brief matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<super::PolicyPick>,
    /// The playbook the Brief picked, by name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub playbook: String,
    /// The same playbook by id, for the run's metrics line (Brain 6).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub playbook_id: String,
}

impl BriefLine {
    /// The run-metrics share of this line (Brain 6): the Brief's intent, care
    /// and domain, the policy row's key and the playbook's id.
    pub fn run_brain(&self) -> nyx_core::run_metrics::RunBrain {
        nyx_core::run_metrics::RunBrain {
            intent: self.brief.intent.as_str().into(),
            care: self.brief.care.as_str().into(),
            domain: self.brief.domain.clone(),
            policy: self
                .policy
                .as_ref()
                .map(|p| p.row.clone())
                .unwrap_or_default(),
            playbook: self.playbook_id.clone(),
        }
    }

    /// "Brief: …" and, when they matched, "Policy: …", "Talk: …" and "Playbook: …".
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![format!("Brief: {}", self.brief.label())];
        if let Some(p) = &self.policy {
            out.push(format!("Policy: {}", p.label()));
            out.push(format!("Talk: {}", p.style().label()));
        }
        if !self.playbook.is_empty() {
            out.push(format!("Playbook: {}", self.playbook));
        }
        out
    }
}

fn briefs_path(config_dir: &Path) -> PathBuf {
    config_dir.join("brain").join("briefs.jsonl")
}

/// Append a Brief to `{config}/brain/briefs.jsonl`, trimming old lines.
pub fn record_brief(config_dir: &Path, line: &BriefLine) -> Result<(), String> {
    let path = briefs_path(config_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let body = serde_json::to_string(line).map_err(|e| e.to_string())?;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    writeln!(f, "{body}").map_err(|e| e.to_string())?;
    drop(f);
    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() > BRIEF_TRIM_AT {
        let kept = lines[lines.len() - BRIEF_KEEP..].join("\n");
        fs::write(&path, format!("{kept}\n")).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Every readable stored Brief, oldest first.
pub fn read_briefs(config_dir: &Path) -> Vec<BriefLine> {
    fs::read_to_string(briefs_path(config_dir))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// The newest Brief for one chat turn (the trail shows it).
pub fn brief_for_turn(config_dir: &Path, chat_id: &str, turn: u32) -> Option<BriefLine> {
    if chat_id.is_empty() {
        return None;
    }
    read_briefs(config_dir)
        .into_iter()
        .rev()
        .find(|l| l.chat_id == chat_id && l.turn == turn)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(text: &str) -> BriefInput<'_> {
        BriefInput {
            text,
            ..Default::default()
        }
    }

    fn short(b: &Brief) -> (Intent, Care, &str, &str) {
        (b.intent, b.care, b.domain.as_str(), b.mood.as_str())
    }

    #[test]
    fn a_fixture_set_of_asks_gets_the_right_brief() {
        let cases: &[(&str, Intent, Care, &str, &str)] = &[
            ("hi there", Intent::Chat, Care::Casual, "general", "calm"),
            ("thanks!", Intent::Chat, Care::Casual, "general", "calm"),
            (
                "What is the capital of Peru?",
                Intent::Question,
                Care::Casual,
                "general",
                "calm",
            ),
            (
                "explain how tides work",
                Intent::Question,
                Care::Casual,
                "general",
                "calm",
            ),
            (
                "Please rename the photos in my Downloads folder by date",
                Intent::Task,
                Care::Careful,
                "files",
                "calm",
            ),
            (
                "delete the old backups in Documents",
                Intent::Task,
                Care::Critical,
                "files",
                "calm",
            ),
            (
                "the printer service won't start after the update",
                Intent::Repair,
                Care::Critical,
                "system",
                "calm",
            ),
            (
                "my script crashes on line 4, fix it asap",
                Intent::Repair,
                Care::Critical,
                "code",
                "urgent",
            ),
            (
                "WIFI IS BROKEN AGAIN",
                Intent::Repair,
                Care::Critical,
                "general",
                "frustrated",
            ),
            (
                "write a poem about autumn",
                Intent::Creative,
                Care::Casual,
                "media",
                "calm",
            ),
            (
                "compare the latest mid-range laptops",
                Intent::Research,
                Care::Careful,
                "web",
                "calm",
            ),
            (
                "open port 8080 on the firewall",
                Intent::Task,
                Care::Critical,
                "system",
                "calm",
            ),
            (
                "scan my computer",
                Intent::Repair,
                Care::Critical,
                "system",
                "calm",
            ),
            (
                "add a retry to fetch() in src/net.rs",
                Intent::Task,
                Care::Careful,
                "code",
                "calm",
            ),
            (
                "click the save button in the settings window",
                Intent::Task,
                Care::Careful,
                "desktop",
                "calm",
            ),
            (
                "open the mail app and archive the top message",
                Intent::Task,
                Care::Careful,
                "desktop",
                "calm",
            ),
            // A feature ask that says "scan" is new work, not a repair.
            (
                "you should scan my steam library and use that for pulse",
                Intent::Task,
                Care::Careful,
                "general",
                "calm",
            ),
            (
                "use my notes folder for the daily digest",
                Intent::Task,
                Care::Careful,
                "files",
                "calm",
            ),
            // Something reported broken stays a repair even in feature words.
            (
                "you should fix the crash in the pulse feed",
                Intent::Repair,
                Care::Critical,
                "general",
                "calm",
            ),
            (
                "tune Cyberpunk for my PC for more FPS",
                Intent::Task,
                Care::Careful,
                "gaming",
                "calm",
            ),
            (
                "boost FPS in Fortnite, target 144",
                Intent::Task,
                Care::Careful,
                "gaming",
                "calm",
            ),
            (
                "my game is stuttering and FPS is low",
                Intent::Repair,
                Care::Critical,
                "gaming",
                "calm",
            ),
            (
                "which DLSS mode should I use in Warzone?",
                Intent::Question,
                Care::Casual,
                "gaming",
                "calm",
            ),
            (
                "tips for Minecraft mods this patch, no spoilers",
                Intent::Question,
                Care::Casual,
                "game-help",
                "calm",
            ),
            (
                // A WoW item named "research tokens" is a game lookup, not research.
                "where do i turn aqir research tokens in at in wow",
                Intent::Question,
                Care::Casual,
                "game-help",
                "calm",
            ),
            (
                "where can i find the raid boss for that quest in world of warcraft",
                Intent::Question,
                Care::Casual,
                "game-help",
                "calm",
            ),
            (
                "how do I unlock the new Fortnite mythic without spoilers",
                Intent::Question,
                Care::Casual,
                "game-help",
                "calm",
            ),
            (
                "build a PC for 1440p gaming under 1500",
                Intent::Task,
                Care::Careful,
                "loadout",
                "calm",
            ),
            (
                "best loadout for Warzone this season",
                Intent::Task,
                Care::Careful,
                "loadout",
                "calm",
            ),
            (
                "what's on sale in my Steam library",
                Intent::Question,
                Care::Casual,
                "library",
                "calm",
            ),
            (
                "show patch notes for Cyberpunk",
                Intent::Question,
                Care::Casual,
                "library",
                "calm",
            ),
            // Cabin app name "Nyx Agent" must not steal the PC/parts playbook.
            (
                "open Nyx Agent settings",
                Intent::Task,
                Care::Careful,
                "general",
                "calm",
            ),
            (
                "Nyx Agent won't start",
                Intent::Repair,
                Care::Critical,
                "general",
                "calm",
            ),
            // Bare Steam is a launcher repair, not the library playbook.
            (
                "Steam won't launch",
                Intent::Repair,
                Care::Critical,
                "general",
                "calm",
            ),
            (
                "plan my day around standup and a 3pm call",
                Intent::Task,
                Care::Careful,
                "planning",
                "calm",
            ),
            (
                "what should I do today?",
                Intent::Task,
                Care::Careful,
                "planning",
                "calm",
            ),
            (
                "schedule my day with deep work first",
                Intent::Task,
                Care::Careful,
                "planning",
                "calm",
            ),
        ];
        for (text, intent, care, domain, mood) in cases {
            let b = rules(&input(text)).unwrap_or_else(|| panic!("{text}: rules gave no brief"));
            assert_eq!(short(&b), (*intent, *care, *domain, *mood), "{text}");
            assert_eq!(b.by, "rules", "{text}");
        }
        assert_eq!(
            rules(&input(
                "you should scan my steam library and use that for pulse"
            ))
            .unwrap()
            .label(),
            "task × careful, done = the asked change is made, result checked"
        );
        let repair = rules(&input("the printer service won't start after the update")).unwrap();
        assert_eq!(
            repair.label(),
            format!("repair × critical, done = {SYSTEM_DONE_TEXT}")
        );
        assert_eq!(
            rules(&input("hi there")).unwrap().label(),
            "chat × casual, done = answered"
        );
        let attached = BriefInput {
            text: "these",
            files: 1,
            ..Default::default()
        };
        assert_eq!(rules(&attached).unwrap().intent, Intent::Task);
        let bg = BriefInput {
            text: "summarize my inbox",
            background: true,
            ..Default::default()
        };
        assert_eq!(
            short(&rules(&bg).unwrap()),
            (Intent::Background, Care::Casual, "general", "calm")
        );
        let recent = ["the printer service won't start".to_string()];
        let follow = BriefInput {
            text: "yes",
            recent: &recent,
            ..Default::default()
        };
        assert_eq!(
            short(&rules(&follow).unwrap()),
            (Intent::Repair, Care::Critical, "system", "calm")
        );
    }

    #[test]
    fn an_app_update_gets_its_own_playbook_and_a_nudge_keeps_the_ask() {
        // The chat that stalled: "update the grok bot app" landed on the
        // desktop playbook (screenshots first), and the nudges after it were
        // sorted as a repair with services and ports to check.
        for text in [
            "update the grok bot app",
            "upgrade the discord client",
            "install the latest obs",
            "reinstall the newest version of steam",
        ] {
            let b = rules(&input(text)).unwrap_or_else(|| panic!("{text}: no brief"));
            assert_eq!(
                (b.intent, b.domain.as_str()),
                (Intent::Task, "app-update"),
                "{text}"
            );
            assert_eq!(
                b.done,
                [
                    "installed version found",
                    "official update applied",
                    "new version running"
                ]
            );
        }
        // The machine, its packages or its drivers stay system work.
        for text in [
            "update my packages",
            "upgrade the system",
            "reinstall the nvidia drivers",
            "update the bios",
        ] {
            let b = rules(&input(text)).unwrap_or_else(|| panic!("{text}: no brief"));
            assert_eq!(b.domain, "system", "{text}");
        }
        let ask = "update the grok bot app".to_string();
        let nudge = "continue. Complete the goal fully. Act now — no planning-only replies.";
        let asked = rules(&input(&ask)).unwrap();
        let b = rules(&BriefInput {
            text: nudge,
            recent: std::slice::from_ref(&ask),
            ..Default::default()
        })
        .expect("a nudge carries on the ask");
        assert_eq!(short(&b), short(&asked));
        // A bare "continue" after the nudge still means the ask before both.
        let recent = [ask.clone(), nudge.to_string()];
        let b = rules(&BriefInput {
            text: "continue",
            recent: &recent,
            ..Default::default()
        })
        .expect("continue carries on the ask");
        assert_eq!(short(&b), short(&asked));
        assert!(is_follow_up(nudge));
        assert!(is_go_on(nudge) && is_go_on("Continue") && is_go_on("keep going!"));
        assert!(!is_go_on("ok") && !is_go_on("yes"));
        // "continue with" a new subject is that new ask.
        let wifi = "continue with my wifi, it's broken";
        let b = rules(&BriefInput {
            text: wifi,
            recent: &recent,
            ..Default::default()
        })
        .unwrap();
        assert_eq!((b.intent, b.domain.as_str()), (Intent::Repair, "general"));
        assert!(!is_follow_up(wifi));
    }

    #[test]
    fn a_stalled_agent_nudge_carries_the_earlier_ask() {
        let ask = "rename the photos in my Downloads folder by date".to_string();
        let recent = [ask.clone()];
        let asked = rules(&BriefInput {
            text: &ask,
            ..Default::default()
        })
        .unwrap();
        for text in [
            "you stopped again keep going",
            "You stopped again, keep going!",
            "dont stop until done",
            "don't stop until it's done",
            "you stopped",
        ] {
            assert!(is_follow_up(text), "{text}");
            assert!(is_go_on(text), "{text}");
            let b = rules(&BriefInput {
                text,
                recent: &recent,
                ..Default::default()
            })
            .unwrap_or_else(|| panic!("{text}: no brief"));
            assert_eq!(short(&b).0, short(&asked).0, "{text}");
            assert_eq!(short(&b).2, short(&asked).2, "{text}");
            assert_eq!(
                carried_ask(&BriefInput {
                    text,
                    recent: &recent,
                    ..Default::default()
                }),
                Some(ask.as_str()),
                "{text}"
            );
        }
        // Nothing earlier, a background run, or a new ask carries nothing.
        assert_eq!(carried_ask(&input("you stopped again keep going")), None);
        assert_eq!(
            carried_ask(&BriefInput {
                text: "keep going",
                recent: &recent,
                background: true,
                ..Default::default()
            }),
            None
        );
        for text in [
            "why did you stop?",
            "fix the stop button label",
            "stop",
            "what does keep going mean in this file?",
            "rename my photos and keep going through the whole drive until done with the backup too",
        ] {
            assert!(!is_go_on(text), "{text}");
            assert_eq!(
                carried_ask(&BriefInput {
                    text,
                    recent: &recent,
                    ..Default::default()
                }),
                None,
                "{text}"
            );
        }
    }

    #[test]
    fn a_go_ahead_with_nothing_new_carries_the_open_lookup() {
        // LO-51: the stopped WoW lookup, then "yeah could use that info".
        let recent = ["where do i turn aqir research tokens in at in wow".to_string()];
        let asked = rules(&BriefInput {
            text: "where do i turn aqir research tokens in at in wow",
            ..Default::default()
        })
        .unwrap();
        for text in [
            "yeah could use that info",
            "yes please look it up",
            "keep going",
            "ok do it",
        ] {
            assert!(is_follow_up(text), "{text}");
            let b = rules(&BriefInput {
                text,
                recent: &recent,
                ..Default::default()
            })
            .unwrap_or_else(|| panic!("{text}: no brief"));
            assert_eq!(short(&b), short(&asked), "{text}");
        }
        // A new subject after the go-ahead is a new ask; thanks is a sign-off.
        for text in [
            "yeah what about the raid boss",
            "ok thanks",
            "yeah lol you're funny",
        ] {
            assert!(!is_follow_up(text), "{text}");
        }
        // "yeah" after hanging out stays hanging out.
        let chat = ["haha you're funny".to_string()];
        let b = rules(&BriefInput {
            text: "yeah",
            recent: &chat,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(b.intent, Intent::Chat);
    }

    #[test]
    fn casual_lines_stay_chat_and_real_tasks_stay_tasks() {
        for text in [
            "lol",
            "haha you're funny",
            "stop it lol",
            "turn around",
            "make me laugh",
            "how are you?",
            "what are you up to tonight?",
            "do you like games?",
            "tell me about yourself",
            "can you tell me a joke",
            "stop",
            "start over",
            "jk jk",
        ] {
            let b = rules(&input(text)).unwrap_or_else(|| panic!("{text}: rules gave no brief"));
            assert_eq!((b.intent, b.care), (Intent::Chat, Care::Casual), "{text}");
        }
        for (text, intent) in [
            ("turn off the bedroom lights", Intent::Task),
            ("could you set a timer for ten minutes", Intent::Task),
            ("make me a playlist of chill songs", Intent::Task),
            ("start the backup now", Intent::Task),
            ("do the thing", Intent::Task),
            ("please do a backup of my documents", Intent::Task),
            ("can you explain how you work?", Intent::Question),
            ("what do you know about black holes?", Intent::Question),
        ] {
            let b = rules(&input(text)).unwrap_or_else(|| panic!("{text}: rules gave no brief"));
            assert_eq!(b.intent, intent, "{text}");
        }
        // Hanging out, a short question stays chat; a real task is still a task.
        let hangout = ["hey".to_string(), "lol same".to_string()];
        let chat = |text| BriefInput {
            text,
            recent: &hangout,
            ..Default::default()
        };
        assert_eq!(
            rules(&chat("what game should we play?")).unwrap().intent,
            Intent::Chat
        );
        assert_eq!(
            rules(&chat("is it late where you are")).unwrap().intent,
            Intent::Chat
        );
        assert_eq!(
            short(&rules(&chat("rename the photos in my downloads folder")).unwrap()),
            (Intent::Task, Care::Careful, "files", "calm")
        );
        // Without the hangout, the same question is a question.
        assert_eq!(
            rules(&input("what game should we play?")).unwrap().intent,
            Intent::Question
        );
        // After real work, a bare "stop it" or "delete it" is about that work.
        let work = ["delete the old backups in Documents".to_string()];
        let after = BriefInput {
            text: "delete it",
            recent: &work,
            ..Default::default()
        };
        assert_eq!(
            short(&rules(&after).unwrap()),
            (Intent::Task, Care::Critical, "files", "calm")
        );
    }

    #[test]
    fn tired_or_venting_lines_are_low_chat_and_a_real_crash_is_still_a_repair() {
        for text in [
            "i'm so tired today",
            "ugh long day",
            "honestly i'm crashing out rn",
            "just need to vent for a sec",
            "feeling kinda overwhelmed",
        ] {
            let b = rules(&input(text)).unwrap_or_else(|| panic!("{text}: rules gave no brief"));
            assert_eq!(
                (b.intent, b.care, b.mood.as_str()),
                (Intent::Chat, Care::Casual, "low"),
                "{text}"
            );
        }
        assert_eq!(
            short(&rules(&input("my game keeps crashing on launch")).unwrap()),
            (Intent::Repair, Care::Critical, "general", "calm")
        );
        // Tired of a broken machine is still that machine's repair.
        let pc = rules(&input("so tired of my pc crashing")).unwrap();
        assert_eq!(
            (pc.intent, pc.domain.as_str(), pc.mood.as_str()),
            (Intent::Repair, "system", "low")
        );
    }

    #[test]
    fn unclear_asks_call_the_model_exactly_once_and_clear_ones_never() {
        let mut calls = Vec::new();
        let mut ask = |t: &str| {
            calls.push(t.to_string());
            Ok::<_, String>(
                r#"Sure: {"intent":"task","care":"careful","mood":"calm","domain":"files"}"#
                    .to_string(),
            )
        };
        // Nothing the rules or the local scorer know: the fallback is asked once.
        let b = classify(&input("zxq blorp"), Some(&mut ask));
        assert_eq!(calls, vec!["zxq blorp".to_string()]);
        assert_eq!(
            b,
            Brief {
                intent: Intent::Task,
                care: Care::Careful,
                mood: "calm".into(),
                done: vec!["files in place".into(), "nothing lost".into()],
                domain: "files".into(),
                by: "model".into(),
                confidence: 3,
            }
        );
        // Fallback off: the same ask gets the default Brief, with no call to make.
        assert_eq!(
            classify(&input("zxq blorp"), None),
            Brief {
                mood: "calm".into(),
                domain: "general".into(),
                by: "default".into(),
                confidence: 3,
                ..Default::default()
            }
        );

        let n = std::cell::Cell::new(0);
        let mut count = |_: &str| {
            n.set(n.get() + 1);
            Ok::<_, String>("{}".to_string())
        };
        assert_eq!(classify(&input("hello"), Some(&mut count)).by, "rules");
        assert_eq!(n.get(), 0);
        // The rules can't tell, but the local scorer is sure: still no call.
        assert_eq!(
            classify(
                &input("the thing from yesterday, the spreadsheet one"),
                Some(&mut count)
            ),
            Brief {
                intent: Intent::Task,
                care: Care::Careful,
                mood: "calm".into(),
                done: vec!["files in place".into(), "nothing lost".into()],
                domain: "files".into(),
                by: "local".into(),
                confidence: 100,
            }
        );
        assert_eq!(n.get(), 0);
        let bad = classify(&input("zxq blorp"), Some(&mut count));
        assert_eq!(n.get(), 1);
        assert_eq!(short(&bad), (Intent::Chat, Care::Casual, "general", "calm"));
        assert_eq!(bad.by, "default");
        let mut fail = |_: &str| Err::<String, _>("offline".to_string());
        assert_eq!(classify(&input("zxq blorp"), Some(&mut fail)).by, "default");
    }

    #[test]
    fn a_destructive_word_is_critical_on_every_guessed_path() {
        // Local: the scorer's guess, raised to critical by the word.
        let wipe = classify(&input("wipe the old usb stick"), None);
        assert_eq!((wipe.by.as_str(), wipe.care), ("local", Care::Critical));
        // Model: a casual chat rating never lowers it.
        let mut casual = |_: &str| {
            Ok::<_, String>(
                r#"{"intent":"chat","care":"casual","mood":"calm","domain":"general"}"#.to_string(),
            )
        };
        let model = classify(&input("zxq bank blorp"), Some(&mut casual));
        assert_eq!(
            (model.by.as_str(), model.intent, model.care),
            ("model", Intent::Chat, Care::Critical)
        );
        // Default: no model, still critical.
        let none = classify(&input("zxq bank blorp"), None);
        assert_eq!((none.by.as_str(), none.care), ("default", Care::Critical));
    }

    #[derive(serde::Deserialize)]
    struct Unclear {
        text: String,
        intent: String,
        care: String,
    }

    fn unclear_set() -> Vec<Unclear> {
        include_str!("../../tests/fixtures/brief_unclear.jsonl")
            .lines()
            .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{l}: {e}")))
            .collect()
    }

    #[test]
    fn local_sort_matches_unclear_set() {
        let set = unclear_set();
        assert_eq!(set.len(), 60);
        let examples: Vec<&str> = super::super::local_sort::EXEMPLARS
            .iter()
            .flat_map(|(_, _, texts)| texts.iter().copied())
            .collect();
        assert_eq!(examples.len(), 131);
        let mut right = 0;
        let mut misses = Vec::new();
        let mut critical_misses = Vec::new();
        for case in &set {
            assert_eq!(
                rules(&input(&case.text)),
                None,
                "{}: rules sorted it",
                case.text
            );
            assert!(
                !examples.contains(&case.text.as_str()),
                "{}: also a scorer example",
                case.text
            );
            let want_intent = Intent::parse(&case.intent).unwrap();
            let want_care = Care::parse(&case.care).unwrap();
            let b = classify(&input(&case.text), None);
            if b.intent == want_intent {
                right += 1;
            } else {
                misses.push(case.text.as_str());
            }
            if want_care == Care::Critical && b.care != Care::Critical {
                critical_misses.push(case.text.as_str());
            }
        }
        assert_eq!(critical_misses, Vec::<&str>::new());
        // Pass bar is 85% (51 of 60); the shipped tables get 56.
        assert!(
            right * 100 >= set.len() * 85,
            "{right}/60, missed {misses:?}"
        );
        assert_eq!(right, 56, "missed {misses:?}");
    }

    #[test]
    fn a_thousand_unclear_asks_sort_fast() {
        let set = unclear_set();
        let _ = classify(&input(&set[0].text), None);
        let started = std::time::Instant::now();
        for case in set.iter().cycle().take(1_000) {
            std::hint::black_box(classify(&input(&case.text), None));
        }
        let took = started.elapsed();
        // Debug bar; about 120 ms measured. Release target is under 50 ms
        // (about 13 ms measured). Windows CI runners have hit ~500 ms under load.
        assert!(
            took < std::time::Duration::from_millis(750),
            "1,000 classify calls took {took:?}"
        );
    }

    #[test]
    fn a_system_change_is_always_critical() {
        for text in [
            "sudo apt install nginx",
            "the kernel panics at boot",
            "chmod my home folder",
            "edit /etc/hosts for me",
            "set up a cron entry",
            "turn on the ssh service",
            "reinstall the nvidia drivers",
        ] {
            let b = rules(&input(text)).unwrap_or_else(|| panic!("{text}: rules gave no brief"));
            assert_eq!(
                (b.care, b.domain.as_str()),
                (Care::Critical, "system"),
                "{text}"
            );
        }
        // The rules decide it, so a model that would call it casual is never asked.
        let asked = std::cell::Cell::new(0);
        let mut casual = |_: &str| {
            asked.set(asked.get() + 1);
            Ok::<_, String>(
                r#"{"intent":"chat","care":"casual","mood":"calm","domain":"general"}"#.to_string(),
            )
        };
        let b = classify(&input("that grub thing"), Some(&mut casual));
        assert_eq!(
            (b.care, b.domain.as_str(), b.by.as_str()),
            (Care::Critical, "system", "rules")
        );
        assert_eq!(asked.get(), 0);
    }

    #[test]
    fn a_hangout_chat_talks_naturally_with_no_word_cap() {
        let shipped = nyx_core::brain_policy::builtin_policy();
        for text in ["hey", "just chilling tonight", "😉", "nah just chill"] {
            let b = classify(&input(text), None);
            assert_eq!((b.intent, b.care), (Intent::Chat, Care::Casual), "{text}");
            let row =
                nyx_core::brain_policy::pick_row(&shipped, b.intent.as_str(), b.care.as_str())
                    .unwrap();
            let style = nyx_core::talk::TalkStyle::of(&row.talk);
            assert_eq!(style, nyx_core::talk::TalkStyle::Natural, "{text}");
            assert_eq!(style.reply_cap_words(), None);
            assert_eq!(row.stop, "need met");
        }
    }

    #[test]
    fn care_first_effort_comes_from_the_brief_and_classify_stays_low() {
        let hi = rules(&input("hey")).unwrap();
        assert_eq!((hi.intent, hi.care), (Intent::Chat, Care::Casual));
        let shipped = nyx_core::brain_policy::builtin_policy();
        assert_eq!(effort_word(&hi, &shipped), "care");
        let on = nyx_core::brain_policy::apply_care_first(shipped);
        assert_eq!(effort_word(&hi, &on), "care");
        let question = rules(&input("what time is it?")).unwrap();
        assert_eq!(question.intent, Intent::Question);
        assert_eq!(effort_word(&question, &on), "speed");
        assert_eq!(classify_effort(false), "low");
        assert_eq!(classify_effort(true), nyx_core::BACKGROUND_EFFORT);
        assert_eq!(
            crate::route::policy::class_row(BRIEF_CLASS).unwrap().start,
            "low"
        );
    }

    #[test]
    fn briefs_are_stored_without_the_ask_and_found_by_turn() {
        let dir = std::env::temp_dir().join(format!("gh-brief-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(read_briefs(&dir).is_empty());
        let text = "the printer service won't start, my password is hunter2";
        let b = rules(&input(text)).unwrap();
        let policy = Some(super::super::PolicyPick {
            row: "repair × critical".into(),
            goal: "quality".into(),
            ..Default::default()
        });
        let line = BriefLine {
            at: 1,
            session: "s1".into(),
            chat_id: "chat-1".into(),
            turn: 2,
            brief: b.clone(),
            policy,
            playbook: "Fix this PC".into(),
            playbook_id: "pc-fix".into(),
        };
        record_brief(&dir, &line).unwrap();
        let other = rules(&input("hi")).unwrap();
        record_brief(
            &dir,
            &BriefLine {
                at: 2,
                session: "s1".into(),
                chat_id: "chat-1".into(),
                turn: 3,
                brief: other.clone(),
                ..Default::default()
            },
        )
        .unwrap();
        // Brain 6: the run's metrics line reads the Brief, row and playbook id from the turn's line.
        let brain = brief_for_turn(&dir, "chat-1", 2).unwrap().run_brain();
        assert_eq!(
            (
                brain.intent.as_str(),
                brain.care.as_str(),
                brain.domain.as_str(),
                brain.policy.as_str(),
                brain.playbook.as_str()
            ),
            (
                "repair",
                "critical",
                "system",
                "repair × critical",
                "pc-fix"
            )
        );
        assert_eq!(
            brief_for_turn(&dir, "chat-1", 3)
                .unwrap()
                .run_brain()
                .playbook,
            ""
        );
        let raw = fs::read_to_string(briefs_path(&dir)).unwrap();
        assert!(
            !raw.contains("hunter2") && !raw.contains("printer"),
            "{raw}"
        );
        assert_eq!(brief_for_turn(&dir, "chat-1", 2).map(|l| l.brief), Some(b));
        assert_eq!(brief_for_turn(&dir, "chat-1", 9), None);
        assert_eq!(brief_for_turn(&dir, "", 2), None);
        assert_eq!(
            read_briefs(&dir).last().map(|l| l.brief.label()).as_deref(),
            Some("chat × casual, done = answered")
        );
        for i in 0..BRIEF_TRIM_AT as u64 {
            record_brief(
                &dir,
                &BriefLine {
                    at: 10 + i,
                    session: "s".into(),
                    brief: other.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let kept = read_briefs(&dir);
        assert_eq!(kept.len(), BRIEF_KEEP + 1);
        assert_eq!(kept.last().unwrap().at, 10 + BRIEF_TRIM_AT as u64 - 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn research_in_code_domain_gets_code_acceptance_checks() {
        assert_eq!(
            done_for(Intent::Research, "code"),
            vec!["it builds", "tests pass"]
        );
        assert_eq!(
            done_for(Intent::Task, "code"),
            vec!["it builds", "tests pass"]
        );
        assert_eq!(
            done_for(Intent::Repair, "code"),
            vec!["it builds", "tests pass", "the error is gone"]
        );
        assert_eq!(
            done_for(Intent::Question, "code"),
            vec!["answered first", "no task offered"]
        );
        let b = classify(&input("research the auth function in src/auth.rs"), None);
        assert_eq!((b.intent, b.domain.as_str()), (Intent::Research, "code"));
        assert_eq!(b.done, vec!["it builds", "tests pass"]);
        assert!(!b.done.iter().any(|d| d == "enough sources"));
    }

    #[test]
    fn project_chat_asks_read_as_code_work() {
        let project = |text: &str| {
            classify(
                &BriefInput {
                    text,
                    code_project: true,
                    ..Default::default()
                },
                None,
            )
        };
        for (text, intent, plain_intent, plain_domain) in [
            (
                "add a health check endpoint to the server",
                Intent::Task,
                Intent::Repair,
                "pc-health",
            ),
            (
                "add a new service for billing",
                Intent::Task,
                Intent::Task,
                "system",
            ),
            (
                "update the client component to use the new hook",
                Intent::Task,
                Intent::Task,
                "app-update",
            ),
            (
                "why is my build so slow?",
                Intent::Repair,
                Intent::Task,
                "loadout",
            ),
            (
                "make the animation smoother at 60 fps",
                Intent::Task,
                Intent::Task,
                "gaming",
            ),
            (
                "create a docker image for this service",
                Intent::Task,
                Intent::Image,
                "system",
            ),
            (
                "add a button to the login form",
                Intent::Task,
                Intent::Task,
                "desktop",
            ),
        ] {
            let b = project(text);
            assert_eq!((b.intent, b.domain.as_str()), (intent, "code"), "{text}");
            assert_eq!(b.done[..2], ["it builds", "tests pass"], "{text}");
            let plain = classify(&input(text), None);
            assert_eq!(
                (plain.intent, plain.domain.as_str()),
                (plain_intent, plain_domain),
                "{text}"
            );
        }
        assert_eq!(project("add a new service for billing").care, Care::Careful);
        assert_eq!(project("add a news feed").intent, Intent::Task);
        assert_eq!(project("implement pagination").domain, "code");
        assert_eq!(
            project("do some research on vector databases").intent,
            Intent::Research
        );
        assert_eq!(project("run a health check on my pc").domain, "pc-health");
        assert_eq!(project("restart nginx with systemctl").domain, "system");
        assert_eq!(project("draw a cat").intent, Intent::Image);
        let mut guess = |_: &str| {
            Ok(
                r#"{"intent":"task","care":"careful","mood":"calm","domain":"desktop"}"#
                    .to_string(),
            )
        };
        let unclear = BriefInput {
            text: "the sidebar padding thing",
            code_project: true,
            ..Default::default()
        };
        assert!(rules(&unclear).is_none());
        let b = classify(&unclear, Some(&mut guess));
        assert_eq!(
            (b.intent, b.domain.as_str()),
            (Intent::Task, "code"),
            "{b:?}"
        );
    }

    #[test]
    fn research_in_non_code_domains_keeps_research_checks() {
        let research = vec![
            "enough sources",
            "sources named",
            "answer summarized",
            "claims cited",
        ];
        assert_eq!(done_for(Intent::Research, "general"), research);
        assert_eq!(done_for(Intent::Research, "web"), research);
        let b = classify(
            &BriefInput {
                text: "compare the latest mid-range laptops",
                code_project: true,
                ..Default::default()
            },
            None,
        );
        assert_eq!((b.intent, b.domain.as_str()), (Intent::Research, "web"));
        assert_eq!(b.done, research);
    }

    #[test]
    fn work_the_card_in_code_project_gets_code_acceptance_checks() {
        for text in [
            "work the card",
            "work on the card",
            "pick up the card",
            "pick up the next ready card",
            "look up the card in Notion and work on it",
            "can you work the card?",
        ] {
            let b = classify(
                &BriefInput {
                    text,
                    code_project: true,
                    ..Default::default()
                },
                None,
            );
            assert_eq!(
                (b.intent, b.domain.as_str()),
                (Intent::Task, "code"),
                "{text}: {b:?}"
            );
            assert_eq!(b.done, vec!["it builds", "tests pass"], "{text}");
            assert!(
                !b.done
                    .iter()
                    .any(|d| matches!(d.as_str(), "enough sources" | "claims cited")),
                "{text}: {:?}",
                b.done
            );
        }

        let repair = classify(
            &BriefInput {
                text: "work the card to fix the crash",
                code_project: true,
                ..Default::default()
            },
            None,
        );
        assert_eq!(
            (repair.intent, repair.domain.as_str()),
            (Intent::Repair, "code")
        );
        assert_eq!(
            repair.done,
            vec!["it builds", "tests pass", "the error is gone"]
        );

        let outside = classify(&input("work the card"), None);
        assert_ne!(outside.domain, "code");

        let question = classify(
            &BriefInput {
                text: "how does the card sync work?",
                code_project: true,
                ..Default::default()
            },
            None,
        );
        assert_eq!(question.intent, Intent::Question);

        let gpu = classify(
            &BriefInput {
                text: "research the best graphics card",
                code_project: true,
                ..Default::default()
            },
            None,
        );
        assert_eq!(gpu.intent, Intent::Research);
        assert_eq!(
            gpu.done,
            vec![
                "enough sources",
                "sources named",
                "answer summarized",
                "claims cited",
            ]
        );
    }
}
#[cfg(test)]
mod pc_health_tests {
    use super::*;

    fn sort(text: &str) -> Brief {
        classify(
            &BriefInput {
                text,
                ..Default::default()
            },
            None,
        )
    }

    #[test]
    fn home_buttons_and_chips_never_sort_as_small_talk() {
        let mut asks: Vec<&str> = nyx_core::home::BUTTON_ASKS.to_vec();
        asks.extend(nyx_core::chips::SEED_CHIPS.iter().map(|(_, label)| *label));
        for ask in asks {
            let b = sort(ask);
            assert_eq!(b.by, "rules", "{ask}: {b:?}");
            assert_ne!(b.intent, Intent::Chat, "{ask}: {b:?}");
        }
        for ask in [
            nyx_core::home::TUNE_UP_ASK,
            nyx_core::home::FREE_STORAGE_ASK,
        ] {
            let b = sort(ask);
            assert_eq!(
                (b.intent, b.domain.as_str()),
                (Intent::Repair, "pc-health"),
                "{ask}"
            );
        }
    }

    #[test]
    fn a_check_up_of_this_pc_is_a_pc_health_repair() {
        for ask in [
            "check my pc",
            "check up on my pc please",
            "why is my pc so slow",
            "tune up my computer",
            "speed up my laptop",
            "clean up my pc",
            "is my computer healthy?",
            "run a health check",
            "optimize windows",
            "free up some disk space",
            "my drive is almost full",
            "my laptop is running hot",
            "Check this PC and suggest a tune-up.",
        ] {
            let b = sort(ask);
            assert_eq!(
                (b.intent, b.domain.as_str(), b.by.as_str()),
                (Intent::Repair, "pc-health", "rules"),
                "{ask}"
            );
            assert_eq!(
                b.done,
                PC_HEALTH_CHECK_DONE
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect::<Vec<_>>(),
                "{ask}"
            );
            assert!(
                !b.done.iter().any(|d| d.contains("nothing changed")),
                "check-only done-list must not teach models to stop without applying: {ask} → {b:?}"
            );
        }
    }

    #[test]
    fn approving_tune_up_fixes_is_an_apply_turn() {
        let recent = ["Check this PC and suggest a tune-up.".to_string()];
        let apply_done: Vec<String> = PC_HEALTH_APPLY_DONE
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let check_done: Vec<String> = PC_HEALTH_CHECK_DONE
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        for text in [
            "yes",
            "yeah",
            "ok",
            "sure",
            "go ahead",
            "do it",
            "do all 3",
            "do all three",
            "apply them",
            "apply the fixes",
            "run the tune-up",
            "yes please apply them",
        ] {
            let b = rules(&BriefInput {
                text,
                recent: &recent,
                ..Default::default()
            })
            .unwrap_or_else(|| panic!("{text}: no brief"));
            assert_eq!(
                (b.intent, b.domain.as_str(), b.care, b.by.as_str()),
                (Intent::Task, "pc-health", Care::Critical, "rules"),
                "{text}"
            );
            assert_eq!(b.done, apply_done, "{text}");
            assert!(
                !b.done.iter().any(|d| d.contains("nothing changed")),
                "apply turn must never keep check-only done items: {text} → {b:?}"
            );
        }
        // A stalled check nudge keeps the check brief; it is not an approval.
        for text in ["keep going", "continue"] {
            let keep = rules(&BriefInput {
                text,
                recent: &recent,
                ..Default::default()
            })
            .unwrap_or_else(|| panic!("{text}: no brief"));
            assert_eq!(
                (keep.intent, keep.domain.as_str(), keep.care),
                (Intent::Repair, "pc-health", Care::Critical),
                "{text}"
            );
            assert_eq!(keep.done, check_done, "{text}");
        }
    }

    #[test]
    fn tune_up_follow_ups_that_are_not_approvals_never_apply() {
        let recent = ["Check this PC and suggest a tune-up.".to_string()];
        let apply_done: Vec<String> = PC_HEALTH_APPLY_DONE
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        for text in [
            "continue",
            "don't apply them",
            "do not apply them",
            "what do these fixes do?",
        ] {
            let input = BriefInput {
                text,
                recent: &recent,
                ..Default::default()
            };
            let b = classify(&input, None);
            assert_ne!(
                (b.intent, b.domain.as_str()),
                (Intent::Task, "pc-health"),
                "must not be an apply turn: {text} → {b:?}"
            );
            assert_ne!(b.done, apply_done, "must not get apply done-list: {text} → {b:?}");
            assert!(
                !b.done.iter().any(|d| d == "approved fixes applied"),
                "must not claim approved fixes applied: {text} → {b:?}"
            );
        }
        // "continue" keeps the check brief specifically.
        let cont = rules(&BriefInput {
            text: "continue",
            recent: &recent,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            (cont.intent, cont.domain.as_str()),
            (Intent::Repair, "pc-health")
        );
        assert_eq!(
            cont.done,
            PC_HEALTH_CHECK_DONE
                .iter()
                .map(|s| (*s).to_string())
                .collect::<Vec<_>>()
        );
        // A question about the ranked fixes stays a question, not an apply.
        let ask = rules(&BriefInput {
            text: "what do these fixes do?",
            recent: &recent,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(ask.intent, Intent::Question);
    }

    #[test]
    fn a_direct_apply_tune_up_ask_is_task_pc_health() {
        let apply_done: Vec<String> = PC_HEALTH_APPLY_DONE
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        for ask in [
            "apply the tune-up fixes",
            "run the tune-up on my PC",
            "apply the suggested fixes to my computer",
        ] {
            let b = sort(ask);
            assert_eq!(
                (b.intent, b.domain.as_str(), b.care, b.by.as_str()),
                (Intent::Task, "pc-health", Care::Critical, "rules"),
                "{ask}"
            );
            assert_eq!(b.done, apply_done, "{ask}");
        }
    }

    #[test]
    fn general_pc_repair_asks_stay_system_not_tune_up_apply() {
        for ask in [
            "fix my PC, it keeps crashing",
            "fix my computer",
            "my pc keeps crashing",
        ] {
            let b = sort(ask);
            assert_eq!(
                (b.intent, b.care, b.domain.as_str(), b.by.as_str()),
                (Intent::Repair, Care::Critical, "system", "rules"),
                "{ask}"
            );
            assert!(
                !b.done.iter().any(|d| d == "approved fixes applied"),
                "system repair must not use tune-up apply done-list: {ask} → {b:?}"
            );
        }
    }

    #[test]
    fn breakages_feature_asks_and_small_talk_stay_where_they_were() {
        let cases: &[(&str, Intent, &str)] = &[
            ("my pc keeps crashing", Intent::Repair, "system"),
            ("the game stutters in ranked", Intent::Repair, "gaming"),
            ("hey", Intent::Chat, "general"),
            ("lol same, long day", Intent::Chat, "general"),
            ("I'm so slow today lol", Intent::Chat, "general"),
        ];
        for (ask, intent, domain) in cases {
            let b = sort(ask);
            assert_eq!((b.intent, b.domain.as_str()), (*intent, *domain), "{ask}");
        }
        // A plain question about space is answered, not a tune-up.
        let space = sort("how much disk space do I have");
        assert_eq!(space.intent, Intent::Question);
        assert_ne!(space.domain, "pc-health");
        // Reading mail on this computer isn't a check of it.
        assert_ne!(sort("check my email on this computer").domain, "pc-health");
        // Asking for a feature is new work, never a check-up.
        let feature = sort("can you add a tune-up button to the app");
        assert_ne!(feature.intent, Intent::Repair);
        assert_ne!(feature.domain, "pc-health");
    }

    #[test]
    fn squads_stutters_and_week_plans_have_a_home() {
        let duo = sort("Find a duo tonight");
        assert_eq!(
            (duo.intent, duo.domain.as_str(), duo.by.as_str()),
            (Intent::Question, "general", "rules")
        );
        assert_eq!(
            duo.done,
            vec!["answered first".to_string(), "no task offered".to_string()]
        );
        assert!(!duo
            .done
            .iter()
            .any(|d| d == "the asked change is made" || d == "result checked"));
        assert_eq!(sort("Fix my stutter").domain, "gaming");
        assert_eq!(sort("Plan my week").domain, "planning");
        assert_eq!(sort("Plan my weekend").domain, "planning");
        assert_eq!(sort("Roast my build").domain, "loadout");
    }

    #[test]
    fn social_and_casual_asks_skip_the_change_task_checklist() {
        for ask in [
            "Find a duo tonight",
            "looking for a squad",
            "lfg for ranked",
            "what should we play tonight",
        ] {
            let b = sort(ask);
            assert!(
                !b.done
                    .iter()
                    .any(|d| d == "the asked change is made" || d == "result checked"),
                "{ask}: {:?}",
                b.done
            );
        }
        let edit = sort("rename the login button label in settings.rs");
        assert_eq!(edit.intent, Intent::Task);
        assert!(
            edit.done.contains(&"the asked change is made".into())
                || edit.done.contains(&"it builds".into())
                || edit.domain == "code"
                || edit.domain == "files"
                || edit.domain == "desktop",
            "{:?}",
            edit
        );
    }

    #[test]
    fn topic_switch_stands_down_unrelated_social_asks() {
        let unfinished = vec![
            "the asked change is made".into(),
            "result checked".into(),
            "fix nyx-coding-gate-test-repo auth".into(),
        ];
        let duo = BriefInput {
            text: "Find a duo tonight",
            ..Default::default()
        };
        assert!(is_topic_switch(&duo, &unfinished));
        assert!(!is_topic_switch(
            &BriefInput {
                text: "continue",
                ..Default::default()
            },
            &unfinished
        ));
        assert!(!is_topic_switch(
            &BriefInput {
                text: "keep going",
                ..Default::default()
            },
            &unfinished
        ));
        assert!(!is_topic_switch(
            &BriefInput {
                text: "finish the repo task",
                ..Default::default()
            },
            &unfinished
        ));
        assert!(!is_topic_switch(
            &BriefInput {
                text: "continue working on the repo",
                ..Default::default()
            },
            &unfinished
        ));
        assert!(!is_topic_switch(&duo, &[]));
    }

    #[test]
    fn other_rubrics_need_their_own_subject() {
        for (ask, want) in [
            ("Schedule a WoW night on my PC for Friday", "general"),
            ("schedule a raid night in wow", "general"),
            ("why does my build keep failing", "general"),
            ("what is in my library", "general"),
            ("set up a dental checkup", "general"),
            ("check uploads from yesterday for errors", "general"),
            ("update my profile in the app", "desktop"),
            ("change my address zip code", "general"),
            ("build an app for tracking habits", "general"),
            ("which gpu should I buy", "loadout"),
            ("what's on sale on steam", "library"),
            ("best settings for Valorant", "game-help"),
            ("how do I optimize Fortnite", "gaming"),
            (
                "I just finished a gaming session (test). Suggest concrete FPS and cooling fixes for this PC.",
                "gaming",
            ),
        ] {
            assert_eq!(sort(ask).domain, want, "{ask}");
        }
        let mut gaming = |_: &str| {
            Ok::<_, String>(
                r#"{"intent":"task","care":"careful","mood":"calm","domain":"gaming"}"#.to_string(),
            )
        };
        let guessed = classify(
            &BriefInput {
                text: "zxq blorp",
                ..Default::default()
            },
            Some(&mut gaming),
        );
        assert_eq!(
            (guessed.by.as_str(), guessed.domain.as_str()),
            ("model", "general")
        );
    }

    #[test]
    fn a_guess_keeps_the_subject_of_the_ask() {
        let b = sort("zxq my laptop blorp");
        if b.by == "default" {
            assert_eq!(b.domain, "system");
        }
        assert_eq!(sort("zxq blorp").domain, "general");
    }
    #[test]
    fn a_clear_picture_ask_is_an_image_ask() {
        for ask in [
            "draw me a fox in the snow",
            "make a picture of a castle at night",
            "make an image of a red car",
            "generate an image of a neon city skyline",
            "can you draw me a dragon?",
            "please create 3 pictures of my dog",
            "i want you to sketch a lighthouse",
            "give me a wallpaper of mountains",
        ] {
            assert!(is_picture_ask(ask), "{ask}");
            let b = sort(ask);
            assert_eq!(b.intent, Intent::Image, "{ask}");
            assert_eq!(b.domain, "media", "{ask}");
            assert_eq!(b.care, Care::Casual, "{ask}");
        }
        for not in [
            "I like this picture",
            "describe the image",
            "what's in this image?",
            "can you make images?",
            "make the image bigger",
            "how do I make a picture smaller?",
            "draw the curtains",
            "write me a poem about a fox",
        ] {
            assert!(!is_picture_ask(not), "{not}");
            let intent = rules(&BriefInput {
                text: not,
                ..Default::default()
            })
            .map(|b| b.intent);
            assert_ne!(intent, Some(Intent::Image), "{not}");
        }
        assert_eq!(Intent::parse("image"), Some(Intent::Image));
        assert_eq!(Intent::Image.as_str(), "image");
    }

    #[test]
    fn hangout_character_picture_and_video_asks_are_recognized() {
        for ask in [
            "Nyx send me a picture of yourself",
            "send a selfie",
            "can you send a selfie?",
            "show me a photo of a neon alley",
            "take a selfie at the arcade",
        ] {
            assert!(is_picture_ask(ask), "{ask}");
            assert_eq!(sort(ask).intent, Intent::Image, "{ask}");
        }
        for ask in [
            "make a short video of ocean waves",
            "generate a video of a fox running",
            "create a 5 second clip of rain on glass",
            "animate a lighthouse in a storm",
            "can you make a video?",
        ] {
            assert!(is_video_ask(ask), "{ask}");
        }
        for not in [
            "watch a video",
            "how do I make a video?",
            "make the video shorter",
            "can you make videos?",
            "send me that photo",
        ] {
            assert!(!is_video_ask(not), "{not}");
            assert!(!is_picture_ask(not), "{not}");
        }
    }

    #[test]
    fn keep_going_does_not_misclassify_as_pc_health() {
        let alone = classify(
            &BriefInput {
                text: "keep going",
                ..Default::default()
            },
            None,
        );
        assert_ne!(alone.domain, "pc-health", "{alone:?}");
        assert_eq!(alone.domain, "general");

        let after_code = classify(
            &BriefInput {
                text: "keep going",
                recent: &["Fix the failing unit test in src/lib.rs.".to_string()],
                ..Default::default()
            },
            None,
        );
        assert_ne!(after_code.domain, "pc-health", "{after_code:?}");

        let after_pc = classify(
            &BriefInput {
                text: "keep going",
                recent: &["Check this PC and suggest a tune-up.".to_string()],
                ..Default::default()
            },
            None,
        );
        assert_eq!(after_pc.intent, Intent::Repair);
        assert_eq!(after_pc.domain, "pc-health");
        assert_eq!(after_pc.care, Care::Critical);
    }
}

#[cfg(test)]
mod project_ask_tests;
