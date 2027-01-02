import "@testing-library/jest-dom/vitest";
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Capabilities, QuickChip } from "./api";
import {
  loadFrecencyStore,
  recordFrecencyUse,
  SHORTCUT_FRECENCY_KEY,
  toggleFrecencyPin,
} from "./features/home-center/frecency";
import {
  hasPage,
  NO_SOURCES,
  Palette,
  paletteRows,
  railSections,
  railViews,
  VIEW_LABELS,
  type PaletteExtras,
  type PaletteSources,
} from "./Palette";
import { SAVED_CHATS } from "./features/rail/paletteShell";
import {
  answersTo,
  PALETTE_SYNONYMS,
  rankPaletteRows,
  shellKeys,
  type ChatHit,
  type CommandRunners,
} from "./paletteCommands";

const saved = vi.hoisted(() => [
  { id: "shell-old", title: "Pinned notes", created: 1, updated: 10, pinned: true },
  { id: "shell-new", title: "Budget for the trip", created: 2, updated: 20 },
]);
vi.mock("./api", () => ({
  listChats: async () => saved,
  // The search also finds chats by what was said in them.
  searchChats: async () => saved,
}));

const DESKTOP: Capabilities = {
  desktopControl: true,
  pulse: true,
  localAi: true,
  tray: true,
  webAccess: true,
  plugins: true,
  library: true,
  autoSetup: true,
};
const PHONE: Capabilities = { ...DESKTOP, desktopControl: false, pulse: false, localAi: false, tray: false, webAccess: false, plugins: false, library: false, autoSetup: false };
const WEB: Capabilities = { ...PHONE, remote: true };

const PLAN: QuickChip = { id: "pred-1", label: "Plan my day", value: "Plan my day", action: "ask", hint: "", primary: true };
const NIGHT: QuickChip = { id: "nav-1", label: "Automations", value: "__nav:night", action: "go", hint: "", primary: false, view: "automations" };
const HISTORY: QuickChip = { id: "nav-2", label: "History", value: "__nav:history", action: "go", hint: "", primary: false, view: "history" };

const labels = (caps: Capabilities, q: string) => paletteRows(caps, q).map((r) => r.label);

const run = () => {};
/** Every command has a runner, as once the shell can halt. */
const ALL_RUNNERS: CommandRunners = { "new-chat": run, halt: run, "sign-in": run, shortcuts: run };
const EXTRAS: PaletteExtras = { runners: ALL_RUNNERS, signedOut: true, chats: [], slash: [] };
const withExtras = (caps: Capabilities, q: string, extras = EXTRAS) =>
  paletteRows(caps, q, extras).map((r) => r.label);

