import { matchSorter, rankings } from "match-sorter";
import type { Capabilities } from "../../api";
import { PRODUCT_NAME } from "../../brand";
import { isDesktopApp } from "../views/viewRegistry";
import { SECTION_LABELS, sections, type Section, type SectionsOptions } from "../../sections";

export interface SettingsSearchEntry {
  id: string;
  section: Section;
  sectionLabel: string;
  label: string;
  help: string;
  keywords: readonly string[];
  /** Text fragment used to locate and highlight the matching row inside the section pane. */
  targetText: string;
  requires?: (caps: Capabilities) => boolean;
  developerOnly?: boolean;
}

interface RawEntry {
  id: string;
  section: Section;
  label: string;
  help?: string;
  keywords?: readonly string[];
  targetText?: string;
  requires?: (caps: Capabilities) => boolean;
  developerOnly?: boolean;
}

const RAW_ENTRIES: readonly RawEntry[] = [
  // General
  {
    id: "general-desktop-control",
    section: "general",
    label: `Let ${PRODUCT_NAME} control the desktop`,
    help: `${PRODUCT_NAME} can see your screen, click and type. Halt stops desktop control and every reply.`,
    keywords: ["desktop control", "halt", "screen"],
    targetText: `Let ${PRODUCT_NAME} control the desktop`,
    requires: (c) => c.desktopControl,
  },
  {
    id: "general-bot-desktop",
    section: "general",
    label: `Bot Desktop: Let ${PRODUCT_NAME} work on its own screen`,
    help: "The desktop tools work on a hidden screen of their own, so your cursor, keys and windows stay yours.",
    keywords: ["bot desktop", "hidden screen", "virtual desktop"],
    targetText: "Bot Desktop",
    requires: (c) => c.desktopControl,
  },
  {
    id: "general-browser-attach",
    section: "general",
    label: "Your browser",
    help: `${PRODUCT_NAME}'s browser tool can work in your own browser on allowed sites with Chrome or Edge remote debugging.`,
    keywords: ["browser", "chrome", "edge", "remote debugging", "9222"],
    targetText: "Your browser",
    requires: isDesktopApp,
  },
  {
    id: "general-autostart",
    section: "general",
    label: `Start ${PRODUCT_NAME} when you sign in`,
    help: "Launch automatically at login on this computer.",
    keywords: ["autostart", "start at login", "startup", "boot"],
    targetText: `Start ${PRODUCT_NAME} when you`,
    requires: (c) => Boolean(c.autostart),
  },
  {
    id: "general-summon-hotkey",
    section: "general",
    label: `Bring up ${PRODUCT_NAME} from anywhere`,
    help: "Global summon shortcut to open the window from any app.",
    keywords: ["summon", "shortcut"],
    targetText: `Bring up ${PRODUCT_NAME} from anywhere`,
    requires: (c) => Boolean(c.summonHotkey),
  },
  {
    id: "general-notifications",
    section: "general",
    label: "Desktop notifications",
    help: "Native OS banners while the app is in the background.",
    keywords: ["notifications", "alerts", "notify", "desktop"],
    targetText: "Desktop notifications",
    requires: (c) => Boolean(c.notifications),
  },
  {
    id: "general-dnd",
    section: "general",
    label: "Do Not Disturb",
    help: "Pause in-app toasts and non-critical OS notifications; the Bell still records them.",
    keywords: ["do not disturb", "dnd", "mute", "quiet"],
    targetText: "Do Not Disturb",
    requires: (c) => Boolean(c.notifications),
  },
  {
    id: "general-notify-important",
    section: "general",
    label: "Important only",
    help: "Replies and things that need you; skip routine finishes.",
    keywords: ["important", "only important", "notifications"],
    targetText: "Important only",
    requires: (c) => Boolean(c.notifications),
  },
  {
    id: "general-notify-replies",
    section: "general",
    label: "Replies & agent runs",
    help: "Toasts and OS notifications for replies and blocked agent work.",
    keywords: ["replies", "agent", "runs", "notifications"],
    targetText: "Replies & agent runs",
    requires: (c) => Boolean(c.notifications),
  },
  {
    id: "general-notify-print-lab",
    section: "general",
    label: "Print Lab alerts",
    help: "Printer and print events. Off also keeps critical print alerts in the Bell only.",
    keywords: ["print lab", "printer", "filament", "notifications"],
    targetText: "Print Lab alerts",
    requires: (c) => Boolean(c.notifications),
  },
  {
    id: "general-notify-automations",
    section: "general",
    label: "Automations",
    help: "Finished automation runs.",
    keywords: ["automations", "notifications"],
    targetText: "Automations",
    requires: (c) => Boolean(c.notifications),
  },
  {
    id: "general-notify-updates",
    section: "general",
    label: "App updates",
    help: "Shell update notices.",
    keywords: ["updates", "version", "notifications"],
    targetText: "App updates",
    requires: (c) => Boolean(c.notifications),
  },
  {
    id: "general-notify-proactive",
    section: "general",
    label: "Pulse & proactive",
    help: "Pulse digests and proactive reminders.",
    keywords: ["pulse", "proactive", "notifications"],
    targetText: "Pulse & proactive",
    requires: (c) => Boolean(c.notifications),
  },
  {
    id: "general-print-critical-alerts",
    section: "general",
    label: "Allow critical print alerts during Do Not Disturb",
    help: "Vision Guard, print failure, stalled print, filament runout and thermal errors bypass Nyx Do Not Disturb and Quiet Hours.",
    keywords: ["print", "failure", "critical", "quiet hours", "do not disturb", "dnd", "game"],
    targetText: "Allow critical print alerts during Do Not Disturb",
    requires: (c) => Boolean(c.notifications && c.printLab),
  },
  {
    id: "general-alert-chime",
    section: "general",
    label: "Play alert chime for critical failures",
    help: "A short sound when a critical Print Lab alert goes out.",
    keywords: ["chime", "sound", "print", "alerts", "critical"],
    targetText: "Play alert chime for critical failures",
    requires: (c) => Boolean(c.notifications && c.printLab),
  },
  {
    id: "general-show-developer",
    section: "general",
    label: "Show developer settings",
    help: "Show Code settings and Workflows before you open a Code project.",
    keywords: ["developer", "show developer settings", "code settings", "workflows"],
    targetText: "Show developer settings",
    requires: (c) => Boolean(c.code),
  },

  // Account
  {
    id: "account-profile",
    section: "account",
    label: "Profile",
    help: "Your display name and picture shown in the rail and chats.",
    keywords: ["profile", "avatar", "name", "picture"],
    targetText: "Profile",
  },
  {
    id: "account-grok-signin",
    section: "account",
    label: "Grok sign-in",
    help: "Use your Grok subscription instead of API credits, or enable the unofficial Grok CLI endpoint.",
    keywords: ["grok", "supergrok", "cli proxy"],
    targetText: "Grok",
    requires: (c) => Boolean(c.grokSignIn),
  },
  {
    id: "account-priority-tier",
    section: "account",
    label: "Priority service tier",
    help: "Use priority inference capacity when an xAI API key is saved.",
    keywords: ["priority", "service tier", "fast"],
    targetText: "Priority service tier",
  },
  {
    id: "account-api-key",
    section: "account",
    label: "xAI API key",
    help: "Save or remove your xai- API key in your system keychain.",
    keywords: ["api key", "xai", "keychain"],
    targetText: "API key",
  },

  // Defaults
  {
    id: "defaults-workspace",
    section: "defaults",
    label: "Work folder",
    help: "Default workspace folder used for chats and code tasks.",
    keywords: ["workspace", "work folder", "directory", "folder"],
    targetText: "Work folder",
  },
  {
    id: "defaults-approvals",
    section: "defaults",
    label: "Approvals",
    help: "Default approval mode for agent actions and file or command steps.",
    keywords: ["approvals", "confirm"],
    targetText: "Approvals",
  },
  {
    id: "defaults-show-thinking",
    section: "defaults",
    label: "Show thinking",
    help: "Show or collapse model thinking blocks in chat replies.",
    keywords: ["thinking", "thoughts", "reasoning", "collapse"],
    targetText: "thinking",
  },

  // Behavior
  {
    id: "behavior-close-to-tray",
    section: "behavior",
    label: `Closing the window keeps ${PRODUCT_NAME} in the tray`,
    help: "Keep running in the system tray when closing the window.",
    keywords: ["tray", "close to tray", "system tray", "minimize"],
    targetText: `keeps ${PRODUCT_NAME} in the tray`,
    requires: (c) => c.tray,
  },
  {
    id: "behavior-suggestions",
    section: "behavior",
    label: "Suggestions",
    help: "A few next steps to tap in the composer, on Home and after replies. They learn from what you pick.",
    keywords: ["suggestions", "next steps", "chips", "coding", "life"],
    targetText: "Suggestions",
  },
  {
    id: "behavior-send-replies",
    section: "behavior",
    label: "Send reply suggestions on click",
    help: "Send a reply's own suggestions right away, or put them in the box to edit first.",
    keywords: ["quick chips", "send on click", "edit before send", "insert", "suggestions"],
    targetText: "Send reply suggestions on click",
  },
  {
    id: "behavior-custom-chips",
    section: "behavior",
    label: "Custom chips",
    help: "Create and pin your own suggestion chips. They show in the composer row with +N overflow.",
    keywords: ["custom chips", "pinned chips", "quick chips", "suggestions", "pin"],
    targetText: "Custom chips",
  },
  {
    id: "behavior-autocomplete",
    section: "behavior",
    label: "Sentence autocomplete",
    help: "Muted ghost text finishes your line in the composer; Tab accepts. Off by default.",
    keywords: ["autocomplete", "ghost text", "tab", "composer"],
    targetText: "Sentence autocomplete",
  },
  {
    id: "behavior-composer-glow",
    section: "behavior",
    label: "Composer glow",
    help: "Soft light around the composer while a reply comes in. Off by default.",
    keywords: ["composer glow", "glow", "composer"],
    targetText: "Composer glow",
  },
  {
    id: "behavior-activity-density",
    section: "behavior",
    label: "Activity density",
    help: "How much tool and thinking activity the chat log shows.",
    keywords: ["activity density", "density", "tool activity"],
    targetText: "Activity",
  },
  {
    id: "behavior-thinking-open",
    section: "behavior",
    label: "Keep thinking open",
    help: "Leave finished thinking open instead of folding it when the answer starts.",
    keywords: ["thinking", "thoughts", "expand", "collapse"],
    targetText: "Keep thinking open",
  },
  {
    id: "behavior-dock-panels",
    section: "behavior",
    label: "Dockable panels",
    help: "Main pages become rearrangeable tabs in side-by-side panes: drag a tab to move or split.",
    keywords: ["dock", "dockable", "panels", "tabs", "split"],
    targetText: "Dockable panels",
  },
  {
    id: "behavior-quiet-hours",
    section: "behavior",
    label: "Quiet hours",
    help: "Leave both empty for no quiet hours. Quiet hours pause toasts and non-critical OS notifications, and hold back Pulse digests.",
    keywords: ["quiet hours", "quiet", "do not disturb", "dnd", "notifications"],
    targetText: "Quiet hours start",
  },
  {
    id: "behavior-creative-moments",
    section: "behavior",
    label: "Creative Moments",
    help: "Surprise pictures in Chat, inspired by your chats, games and interests.",
    keywords: ["creative moments", "surprise pictures", "pictures", "images", "cloud pictures"],
    targetText: "Creative Moments",
  },
  {
    id: "behavior-self-improve",
    section: "behavior",
    label: "Self-improvement",
    help: "Quiet mode and self-improvement run history and saved ideas.",
    keywords: ["self improvement", "self-improvement"],
    targetText: "Self-improvement",
  },
  {
    id: "behavior-keep-tidy",
    section: "behavior",
    label: "Keep things tidy: Automatic",
    help: "Retires unused memory notes (90 days), archives idle chats (14 days), and tidies Workboard cards (30 days; auto-delete off) by default.",
    keywords: ["tidy", "keep things tidy", "memory retention", "retention", "archive", "auto-archive", "workboard", "housekeeping"],
    targetText: "Keep things tidy: Automatic",
  },
  {
    id: "behavior-screenshot-explain",
    section: "behavior",
    label: "Screenshot explain",
    help: "When you save a new screenshot, offer a small Explain chip. The image is not read until you tap.",
    keywords: ["screenshot", "explain", "capture"],
    targetText: "Screenshot explain",
  },
  {
    id: "behavior-game-companion",
    section: "behavior",
    label: "Game launch companion",
    help: "Companion prompt and game watcher settings when you launch a game.",
    keywords: ["game companion", "game watcher", "gaming"],
    targetText: "Game",
    requires: (c) => c.pulse,
  },
  {
    id: "behavior-living-wall",
    section: "behavior",
    label: "Living wall",
    help: "Living wallpaper and visual companion mood.",
    keywords: ["living wall", "wallpaper"],
    targetText: "Living wall",
  },

  // Appearance
  {
    id: "appearance-theme",
    section: "appearance",
    label: "Theme",
    help: `System follows your computer. Ops Dark, OLED Black and Soft Charcoal are the ${PRODUCT_NAME} dark themes.`,
    keywords: ["theme", "dark mode", "light mode", "colors", "ops dark", "oled", "charcoal"],
    targetText: "Theme",
  },
  {
    id: "appearance-text-size",
    section: "appearance",
    label: "Text size",
    help: "Makes text and buttons bigger everywhere.",
    keywords: ["text size", "font size", "zoom", "scale"],
    targetText: "Text size",
    requires: (c) => Boolean(c.autoSetup),
  },
  {
    id: "appearance-reduce-motion",
    section: "appearance",
    label: "Reduce motion",
    help: "Turns down animations and transitions across the interface.",
    keywords: ["reduce motion", "animations", "motion"],
    targetText: "Reduce motion",
    requires: (c) => Boolean(c.autoSetup),
  },

  // Personality
  {
    id: "personality-nyx",
    section: "personality",
    label: "How Nyx responds",
    help: "Nyx is the single personality. Change how she responds in Personal.",
    keywords: ["voice", "tone", "personality", "soul.md", "style"],
    targetText: "How Nyx responds",
  },
  {
    id: "personality-growth",
    section: "personality",
    label: "What Nyx Learned & Growth",
    help: "Review the patterns Nyx has learned and correct them.",
    keywords: ["learn", "growth", "style", "patterns"],
    targetText: "What Nyx Learned & Growth",
  },
  {
    id: "personality-get-to-know",
    section: "personality",
    label: "Run Get to know you",
    help: "Answer a few questions so Nyx knows how you like to work.",
    keywords: ["get to know you", "onboarding", "questions", "about me"],
    targetText: "Run Get to know you",
    requires: (c) => Boolean(c.autoSetup),
  },
  {
    id: "personality-adults-heat",
    section: "personality",
    label: "Adults-only and Heat",
    help: "Age confirmation and the humor Heat dial. Nyx remains one personality.",
    keywords: ["adults", "18+", "explicit", "heat", "humor"],
    targetText: "Adults-only",
  },

  // Playbooks
  {
    id: "playbooks-list",
    section: "playbooks",
    label: "Playbooks",
    help: "How the agent works through a task: look first, then safe steps, then risky ones, with a backup and check.",
    keywords: ["playbooks", "steps", "toml", "new playbook", "draft"],
    targetText: "Playbooks",
  },
  {
    id: "playbooks-workflows",
    section: "playbooks",
    label: "Workflows",
    help: "Workflows put checked steps on a Workboard card: a step is done only when its check passes.",
    keywords: ["workflows", "templates", "workboard"],
    targetText: "Workflows",
    developerOnly: true,
  },

  // Permissions
  {
    id: "permissions-command-rules",
    section: "permissions",
    label: "Command rules",
    help: "Deny blocks a command; Allow lets it run with nobody here. Deny wins.",
    keywords: ["permissions", "command rules", "allow", "deny", "rules"],
    targetText: "Command rules",
  },
  {
    id: "permissions-remembered",
    section: "permissions",
    label: "Remembered commands",
    help: "Commands allowed earlier for this project.",
    keywords: ["remembered commands", "grants"],
    targetText: "Remembered commands",
  },

  // Privacy & data
  {
    id: "privacy-offline-only",
    section: "privacy",
    label: "Offline only",
    help: `${PRODUCT_NAME} stays off the internet. Chat uses Local AI if it's set up; web search, cloud models and online connectors pause.`,
    keywords: ["offline", "offline only", "airplane", "internet", "network"],
    targetText: "Offline only",
  },
  {
    id: "privacy-encrypted-memory",
    section: "privacy",
    label: "Encrypted memory",
    help: "Whether memory on disk is sealed with your system keyring.",
    keywords: ["encrypted memory", "encryption", "sealed", "keyring"],
    targetText: "Encrypted memory",
  },
  {
    id: "privacy-files",
    section: "privacy",
    label: "Your files & data folder",
    help: "Chats you export, diagnostics bundles, screen recordings and PC reports live here and are never uploaded.",
    keywords: ["files folder", "data folder", "storage", "export", "privacy"],
    targetText: "Your files",
  },
  {
    id: "privacy-learned",
    section: "privacy",
    label: "Learned preferences & limits",
    help: "How far it may go, decisions waiting for you, and learned loops.",
    keywords: ["learned", "preferences", "autonomy"],
    targetText: "How far",
  },
  {
    id: "privacy-forget-learned-patterns",
    section: "privacy",
    label: "Forget learned patterns",
    help: "Clears learned habits, rankings, routing memory, and offsets while keeping chats, pins, settings, quiet hours, and print history.",
    keywords: ["forget", "reset", "clear", "learned patterns", "habits", "privacy"],
    targetText: "Forget learned patterns",
  },

  // Background
  {
    id: "background-automations",
    section: "background",
    label: "Background automations",
    help: "Scheduled automations runner status and next due time.",
    keywords: ["background", "automations", "next due", "runner"],
    targetText: "Automations",
  },

  // Auto setup
  {
    id: "auto-setup-tuning",
    section: "autoSetup",
    label: "Auto setup",
    help: `${PRODUCT_NAME} sets these for this PC and you, and keeps tuning them. Undo puts one back.`,
    keywords: ["auto setup", "tuning", "undo", "chat objectives"],
    targetText: "Start over",
    requires: (c) => Boolean(c.autoSetup),
  },

  // PC helpers
  {
    id: "pc-helpers-focus",
    section: "pcHelpers",
    label: "Help with the app I was just in",
    help: "When you come back, the first suggestion fits the app you left. Reads only that app's process name, once.",
    keywords: ["focus help", "app", "blender", "process"],
    targetText: "Help with the app I was just in",
    requires: (c) => Boolean(c.autoSetup),
  },
  {
    id: "pc-helpers-sleep",
    section: "pcHelpers",
    label: "Sleep when idle",
    help: "Sleep the PC after it sits idle the time you pick. Never during a game, fullscreen app, render or task.",
    keywords: ["sleep when idle", "idle", "wind down", "sleep"],
    targetText: "Sleep when idle",
    requires: (c) => Boolean(c.autoSetup),
  },
  {
    id: "pc-helpers-rhythm",
    section: "pcHelpers",
    label: "Learn my daily rhythm",
    help: "Counts minutes at this window by weekday and hour so low-priority nudges wait for when you're around.",
    keywords: ["daily rhythm", "rhythm", "nudges"],
    targetText: "Learn my daily rhythm",
    requires: (c) => Boolean(c.autoSetup),
  },
  {
    id: "pc-helpers-games-played",
    section: "pcHelpers",
    label: "Count when I last played",
    help: "Adds each game's last-played time from your Steam library. Off by default.",
    keywords: ["last played", "steam library", "games"],
    targetText: "Count when I last played",
    requires: (c) => Boolean(c.autoSetup),
  },

  // Slicer engines
  {
    id: "slicer-engines",
    section: "slicerEngines",
    label: "Slicer engines",
    help: "Install, update, remove or choose the slicers Print Lab can use, and pick the default.",
    keywords: ["slicer", "3d print", "creality print", "prusaslicer", "bambu studio", "cura", "orcaslicer", "gcode"],
    targetText: "OrcaSlicer",
    requires: (c) => Boolean(c.printLab && !c.remote),
  },
  {
    id: "plate-queue-cooldown",
    section: "slicerEngines",
    label: "Alert when bed cools for the next queued plate",
    help: "Wait until the printer bed reaches your chosen temperature before alerting that the next queued plate is ready.",
    keywords: ["plate queue", "cool-down", "cooldown", "bed temperature", "print lab"],
    targetText: "Alert when bed cools for the next queued plate",
    requires: (c) => Boolean(c.printLab && !c.remote),
  },

  // Code
  {
    id: "code-git-hosts",
    section: "code",
    label: "Push to git hosts other than GitHub",
    help: "Tests, pushes and PRs run when you click them in a chat with a project. Control git push host rules.",
    keywords: ["git", "pushes", "prs", "github"],
    targetText: "Push to git hosts other than GitHub",
    requires: (c) => Boolean(c.code),
  },
  {
    id: "code-board-watch",
    section: "code",
    label: "Board watcher",
    help: "Watch a Notion, GitHub or Obsidian board and start a project chat for each card assigned to you.",
    keywords: ["board", "cards", "notion", "github", "obsidian"],
    targetText: "Board watcher",
    requires: (c) => Boolean(c.code),
  },

  // Pulse
  {
    id: "pulse-interests",
    section: "pulse",
    label: "Interests",
    help: "What Pulse looks for. Pinned topics always come first; muted ones never show up.",
    keywords: ["interests", "topics", "pinned", "muted"],
    targetText: "Interests",
    requires: (c) => c.pulse,
  },
  {
    id: "pulse-steam-wishlist",
    section: "pulse",
    label: "Alert me when wishlisted games go on sale",
    help: "Once a day, from your public Steam wishlist and Steam's store prices.",
    keywords: ["steam", "wishlist", "sale", "achievements"],
    targetText: "Alert me when wishlisted games go on sale",
    requires: (c) => c.pulse,
  },
  {
    id: "pulse-local-models-source",
    section: "pulse",
    label: "Suggest new local models that fit this PC",
    help: "Once a week, from this PC's memory and checked catalog.",
    keywords: ["suggest local models", "hugging face"],
    targetText: "Suggest new local models that fit this PC",
    requires: (c) => c.pulse && c.localAi,
  },
  {
    id: "pulse-know-me",
    section: "pulse",
    label: "Know me from this computer",
    help: "What chats teach goes to your profile, how your assistant behaves, and what you asked it to remember.",
    keywords: ["know me", "user.md", "soul.md", "memory.md"],
    targetText: "Know me from this computer",
    requires: (c) => c.pulse,
  },
  {
    id: "pulse-weather",
    section: "pulse",
    label: "Pulse Weather",
    help: "Morning forecast and US weather alerts on Pulse.",
    keywords: ["weather", "forecast", "alerts", "nws"],
    targetText: "Pulse Weather",
    requires: (c) => c.pulse,
  },
  {
    id: "pulse-auto-fixes",
    section: "pulse",
    label: "Fixes that run on their own",
    help: "Automatic Pulse fixes, watchers, reminders, done-for-you pause, and PC health checks.",
    keywords: ["fixes", "watchers", "reminders", "pc health"],
    // Always shown; the fixes group is hidden where no fix can run.
    targetText: "Reminder notifications",
    requires: (c) => c.pulse,
  },

  // Local AI
  {
    id: "local-ai-retry-refused",
    section: "localAi",
    label: "Retry refused tasks on my local model",
    help: "When an online model refuses, your local model does the task instead.",
    keywords: ["retry refused", "refused", "fallback", "local model"],
    targetText: "Retry refused tasks on my local model",
    requires: (c) => c.localAi,
  },
  {
    id: "local-ai-use-local",
    section: "localAi",
    label: "Use Local AI on this computer",
    help: "Turn local models, local engine, and per-task routing on or off.",
    keywords: ["local ai", "local engine", "local model", "gguf"],
    targetText: "Use Local AI on this computer",
    requires: (c) => c.localAi,
  },
  {
    id: "local-ai-route-mode",
    section: "localAi",
    label: "Where replies run",
    help: "Auto, Always Local, or Prefer Cloud.",
    keywords: ["routing", "local first", "always local", "prefer cloud"],
    targetText: "Where replies run",
    requires: (c) => c.localAi,
  },
  {
    id: "local-ai-tidy-typos",
    section: "localAi",
    label: "Tidy typos on this computer (can change wording)",
    help: "Uses the local model to clean up typos.",
    keywords: ["tidy typos", "typos", "spelling"],
    targetText: "Tidy typos on this computer",
    requires: (c) => c.localAi,
  },
  {
    id: "local-ai-pause-games",
    section: "localAi",
    label: "Pause while gaming or a fullscreen app is in front",
    help: "Stops local inference while playing games or running fullscreen apps.",
    keywords: ["pause while gaming", "fullscreen", "faster model"],
    targetText: "Pause while gaming",
    requires: (c) => c.localAi,
  },

  // AI models
  {
    id: "ai-models-openrouter",
    section: "aiModels",
    label: "Connect OpenRouter",
    help: "Use free AI models with a free OpenRouter account. Connect, reconnect or disconnect, and see today's free requests.",
    keywords: ["openrouter", "free models", "connect", "disconnect"],
    targetText: "OpenRouter",
    requires: (c) => c.localAi,
  },
  {
    id: "ai-models-openrouter-free",
    section: "aiModels",
    label: "Free models and their order",
    help: "The free OpenRouter models in the order they are tried, Refresh, and whether models that keep prompts may answer.",
    keywords: ["free models", "privacy", "retain", "train on prompts", "refresh", "fallback"],
    targetText: "OpenRouter",
    requires: (c) => c.localAi,
  },
  {
    id: "ai-models-openrouter-efficiency",
    section: "aiModels",
    label: "Reuse saved answers for repeated tasks",
    help: "Keep free models' answers to background tasks that repeat, see how many free requests that saved, or clear them.",
    keywords: ["efficiency", "saved answers", "cache", "clear", "free requests"],
    targetText: "OpenRouter",
    requires: (c) => c.localAi,
  },
  {
    id: "ai-models-providers",
    section: "aiModels",
    label: "Other AI providers",
    help: "Add provider saves the key to your keyring. Manage providers, benched models, and routing.",
    keywords: ["provider", "providers", "chatgpt", "benched", "routing"],
    targetText: "Providers",
    requires: (c) => c.localAi,
  },
  {
    id: "ai-models-web-search",
    section: "aiModels",
    label: "Web search",
    help: "Under Advanced: the search order, a SearXNG URL, a Brave API key, or optional OpenRouter native web search.",
    keywords: ["search backend", "search order", "searxng", "brave", "web search"],
    targetText: "Search order",
    requires: (c) => c.localAi,
  },

  // Web access
  {
    id: "web-access-pairing",
    section: "webAccess",
    label: "Web access",
    help: `A browser on your network can use ${PRODUCT_NAME} once it has the pairing code and matching browser security code.`,
    keywords: ["remote", "phone", "browser", "pair", "pairing code", "certificate", "security code"],
    targetText: "Web access",
    requires: (c) => c.webAccess,
  },

  // Labs
  {
    id: "labs-desktop-companion",
    section: "labs",
    label: "Labs & Desktop companion",
    help: "Early features that may change, including the see-through desktop companion pop-out window.",
    keywords: ["labs", "experimental", "desktop companion", "pop-out"],
    targetText: "Labs",
    requires: (c) => c.plugins,
  },

  // Error reports
  {
    id: "error-reports-local",
    section: "errorReports",
    label: "Error reports",
    help: "Local only. Reports never include chat, prompts, or file contents. Paths, usernames, tokens and emails are redacted.",
    keywords: ["errors", "crash", "self heal", "heal", "bug report", "redacted"],
    targetText: "Error reports",
  },

  // About
  {
    id: "about-version-updates",
    section: "about",
    label: "Version & Updates",
    help: "Check app version, switch between beta and stable channels, and install signed updates from GitHub.",
    keywords: ["version", "updates", "changelog", "beta", "stable", "channel"],
    targetText: "Version",
  },
  {
    id: "about-action-backups",
    section: "about",
    label: "Action backups",
    help: "Recent automatic action backups with one-click Undo.",
    keywords: ["backups", "action backups", "undo", "snapshot"],
    targetText: "Action backups",
  },
];

