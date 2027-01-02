// Shared palette/rail shell types, sources, shortcut list, and rail navigation
// helpers, kept separate from match-sorter / settingsSearchIndex so the lazy
// Palette chunk stays off the startup critical path.
import { listChats, searchChats, slashHits, type Capabilities, type ChatRow, type QuickChip } from "../../api";
import { pageViews, type View } from "../views/viewRegistry";
import { RAIL_SECTIONS, type RailPrefs, type RailSectionDef, type RailSectionId } from "../../railPrefs";
import type { Section } from "../../sections";
import { keyLabel } from "./keyLabel";

export type { RailPrefs, RailSectionDef, RailSectionId, View };
export { RAIL_SECTIONS };

export type CommandId = "new-chat" | "code" | "halt" | "sign-in" | "shortcuts";

/** What the shell can run now, by command. A command with no runner here has
 * no row, no key and no line on the shortcut sheet. */
export type CommandRunners = Partial<Record<CommandId, () => void>>;

/** What the palette knows when it lists the commands. */
export interface CommandState {
  runners: CommandRunners;
  /** Neither an API key nor a Grok sign-in yet: the Sign in row shows. */
  signedOut: boolean;
}

interface Command {
  id: CommandId;
  label: string;
  /** A label that depends on the platform, in place of `label`. */
  labelOn?: (caps: Capabilities) => string;
  keys?: string;
  /** True when the handler requires physical Ctrl/Alt rather than Cmd on macOS. */
  literalKeys?: boolean;
  /** Whether the row shows on this platform, in this state. */
  shows: (caps: Capabilities, state: CommandState) => boolean;
}

const always = () => true;

/** The commands, in palette order. Desktop-only ones drop out of the web app. */
export const COMMANDS: readonly Command[] = [
  { id: "new-chat", label: "New chat", keys: "Ctrl+N", shows: always },
  // Coding happens in a chat with a project attached: this opens Chat's
  // Project menu.
  { id: "code", label: "Attach project in Chat", shows: (caps) => Boolean(caps.code && !caps.remote) },
  {
    id: "halt",
    label: "Halt",
    keys: "Ctrl+Alt+H",
    literalKeys: true,
    shows: (caps) => caps.desktopControl && !caps.remote,
  },
  // The web app signs in on the computer, so it has no Sign in row.
  {
    id: "sign-in",
    label: "Sign in",
    labelOn: (caps) => (caps.grokSignIn ? "Sign in with Grok" : "Sign in"),
    shows: (caps, state) => state.signedOut && !caps.remote,
  },
  { id: "shortcuts", label: "Shortcuts", keys: "Ctrl+/", shows: always },
];

/** The Settings page answers to Ctrl+, as well. */
export const SETTINGS_KEYS = "Ctrl+,";

/** Opens and closes the Notifications bell. */
export const NOTICE_KEYS = "Ctrl+Shift+B";

/** One chat from the chat history, newest first. */
export interface ChatHit {
  id: string;
  title: string;
}

/** Chats whose titles match the query (recent ones for an empty query). */
export type ChatSource = (query: string) => Promise<ChatHit[]>;

/** One slash command the composer can run, such as `/plan`, and what a pick
 * puts in the chat box (`/plan ` for one that takes text). */
export interface SlashHit {
  name: string;
  insert: string;
}

/** Slash commands that start with the typed `/` text. */
export type SlashSource = (query: string) => Promise<SlashHit[]>;

/** No chat rows: the web app has no chat history. */
export const NO_CHATS: ChatSource = () => Promise.resolve([]);

/** The desktop's saved chats, newest first: recent ones for an empty query,
 * else those whose title holds it. */
export const SAVED_CHATS: ChatSource = async (query) => {
  const q = query.trim();
  const rows: ChatRow[] = (await (q ? searchChats(q) : listChats())) ?? [];
  const needle = q.toLowerCase();
  // Search also matches what was said, and the palette shows title matches only.
  return rows
    .filter((row) => row.title.toLowerCase().includes(needle))
    .sort((a, b) => b.updated - a.updated)
    .map(({ id, title }) => ({ id, title }));
};

/** No slash rows. */
export const NO_SLASH: SlashSource = () => Promise.resolve([]);

/** The composer's slash commands. Ones that can't run here (the cabin's own)
 * stay out, since a pick would only fill the box with a command that fails. */