describe("paletteRows", () => {
  it("lists this platform's pages, then its Settings sections", () => {
    expect(labels(DESKTOP, "")).toEqual([
      "Home",
      "Objectives",
      "Chat",
      "History",
      "Pulse",
      "Journal",
      "Automations",
      "Running now",
      "Agents",
      "Personal",
      "Skills",
      "Connectors",
      "Marketplace",
      "Workboard",
      "Devices",
      "Fleet",
      "Library",
      "Updates & Drivers",
      "Settings",
      "Settings: General",
      "Settings: Account",
      "Settings: Defaults",
      "Settings: Behavior",
      "Settings: Appearance",
      "Settings: Personality",
      "Settings: Playbooks",
      "Settings: Permissions",
      "Settings: Privacy & data",
      "Settings: Background",
      "Settings: Auto setup",
      "Settings: PC helpers",
      "Settings: Pulse",
      "Settings: Local AI",
      "Settings: AI models",
      "Settings: Web access",
      "Settings: Labs",
      "Settings: Error reports",
      "Settings: About",
    ]);
    expect(labels(PHONE, "")).toEqual([
      "Home",
      "Objectives",
      "Chat",
      "History",
      "Journal",
      "Automations",
      "Running now",
      "Agents",
      "Personal",
      "Skills",
      "Connectors",
      "Workboard",
      "Updates & Drivers",
      "Settings",
      "Settings: General",
      "Settings: Account",
      "Settings: Defaults",
      "Settings: Behavior",
      "Settings: Appearance",
      "Settings: Personality",
      "Settings: Playbooks",
      "Settings: Permissions",
      "Settings: Privacy & data",
      "Settings: Background",
      "Settings: Error reports",
      "Settings: About",
    ]);
    expect(labels(WEB, "")).toEqual(["Home", "Objectives", "Chat", "Automations", "Running now", "Personal", "Skills", "Connectors", "Workboard", "Settings"]);
  });

  it("lists Mods right after Library on a desktop that has it, never on the web", () => {
    const rows = labels({ ...DESKTOP, mods: true }, "");
    expect(rows.slice(rows.indexOf("Library"), rows.indexOf("Library") + 2)).toEqual(["Library", "Mods"]);
    expect(labels(DESKTOP, "")).not.toContain("Mods");
    expect(labels({ ...WEB, mods: true }, "")).not.toContain("Mods");
  });

  it("has no Code page row, and gates Settings: Code on developer mode", () => {
    const rows = labels({ ...DESKTOP, code: true }, "");
    expect(rows.slice(rows.indexOf("Chat"), rows.indexOf("Chat") + 2)).toEqual(["Chat", "History"]);
    expect(rows).not.toContain("Settings: Code");
    expect(withExtras({ ...DESKTOP, code: true }, "", { ...EXTRAS, showDeveloper: true })).toContain(
      "Settings: Code",
    );
    expect(labels(DESKTOP, "")).not.toContain("Settings: Code");
  });

  it("has no Command line or Meetings page on any shell", () => {
    for (const shell of [DESKTOP, { ...DESKTOP, code: true }, WEB, PHONE]) {
      expect(labels(shell, "")).not.toContain("Command line");
      expect(labels(shell, "")).not.toContain("Meetings");
    }
  });

  it("puts the commands this shell can run after the pages", () => {
    // The commands follow the last page, however many pages this shell has.
    const afterPages = (rows: string[], n: number) =>
      rows.slice(rows.indexOf("Settings") + 1, rows.indexOf("Settings") + 1 + n);
    const rows = withExtras(DESKTOP, "");
    const pages = labels(DESKTOP, "");
    expect(rows.slice(0, rows.indexOf("Settings") + 1)).toEqual(pages.slice(0, pages.indexOf("Settings") + 1));
    expect(afterPages(rows, 4)).toEqual(["New chat", "Halt", "Sign in", "Shortcuts"]);
    // Only the runners the shell hands over get rows.
    expect(afterPages(withExtras(DESKTOP, "", { ...EXTRAS, runners: { shortcuts: run } }), 2)).toEqual([
      "Shortcuts",
      "Settings: General",
    ]);
  });

  it("hides Halt without desktop control, and Halt and Sign in on the web", () => {
    expect(withExtras(PHONE, "").slice(14, 17)).toEqual(["New chat", "Sign in", "Shortcuts"]);
    expect(withExtras(WEB, "")).toEqual([
      "Home",
      "Objectives",
      "Chat",
      "Automations",
      "Running now",
      "Personal",
      "Skills",
      "Connectors",
      "Workboard",
      "Settings",
      "New chat",
      "Shortcuts",
    ]);
  });

  it("names Grok's sign-in where this device offers it", () => {
    expect(withExtras({ ...DESKTOP, grokSignIn: true }, "sign")).toEqual(["Sign in with Grok", "Ask Nyx Agent: sign"]);
  });

  it("shows Sign in only while signed out", () => {
    expect(withExtras(DESKTOP, "sign", { ...EXTRAS, signedOut: false })).toEqual(["Ask Nyx Agent: sign"]);
    expect(withExtras(DESKTOP, "sign")).toEqual(["Sign in", "Ask Nyx Agent: sign"]);
  });

  it("shows each row's key at its right", () => {
    const keys = Object.fromEntries(paletteRows(DESKTOP, "", EXTRAS).map((r) => [r.label, r.keys]));
    expect(keys["New chat"]).toBe("Ctrl+N");
    expect(keys["Halt"]).toBe("Ctrl+Alt+H");
    expect(keys["Shortcuts"]).toBe("Ctrl+/");
    expect(keys["Settings"]).toBe("Ctrl+,");
    expect(keys["Sign in"]).toBeUndefined();
    expect(keys["Chat"]).toBeUndefined();
  });

  it("finds rows by the cabin's older words", () => {
    expect(withExtras(DESKTOP, "feed")).toEqual(["Pulse", "Ask Nyx Agent: feed"]);
    expect(withExtras(DESKTOP, "sched")).toEqual(["Automations", "Ask Nyx Agent: sched"]);
    expect(withExtras(DESKTOP, "keys")).toEqual(["Shortcuts", "Ask Nyx Agent: keys"]);
    expect(withExtras(DESKTOP, "hotk")).toEqual(["Shortcuts", "Ask Nyx Agent: hotk"]);
    // A synonym answers to its start, not to any part of it.
    expect(answersTo("Pulse", "eed")).toBe(false);
  });

  it("ranks an exact command name first", () => {
    expect(withExtras(DESKTOP, "Halt")[0]).toBe("Halt");
    expect(withExtras(DESKTOP, "halt")[0]).toBe("Halt");
  });

  it("ranks a synonym ahead of any fuzzy hit", () => {
    expect(withExtras(DESKTOP, "feed")[0]).toBe("Pulse");
    // A synonym hit suppresses the fuzzy tail, so weak MATCHES cannot outrank it.
    expect(
      rankPaletteRows(
        [{ label: "Settings" }, { label: "Pulse" }, { label: "Shortcuts" }],
        "Settngs",
        (row) => row.label === "Pulse",
      ).map((row) => row.label),
    ).toEqual(["Pulse"]);
  });

  it("finds a typo via fuzzy fallback", () => {
    const rows = labels(DESKTOP, "Settngs");
    expect(rows[0]).toBe("Settings");
    expect(rows).toContain("Settings");
    expect(rows.at(-1)).toBe("Ask Nyx Agent: Settngs");
  });

  it("names a row the palette lists for every synonym", () => {
    const listed = new Set(withExtras(DESKTOP, ""));
    for (const { row } of PALETTE_SYNONYMS) expect(listed).toContain(row);
  });

  it("lists slash commands for a query that starts with a slash", () => {
    const slash = [{ name: "/plan", insert: "/plan " }];
    const chats = [{ id: "c1", title: "plans" }];
    expect(paletteRows(DESKTOP, "/pl", { ...EXTRAS, slash, chats })).toEqual([
      { label: "/plan", action: { kind: "ask", text: "/plan " } },
      { label: "Ask Nyx Agent: /pl", action: { kind: "ask", text: "/pl" } },
    ]);
  });

  it("lists recent chats, five at most, before the Settings sections", () => {
    const chats = Array.from({ length: 7 }, (_, i) => ({ id: `c${i}`, title: `Trip ${i}` }));
    const rows = paletteRows(PHONE, "", { ...EXTRAS, chats }).map((r) => r.label);
    expect(rows.slice(17, 23)).toEqual([
      "Chat: Trip 0",
      "Chat: Trip 1",
      "Chat: Trip 2",
      "Chat: Trip 3",
      "Chat: Trip 4",
      "Settings: General",
    ]);
  });

  it("finds Appearance for dark, theme or text size, and Account for api", () => {
    expect(labels(DESKTOP, "dark")).toEqual(["Settings: Appearance", "Ask Nyx Agent: dark"]);
    expect(labels(DESKTOP, "Theme")).toEqual(["Settings: Appearance", "Ask Nyx Agent: Theme"]);
    expect(labels(DESKTOP, "text size")).toEqual(["Settings: Appearance", "Ask Nyx Agent: text size"]);
    expect(labels(DESKTOP, "api")).toEqual(["Settings: Account", "Ask Nyx Agent: api"]);
  });

  it("filters by the typed text and ends with Ask Nyx Agent", () => {
    expect(labels(DESKTOP, "  ACCO ")).toEqual(["Settings: Account", "Ask Nyx Agent: ACCO"]);
    expect(paletteRows(DESKTOP, "zzz")).toEqual([
      { label: "Ask Nyx Agent: zzz", action: { kind: "ask", text: "zzz" } },
    ]);
  });

  it("matches the rail and view label snapshot", () => {
    expect(VIEW_LABELS).toMatchInlineSnapshot(`
      {
        "agents": "Running now",
        "automations": "Automations",
        "chat": "Chat",
        "connectors": "Connectors",
        "devices": "Devices",
        "fleet": "Fleet",
        "history": "History",
        "home": "Home",
        "journal": "Journal",
        "library": "Library",
        "marketplace": "Marketplace",
        "memory": "Personal",
        "mods": "Mods",
        "objectives": "Objectives",
        "print-lab": "Print Lab",
        "pulse": "Pulse",
        "settings": "Settings",
        "skills": "Skills",
        "team": "Agents",
        "updates": "Updates & Drivers",
        "workboard": "Workboard",
      }
    `);
  });

  it("resolves renamed and legacy palette queries to the right view ids", () => {
    expect(paletteRows(DESKTOP, "running now")).toEqual([
      { label: "Running now", action: { kind: "view", view: "agents" } },
      { label: "Ask Nyx Agent: running now", action: { kind: "ask", text: "running now" } },
    ]);
    expect(paletteRows(DESKTOP, "team")).toEqual([
      { label: "Agents", action: { kind: "view", view: "team" } },
      { label: "Ask Nyx Agent: team", action: { kind: "ask", text: "team" } },
    ]);
    expect(paletteRows(DESKTOP, "agents")).toEqual([
      { label: "Agents", action: { kind: "view", view: "team" } },
      { label: "Running now", action: { kind: "view", view: "agents" } },
      { label: "Ask Nyx Agent: agents", action: { kind: "ask", text: "agents" } },
    ]);
  });

  it("uses the shared Settings search index for tray, quiet hours, and offline", () => {
    expect(paletteRows(DESKTOP, "tray")[0]).toEqual({
      label: "Settings: Behavior",
      action: { kind: "settings", section: "behavior", targetText: "keeps Nyx Agent in the tray" },
    });
    expect(paletteRows(DESKTOP, "quiet hours")[0]).toEqual({
      label: "Settings: Behavior",
      action: { kind: "settings", section: "behavior", targetText: "Quiet hours start" },
    });
    expect(paletteRows(DESKTOP, "offline")[0]).toEqual({
      label: "Settings: Privacy & data",
      action: { kind: "settings", section: "privacy", targetText: "Offline only" },
    });
  });
});