export const SETTINGS_SEARCH_INDEX: readonly SettingsSearchEntry[] = RAW_ENTRIES.map((entry) => ({
  id: entry.id,
  section: entry.section,
  sectionLabel: SECTION_LABELS[entry.section],
  label: entry.label,
  help: entry.help ?? "",
  keywords: entry.keywords ?? [],
  targetText: entry.targetText ?? entry.label,
  requires: entry.requires,
  developerOnly: entry.developerOnly,
}));

export function availableSettingsEntries(
  caps: Capabilities,
  opts: SectionsOptions = {},
): SettingsSearchEntry[] {
  const activeSections = new Set(sections(caps, opts));
  return SETTINGS_SEARCH_INDEX.filter(
    (entry) =>
      activeSections.has(entry.section) &&
      (entry.requires ? entry.requires(caps) : true) &&
      (!entry.developerOnly || Boolean(opts.showDeveloper)),
  );
}

/** Fuzzy search across all available Settings sections, labels, keywords, and help text. */
export function searchSettings(
  caps: Capabilities,
  query: string,
  opts: SectionsOptions = {},
): SettingsSearchEntry[] {
  const q = query.trim();
  const entries = availableSettingsEntries(caps, opts);
  if (!q) return [];
  const direct = matchSorter(entries, q, {
    keys: ["label", "keywords", "sectionLabel", "help"],
    threshold: rankings.CONTAINS,
  });
  if (direct.length > 0 || q.length < 5) return direct;
  return matchSorter(entries, q, {
    keys: ["label", "keywords", "sectionLabel"],
  });
}

/**
 * Shared matcher used by Command Palette (`Palette.tsx`) so `"offline"`, `"quiet hours"`,
 * `"tray"`, `"dark"`, etc. resolve from the exact same Settings search index and jump to
 * the matching row.
 */
export function paletteSettingsMatch(
  caps: Capabilities,
  section: Section,
  queryLower: string,
  opts: SectionsOptions = {},
): SettingsSearchEntry | undefined {
  if (!queryLower) return undefined;
  const entries = availableSettingsEntries(caps, opts).filter((entry) => entry.section === section);
  if (entries.length === 0) return undefined;

  const exactKeyword = entries.find((entry) =>
    entry.keywords.some((word) => word.toLowerCase().startsWith(queryLower)),
  );
  if (exactKeyword) return exactKeyword;

  if (queryLower.length < 5) return undefined;
  return matchSorter(entries, queryLower, {
    keys: ["label", "keywords"],
    threshold: rankings.CONTAINS,
  })[0];
}