export const COMPOSER_SLASH: SlashSource = (query) =>
  slashHits(query).then((hits) =>
    hits.filter((hit) => !hit.disabled).map((hit) => ({ name: hit.cmd, insert: hit.insert })),
  );

/** What a palette row does. */
export type PaletteAction =
  | { kind: "view"; view: View }
  | { kind: "settings"; section: Section; targetText?: string }
  | { kind: "ask"; text: string }
  | { kind: "command"; id: CommandId }
  | { kind: "chat"; id: string };

export interface PaletteRow {
  label: string;
  action: PaletteAction;
  /** The suggestion this row came from, taught on pick. */
  chip?: QuickChip;
  /** The key that does the same, shown at the row's right. */
  keys?: string;
}

/** Where the rows beyond pages and Settings sections come from. */
export interface PaletteSources {
  runners: CommandRunners;
  signedOut: boolean;
  chats: ChatSource;
  slash: SlashSource;
  /** Suggested next steps, shown first while nothing is typed. */
  chips?: readonly QuickChip[];
  /** A suggestion was picked. */
  onChip?: (chip: QuickChip) => void;
  /** Whether developer-only Settings sections (Code) are unlocked. */
  showDeveloper?: boolean;
}

/** Pages and Settings sections only. */
export const NO_SOURCES: PaletteSources = {
  runners: {},
  signedOut: false,
  chats: NO_CHATS,
  slash: NO_SLASH,
};

/** The keys the shortcut sheet lists: the palette, each command the shell can
 * run, Settings, the chat, and the chat box. */
export function shellKeys(
  caps: Capabilities,
  runners: CommandRunners,
): { keys: string; action: string }[] {
  const state = { runners, signedOut: false };
  return [
    { keys: keyLabel("Ctrl+K"), action: "Command palette" },
    ...COMMANDS.flatMap((c) =>
      c.keys && runners[c.id] && c.shows(caps, state)
        ? [{ keys: keyLabel(c.keys, { literal: c.literalKeys }), action: c.id === "shortcuts" ? "This sheet" : c.label }]
        : [],
    ),
    { keys: keyLabel(SETTINGS_KEYS), action: "Settings" },
    { keys: keyLabel(NOTICE_KEYS), action: "Notifications" },
    // The chat's own keys, worded as nyx_core::shortcuts words them. The
    // web app has no chat tabs to archive.
    { keys: keyLabel("Ctrl+F"), action: "Find in this chat (Enter next, Shift+Enter previous, Esc close)" },
    ...(caps.remote ? [] : [{ keys: keyLabel("Ctrl+Shift+A"), action: "Archive or unarchive this chat" }]),
    { keys: "Enter", action: "Send message" },
    { keys: "Shift+Enter", action: "New line" },
    { keys: "Esc", action: "Close the palette or this sheet" },
  ];
}

/** Pins for the rail. Omitted means nothing is pinned. */
export type RailNavOpts = Pick<RailPrefs, "pinned">;

/** Pages available on this platform, minus Settings (foot) and already listed. */
function availablePages(caps: Capabilities, skip: ReadonlySet<string>): View[] {
  return pageViews(caps).filter((view) => view !== "settings" && !skip.has(view));
}

/** The rail pages this platform has. Pins sit first. Settings stays at the foot. */
export function railViews(caps: Capabilities, opts: RailNavOpts = { pinned: [] }): View[] {
  const shown = new Set<string>(pageViews(caps));
  const pinned: View[] = opts.pinned.filter((view) => shown.has(view) && view !== "settings");
  const rest = availablePages(caps, new Set(pinned));
  return shown.has("settings") ? [...pinned, ...rest, "settings"] : [...pinned, ...rest];
}

/** Groups with only the pages this platform has. Pins are omitted
 * (they sit above the groups). Empty groups are dropped. */
export function railSections(caps: Capabilities, opts: RailNavOpts = { pinned: [] }): RailSectionDef[] {
  const pinned = new Set<string>(opts.pinned);
  const shown = new Set<string>(pageViews(caps));
  return RAIL_SECTIONS.map((section) => ({
    ...section,
    views: section.views.filter((view) => shown.has(view) && !pinned.has(view)),
  })).filter((section) => section.views.length > 0);
}