describe("hasPage", () => {
  it("Devices opens only on a desktop with Web access, and Updates only on this computer", () => {
    expect(hasPage(DESKTOP, "devices")).toBe(true);
    expect(hasPage(PHONE, "devices")).toBe(false);
    expect(hasPage({ ...DESKTOP, remote: true }, "devices")).toBe(false);
    expect(hasPage(DESKTOP, "fleet")).toBe(true);
    expect(hasPage(PHONE, "fleet")).toBe(false);
    expect(hasPage({ ...DESKTOP, remote: true }, "fleet")).toBe(false);
    expect(hasPage(DESKTOP, "updates")).toBe(true);
    expect(hasPage(WEB, "updates")).toBe(false);
    expect(hasPage(WEB, "workboard")).toBe(true);
    expect(hasPage(WEB, "history")).toBe(false);
  });
});

describe("the grouped rail", () => {
  it("puts every desktop page in railViews, in group order", () => {
    expect(railViews(DESKTOP)).toEqual([
      "home",
      "objectives",
      "chat",
      "history",
      "pulse",
      "journal",
      "automations",
      "agents",
      "team",
      "memory",
      "skills",
      "connectors",
      "marketplace",
      "workboard",
      "devices",
      "fleet",
      "library",
      "updates",
      "settings",
    ]);
    expect(railViews(WEB)).toEqual([
      "home",
      "objectives",
      "chat",
      "automations",
      "agents",
      "memory",
      "skills",
      "connectors",
      "workboard",
      "settings",
    ]);
    expect(railSections(DESKTOP).map((s) => s.id)).toEqual(["core", "work", "make", "you", "pc"]);
  });

  it("pins pages first and leaves them out of their group", () => {
    const desktop = { ...DESKTOP, code: true, mods: true };
    expect(railViews(desktop, { pinned: ["automations", "skills"] })).toEqual([
      "automations",
      "skills",
      "home",
      "objectives",
      "chat",
      "history",
      "pulse",
      "journal",
      "agents",
      "team",
      "memory",
      "connectors",
      "marketplace",
      "workboard",
      "devices",
      "fleet",
      "library",
      "mods",
      "updates",
      "settings",
    ]);
    expect(railSections(desktop, { pinned: ["automations"] }).map((s) => s.id)).toEqual([
      "core",
      "work",
      "make",
      "you",
      "pc",
    ]);
    expect(railSections(desktop, { pinned: ["automations"] }).find((s) => s.id === "work")?.views).toEqual([
      "workboard",
      "agents",
      "team",
      "objectives",
    ]);
  });

  it("keeps old agents and team pins resolving to Running now and Agents", () => {
    const pinned = railViews(DESKTOP, { pinned: ["agents", "team"] });
    expect(pinned.slice(0, 2)).toEqual(["agents", "team"]);
    expect(pinned.slice(0, 2).map((v) => VIEW_LABELS[v])).toEqual(["Running now", "Agents"]);
    const work = railSections(DESKTOP, { pinned: ["agents", "team"] }).find((s) => s.id === "work");
    expect(work?.views).toEqual(["workboard", "automations", "objectives"]);
  });
});

describe("paletteRows suggestions", () => {
  it("lead the empty palette, drop a page this app lacks, and go once something is typed", () => {
    const extras = { ...EXTRAS, chips: [PLAN, NIGHT, HISTORY] };
    const rows = paletteRows(WEB, "", extras);
    expect(rows.slice(0, 2)).toEqual([
      { label: "Suggested: Plan my day", chip: PLAN, action: { kind: "ask", text: "Plan my day" } },
      { label: "Suggested: Automations", chip: NIGHT, action: { kind: "view", view: "automations" } },
    ]);
    expect(rows.map((r) => r.label)).not.toContain("Suggested: History");
    expect(paletteRows(WEB, "plan", extras).some((r) => r.chip)).toBe(false);
  });
});

describe("shellKeys", () => {
  it("lists the palette, the commands the shell can run, Settings, the chat and the chat box", () => {
    expect(shellKeys(DESKTOP, { "new-chat": run, shortcuts: run, "sign-in": run })).toEqual([
      { keys: "Ctrl+K", action: "Command palette" },
      { keys: "Ctrl+N", action: "New chat" },
      { keys: "Ctrl+/", action: "This sheet" },
      { keys: "Ctrl+,", action: "Settings" },
      { keys: "Ctrl+Shift+B", action: "Notifications" },
      { keys: "Ctrl+F", action: "Find in this chat (Enter next, Shift+Enter previous, Esc close)" },
      { keys: "Ctrl+Shift+A", action: "Archive or unarchive this chat" },
      { keys: "Enter", action: "Send message" },
      { keys: "Shift+Enter", action: "New line" },
      { keys: "Esc", action: "Close the palette or this sheet" },
    ]);
    expect(shellKeys(DESKTOP, ALL_RUNNERS)[2]).toEqual({ keys: "Ctrl+Alt+H", action: "Halt" });
    expect(shellKeys(PHONE, ALL_RUNNERS).map((k) => k.keys)).not.toContain("Ctrl+Alt+H");
    // The web app finds in the chat but has no chat tabs to archive.
    const web = shellKeys({ ...DESKTOP, remote: true }, ALL_RUNNERS).map((k) => k.keys);
    expect(web).toContain("Ctrl+F");
    expect(web).not.toContain("Ctrl+Shift+A");
  });
});

describe("Palette", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it("a chat title query lists that chat, and Enter opens it", async () => {
    const onPick = vi.fn();
    const chats = vi.fn(async (q: string): Promise<ChatHit[]> =>
      q === "budget" ? [{ id: "shell-c1", title: "Budget for the trip" }] : [],
    );
    const sources: PaletteSources = { ...NO_SOURCES, chats };
    render(<Palette caps={PHONE} sources={sources} onPick={onPick} onClose={vi.fn()} />);
    await userEvent.keyboard("budget");
    const row = await screen.findByRole("option", { name: "Chat: Budget for the trip" });
    expect(row).toHaveAttribute("aria-selected", "true");
    await userEvent.keyboard("{Enter}");
    expect(onPick).toHaveBeenCalledWith({ kind: "chat", id: "shell-c1" });
    expect(chats).toHaveBeenCalledWith("budget");
  });

  it("lists saved chats newest first and finds one by its title", async () => {
    const onPick = vi.fn();
    render(<Palette caps={PHONE} sources={{ ...NO_SOURCES, chats: SAVED_CHATS }} onPick={onPick} onClose={vi.fn()} />);
    await screen.findByRole("option", { name: "Chat: Pinned notes" });
    expect(screen.getAllByRole("option", { name: /^Chat: / }).map((row) => row.textContent)).toEqual([
      "Chat: Budget for the trip",
      "Chat: Pinned notes",
    ]);
    await userEvent.keyboard("budget");
    await userEvent.keyboard("{Enter}");
    expect(onPick).toHaveBeenCalledWith({ kind: "chat", id: "shell-new" });
    expect(await SAVED_CHATS("budget")).toEqual([{ id: "shell-new", title: "Budget for the trip" }]);
  });

  it("asks the slash source for a slash query, and a pick fills the chat box", async () => {
    const onPick = vi.fn();
    const slash = vi.fn(async (q: string) =>
      [
        { name: "/plan", insert: "/plan " },
        { name: "/new", insert: "/new" },
      ].filter((hit) => hit.name.startsWith(q)),
    );
    const chats = vi.fn(async () => [{ id: "c1", title: "plans" }]);
    const sources: PaletteSources = { ...NO_SOURCES, chats, slash };
    render(<Palette caps={PHONE} sources={sources} onPick={onPick} onClose={vi.fn()} />);
    expect(await screen.findByRole("option", { name: "Chat: plans" })).toBeInTheDocument();
    await userEvent.keyboard("/pl");
    expect(await screen.findByRole("option", { name: "/plan" })).toHaveAttribute("aria-selected", "true");
    expect(screen.queryByRole("option", { name: "/new" })).toBeNull();
    expect(screen.queryByRole("option", { name: "Chat: plans" })).toBeNull();
    await userEvent.keyboard("{Enter}");
    expect(onPick).toHaveBeenCalledWith({ kind: "ask", text: "/plan " });
    expect(slash).toHaveBeenLastCalledWith("/pl");
  });

  it("a picked suggestion is taught and then acts", async () => {
    const onPick = vi.fn();
    const onChip = vi.fn();
    render(
      <Palette caps={PHONE} sources={{ ...NO_SOURCES, chips: [PLAN], onChip }} onPick={onPick} onClose={vi.fn()} />,
    );
    expect(screen.getByRole("option", { name: "Suggested: Plan my day" })).toHaveAttribute("aria-selected", "true");
    await userEvent.keyboard("{Enter}");
    expect(onChip).toHaveBeenCalledWith(PLAN);
    expect(onPick).toHaveBeenCalledWith({ kind: "ask", text: "Plan my day" });
  });

  it("shows a row's key beside it and names it for screen readers", () => {
    const sources: PaletteSources = { ...NO_SOURCES, runners: { "new-chat": run } };
    render(<Palette caps={PHONE} sources={sources} onPick={vi.fn()} onClose={vi.fn()} />);
    const row = screen.getByRole("option", { name: "New chat" });
    expect(row).toHaveTextContent("New chatCtrl+N");
    expect(row).toHaveAttribute("aria-keyshortcuts", "Control+N");
    expect(screen.getByRole("option", { name: "Settings" })).toHaveAttribute("aria-keyshortcuts", "Control+,");
  });

  it("uses Mac ⌘ labels and Meta aria-keyshortcuts when UA is macOS while keeping Halt as Control", () => {
    const spy = vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)",
    );
    try {
      const sources: PaletteSources = { ...NO_SOURCES, runners: { "new-chat": run, halt: run } };
      render(<Palette caps={DESKTOP} sources={sources} onPick={vi.fn()} onClose={vi.fn()} />);
      const newChatRow = screen.getByRole("option", { name: "New chat" });
      expect(newChatRow).toHaveTextContent("New chat⌘N");
      expect(newChatRow).toHaveAttribute("aria-keyshortcuts", "Meta+N");
      expect(screen.getByRole("option", { name: "Settings" })).toHaveAttribute("aria-keyshortcuts", "Meta+,");
      const haltRow = screen.getByRole("option", { name: "Halt" });
      expect(haltRow).toHaveTextContent("HaltCtrl+Alt+H");
      expect(haltRow).toHaveAttribute("aria-keyshortcuts", "Control+Alt+H");
    } finally {
      spy.mockRestore();
    }
  });

  it("moves with the arrows, wraps, and picks with Enter", async () => {
    const onPick = vi.fn();
    const onClose = vi.fn();
    render(<Palette caps={PHONE} onPick={onPick} onClose={onClose} />);
    expect(screen.getByLabelText("Search pages and commands")).toHaveFocus();
    expect(screen.getByRole("option", { name: "Home" })).toHaveAttribute("aria-selected", "true");
    await userEvent.keyboard("{ArrowUp}");
    expect(screen.getByRole("option", { name: "Settings: About" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await userEvent.keyboard("{ArrowDown}{ArrowDown}{Enter}");
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onPick).toHaveBeenCalledWith({ kind: "view", view: "objectives" });
  });

  it("Escape and a click outside close it without a pick", async () => {
    const onPick = vi.fn();
    const onClose = vi.fn();
    const { container } = render(<Palette caps={PHONE} onPick={onPick} onClose={onClose} />);
    await userEvent.keyboard("{Escape}");
    await userEvent.click(container.querySelector(".palette-backdrop")!);
    await userEvent.click(screen.getByRole("dialog"));
    expect(onClose).toHaveBeenCalledTimes(2);
    expect(onPick).not.toHaveBeenCalled();
  });

  it("restores focus to opener on Escape (stopping propagation) but not when picking an action", async () => {
    const onDocEscape = vi.fn();
    const onWindowKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onDocEscape();
    };
    document.addEventListener("keydown", onWindowKey);
    try {
      const opener = document.createElement("button");
      document.body.append(opener);
      opener.focus();
      const onClose = vi.fn();
      const { unmount } = render(
        <Palette caps={PHONE} onPick={vi.fn()} onClose={onClose} />,
      );
      await userEvent.keyboard("{Escape}");
      expect(onDocEscape).not.toHaveBeenCalled();
      unmount();
      expect(opener).toHaveFocus();

      opener.focus();
      const onPick = vi.fn();
      const view2 = render(<Palette caps={PHONE} onPick={onPick} onClose={vi.fn()} />);
      await userEvent.keyboard("{Enter}");
      expect(onPick).toHaveBeenCalled();
      view2.rerender(<div />);
      view2.unmount();
      expect(opener).not.toHaveFocus();
      opener.remove();
    } finally {
      document.removeEventListener("keydown", onWindowKey);
    }
  });

  describe("with layout", () => {
    afterEach(() => {
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    });

    /** Rows 36 px tall, 40 px apart, in a list that shows 100 px. */
    function layout(reduced: boolean) {
      vi.stubGlobal(
        "matchMedia",
        vi.fn(() => ({ matches: reduced, addEventListener: () => {}, removeEventListener: () => {} })),
      );
      const row = (el: HTMLElement) => Number(/^palette-row-(\d+)$/.exec(el.id)?.[1] ?? 0);
      vi.spyOn(HTMLElement.prototype, "offsetTop", "get").mockImplementation(function (this: HTMLElement) {
        return row(this) * 40;
      });
      vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(36);
      vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(100);
      render(<Palette caps={PHONE} onPick={vi.fn()} onClose={vi.fn()} />);
      const list = screen.getByRole("listbox");
      let top = 0;
      Object.defineProperty(list, "scrollTop", { get: () => top, configurable: true });
      const scrollTo = vi.fn((to: ScrollToOptions) => {
        top = to.top ?? top;
      });
      list.scrollTo = scrollTo as unknown as typeof list.scrollTo;
      return { list, scrollTo, top: () => top };
    }

    it("is cut partway into a row, so the next one peeks", () => {
      const { list } = layout(false);
      // Half of jsdom's 768 px window is 384: rows 0-8 show, row 9 shows half.
      expect(list.style.maxHeight).toBe("378px");
    });

    it("arrow down near the bottom scrolls so the next row shows", async () => {
      const { scrollTo, top } = layout(false);
      await userEvent.keyboard("{ArrowDown}");
      // Row 1 picked: row 2 (80-116) must show in the 100 px view.
      expect(scrollTo).toHaveBeenLastCalledWith({ top: 16, behavior: "smooth" });
      await userEvent.keyboard("{ArrowDown}");
      expect(screen.getByRole("option", { name: "Chat" })).toHaveAttribute("aria-selected", "true");
      // Row 3 ends at 156.
      expect(top()).toBe(56);
      await userEvent.keyboard("{ArrowUp}");
      // Back on row 1: row 0 starts at 0.
      expect(top()).toBe(0);
    });

    it("wrapping up to the last row lands at the bottom, instantly with reduced motion", async () => {
      const { scrollTo } = layout(true);
      await userEvent.keyboard("{ArrowUp}");
      // Row 25, the last, ends at 1036.
      expect(scrollTo).toHaveBeenLastCalledWith({ top: 936, behavior: "auto" });
    });

    it("a hover picks without scrolling", async () => {
      const { scrollTo } = layout(false);
      await userEvent.hover(screen.getByRole("option", { name: "Settings: About" }));
      expect(screen.getByRole("option", { name: "Settings: About" })).toHaveAttribute("aria-selected", "true");
      expect(scrollTo).not.toHaveBeenCalled();
    });
  });

  it("activates Close on Enter without picking a row, including when no rows match", async () => {
    const onPick = vi.fn();
    const onClose = vi.fn();
    const { unmount } = render(<Palette caps={PHONE} onPick={onPick} onClose={onClose} />);
    const closeBtn = screen.getByRole("button", { name: "Close" });
    closeBtn.focus();
    await userEvent.keyboard("{Enter}");
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onPick).not.toHaveBeenCalled();
    unmount();

    onPick.mockClear();
    onClose.mockClear();
    render(<Palette caps={PHONE} onPick={onPick} onClose={onClose} />);
    await userEvent.type(screen.getByRole("combobox"), "zzzz-no-such-page");
    expect(screen.getAllByRole("option")).toHaveLength(1);
    expect(screen.getByRole("option", { name: "Ask Nyx Agent: zzzz-no-such-page" })).toBeVisible();
    screen.getByRole("button", { name: "Close" }).focus();
    await userEvent.keyboard("{Enter}");
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onPick).not.toHaveBeenCalled();
  });

  it("ignores Enter during IME composition (isComposing or keyCode 229)", () => {
    const onPick = vi.fn();
    const onClose = vi.fn();
    render(<Palette caps={PHONE} onPick={onPick} onClose={onClose} />);
    const input = screen.getByRole("combobox");

    const composing = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
    Object.defineProperty(composing, "isComposing", { value: true });
    act(() => {
      input.dispatchEvent(composing);
    });
    expect(onPick).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();

    const imeKeyCode = new KeyboardEvent("keydown", { key: "Enter", keyCode: 229, bubbles: true, cancelable: true });
    act(() => {
      input.dispatchEvent(imeKeyCode);
    });
    expect(onPick).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("ranks empty and filtered palette rows by shortcut_frecency and records picks", async () => {
    const now = 1_750_000_000_000;
    recordFrecencyUse("view:journal", { label: "Journal", kind: "view" }, now);
    recordFrecencyUse("view:journal", { label: "Journal", kind: "view" }, now + 1);
    toggleFrecencyPin("view:history", { label: "History", kind: "view" }, now);

    const store = loadFrecencyStore();
    const emptyRanked = paletteRows(PHONE, "", { ...EXTRAS, frecency: store, frecencyNowMs: now + 10 });
    expect(emptyRanked[0]?.label).toBe("History");
    expect(emptyRanked[1]?.label).toBe("Journal");

    // Filtered query boosts frequently used match inside the exact tier.
    recordFrecencyUse("settings:privacy", { label: "Settings: Privacy & data", kind: "settings" }, now);
    recordFrecencyUse("settings:privacy", { label: "Settings: Privacy & data", kind: "settings" }, now + 2);
    const filtered = paletteRows(PHONE, "settings:", {
      ...EXTRAS,
      frecency: loadFrecencyStore(),
      frecencyNowMs: now + 10,
    });
    expect(filtered[0]?.label).toBe("Settings: Privacy & data");

    // Picking a row in the Palette records it in shortcut_frecency.
    window.localStorage.clear();
    const onPick = vi.fn();
    render(<Palette caps={PHONE} onPick={onPick} onClose={vi.fn()} />);
    await userEvent.click(screen.getByRole("option", { name: "Journal" }));
    expect(onPick).toHaveBeenCalledWith({ kind: "view", view: "journal" });
    const saved = JSON.parse(window.localStorage.getItem(SHORTCUT_FRECENCY_KEY) || "{}");
    expect(saved.entries?.["view:journal"]?.count).toBe(1);
  });
});
