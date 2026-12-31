import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Capabilities, HomePage, HomeSlot, HomeTile, QuickChip, TileAction, TileView } from "./api";

// The real Home in the real App: where a tile, a chip or the chat may take you.
const api = vi.hoisted(() => {
  const CORE_ONLY = {
    desktopControl: false,
    pulse: false,
    localAi: false,
    tray: false,
    webAccess: false,
    plugins: false,
    library: false,
  };
  return {
    CORE_ONLY,
    WEB: { ...CORE_ONLY, pulse: true, remote: true },
    getCapabilities: vi.fn<() => Promise<Capabilities>>(),
    getSettings: vi.fn(() => Promise.resolve({ theme: "light", desktopControl: false })),
    haltDesktop: vi.fn(() => Promise.resolve([])),
    slashHits: vi.fn(() => Promise.resolve([])),
    getWorkboard: vi.fn(() => Promise.resolve({ columns: [], archived: [], stamp: 1 })),
    onChatEvent: vi.fn(() => Promise.resolve(() => {})),
    onHalt: vi.fn(() => Promise.resolve(() => {})),
    onAutomationRan: vi.fn(() => Promise.resolve(() => {})),
    onUpdateAvailable: vi.fn(() => Promise.resolve(() => {})),
    onLocalEngineEvent: vi.fn(() => Promise.resolve(() => {})),
    onRemoteAlert: vi.fn(() => Promise.resolve(() => {})),
    onCompanionEvent: vi.fn(() => Promise.resolve(() => {})),
    takeSkillInstallOffer: vi.fn(() => Promise.resolve(null)),
    onSkillInstallOffer: vi.fn(() => Promise.resolve(() => {})),
    workboardSweepUndo: vi.fn(() => Promise.resolve({})),
    listChats: vi.fn(() => Promise.resolve([])),
    shareSchedulerClock: vi.fn(() => Promise.resolve()),
    quickChips: vi.fn<(surface: string) => Promise<QuickChip[]>>(),
    chipOutcome: vi.fn(() => Promise.resolve(true)),
    getHome: vi.fn<() => Promise<HomePage>>(),
    getHomeLayout: vi.fn<() => Promise<HomePage>>(),
    getHomeSlot: vi.fn<(module: string) => Promise<HomePage["slots"][number]["tile"]>>(),
    uiReady: vi.fn(() => Promise.resolve()),
    workboardResume: vi.fn<(id: string, chat: string) => Promise<unknown>>(),
    pulseAct: vi.fn(() => Promise.resolve({})),
    homeCatalog: vi.fn(),
    setHomeLayout: vi.fn(),
    homeOpenClip: vi.fn(),
    homeTurnOn: vi.fn(),
    homeSetup: vi.fn(),
    homeSetupSteps: vi.fn(),
    libraryFriends: vi.fn(),
    librarySteamSettings: vi.fn(),
    homeRunPlaybook: vi.fn(),
    libraryPlay: vi.fn(),
    openUrl: vi.fn(),
    recordStatus: vi.fn(() => Promise.resolve({ recording: null, listening: null, diagnosing: null, events: [] })),
    recordStop: vi.fn(() => Promise.resolve(false)),
    getWakeWord: vi.fn(() => Promise.resolve({ phase: "off", listeningActive: false, voiceBusy: false, gameMuted: false })),
    wakeWordAct: vi.fn(() => Promise.resolve({ phase: "off", listeningActive: false, voiceBusy: false, gameMuted: false })),
  };
});

vi.mock("./api", async () => {
  const { chatTabApiStubs } = await import("./chatTabApiStubs");
  return { ...chatTabApiStubs(), ...api };
});
const homeCenter = vi.hoisted(() => ({ getHomeCenter: vi.fn<() => Promise<unknown>>() }));
vi.mock("./features/home-center/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./features/home-center/api")>()),
  getHomeCenter: homeCenter.getHomeCenter,
  getHomeCenterSnapshot: () => Promise.resolve(null),
  dismissHomeOpenLoop: () => Promise.resolve(),
  pinHomeOpenLoop: () => Promise.resolve(true),
  snoozeHomeOpenLoop: () => Promise.resolve(0),
  acceptHomeOpenLoop: () => Promise.resolve(true),
}));
vi.mock("./Chat", () => ({
  newConversationId: () => "shell-new",
  Chat: ({ onOpenView, prefill, open }: { onOpenView?: (view: string) => void; prefill?: { text: string; send?: boolean }; open?: { id: string } }) => (
    <div>
      <p>Chat page</p>
      {open && <p>Saved chat {open.id}</p>}
      {prefill && <p>{prefill.send ? "Sends" : "Drafts"} {prefill.text}</p>}
      <button type="button" onClick={() => onOpenView?.("history")}>
        Recent chats from chat
      </button>
    </div>
  ),
}));
vi.mock("./Automations", () => ({
  Automations: () => <ul><li data-home-tab="automations" data-home-anchor="auto-2" tabIndex={-1}>Second automation</li></ul>,
  resultLine: () => "",
}));
vi.mock("./Journal", () => ({ Journal: () => <p>Journal page</p> }));
vi.mock("./History", () => ({ History: () => <p>History page</p> }));
vi.mock("./Library", () => ({ Library: () => <p>Library page</p> }));
vi.mock("./UpdatesDrivers", () => ({ UpdatesDrivers: () => <p>Updates page</p> }));
vi.mock("./Workboard", () => ({ Workboard: ({ openCard }: { openCard?: { id: string } }) => <p>Workboard page {openCard?.id}</p> }));
vi.mock("./Memory", () => ({ Memory: () => null }));
vi.mock("./Agents", () => ({ Agents: () => <p>Agents page</p> }));
vi.mock("./Connectors", () => ({ Connectors: () => null }));
vi.mock("./Skills", () => ({ Skills: () => <p>Skills page</p> }));
vi.mock("./Objectives", () => ({ Objectives: () => null }));
vi.mock("./Pulse", () => ({ Pulse: ({ focus }: { focus?: { id: string } }) => <p>Pulse page {focus?.id}</p> }));
vi.mock("./features/print-lab/PrintLab", () => ({
  PrintLab: ({ startTab, importPath }: { startTab?: string; importPath?: string }) => <p>Print Lab page {startTab} {importPath}</p>,
}));
vi.mock("./Team", () => ({ Team: () => <p>Team page</p> }));
vi.mock("./Mods", () => ({ Mods: () => <p>Mods page</p> }));
vi.mock("./Devices", () => ({ Devices: () => <p>Devices page</p> }));
vi.mock("./Fleet", () => ({ Fleet: () => <p>Fleet page</p> }));
vi.mock("./Marketplace", () => ({ Marketplace: () => <p>Marketplace page</p> }));
vi.mock("./Imagine", () => ({ Imagine: () => null }));
vi.mock("./Settings", () => ({ Settings: ({ goTo }: { goTo?: { section: string } }) => <p>Settings page {goTo?.section}</p> }));

import { App } from "./App";
import { NOTICES_STORAGE_KEY } from "./notices";
import type { HomeCenterSnapshot } from "./features/home-center/api";
import { clearHomeSnapshotCache } from "./features/home-center/snapshot";

const WEB: Capabilities = { ...api.CORE_ONLY, remote: true };
const DESKTOP: Capabilities = { ...api.CORE_ONLY, desktopControl: true };

/** A tile whose one button opens `page`. */
function navTile(module: string, name: string, label: string, page: string): HomeSlot {
  const action: TileAction = { kind: "nav", page };
  const view: TileView = {
    state: "ready",
    tag: null,
    text: { big: "", caption: "", detail: null, tone: "normal" },
    rows: [],
    progress: null,
    buttons: [{ label, action, primary: false }],
    tap: null,
    updatedMs: 1,
  };
  return { slot: module, size: "medium", module, name, purpose: "", refreshSecs: null, tile: { kind: "view", view } };
}

const PAGE: HomePage = {
  preset: "performance",
  xpBar: false,
  xp: {
    level: 1,
    title: "Rookie",
    xp: 0,
    nextLevelXp: 100,
    frac: 0,
    today: 0,
    week: { days: [false, false, false, false, false, false, false], today: 0, active: 0, target: 3, inARow: 0, played: 0, freezes: 0 },
  },
  glance: { memories: 0, proposed: 0, connectors: 0, connected: 0, failing: 0 },
  slots: [
    navTile("game_mode", "Game Mode", "Library", "library"),
    navTile("journal", "Journal", "Open Journal", "journal"),
    navTile("updates", "Updates", "Open Updates", "updates"),
  ],
};

const tab = (name: string) => within(screen.getByRole("navigation", { name: "Views" })).getByRole("button", { name });

describe("where Home and the chat can take you", () => {
  beforeEach(() => {
    localStorage.removeItem(NOTICES_STORAGE_KEY);
    homeCenter.getHomeCenter.mockReset().mockRejectedValue(new Error("no home center"));
    clearHomeSnapshotCache();
    api.getCapabilities.mockReset();
    api.getHome.mockReset().mockResolvedValue(PAGE);
    api.getHomeLayout.mockReset().mockResolvedValue(PAGE);
    api.getHomeSlot.mockReset().mockImplementation((module) => {
      const slot = PAGE.slots.find((s) => s.module === module);
      return slot ? Promise.resolve(slot.tile) : Promise.reject(new Error(`missing ${module}`));
    });
    api.quickChips.mockReset().mockImplementation((surface) =>
      Promise.resolve(
        surface === "home"
          ? [{ id: "empty-history", label: "Recent chats", value: "__nav:history", action: "go", hint: "History", primary: false, view: "history" }]
          : [],
      ),
    );
  });

  it("an ask chip opens Chat with send true rather than a draft", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    api.quickChips.mockImplementation(async (surface) => surface === "home" ? [
      { id: "ask-1", label: "Plan my day", value: "Plan my day", action: "ask", hint: "", primary: true },
    ] : []);
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: "Home" }));
    await userEvent.click(await screen.findByRole("button", { name: "Plan my day" }));
    expect(await screen.findByText("Sends Plan my day")).toBeVisible();
    expect(tab("Chat")).toHaveAttribute("aria-current", "page");
    expect(screen.queryByText("Drafts Plan my day")).not.toBeInTheDocument();
  });

  it("on the web app a tile or chip for a page it doesn't have leaves Home showing", async () => {
    api.getCapabilities.mockResolvedValue(WEB);
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: "Home" }));
    const stillHome = () => {
      expect(tab("Home")).toHaveAttribute("aria-current", "page");
      expect(screen.getByRole("gridcell", { name: "Game Mode" })).toBeVisible();
    };

    await userEvent.click(within(await screen.findByRole("gridcell", { name: "Game Mode" })).getByRole("button", { name: "Library" }));
    stillHome();
    await userEvent.click(within(screen.getByRole("gridcell", { name: "Journal" })).getByRole("button", { name: "Open Journal" }));
    stillHome();
    await userEvent.click(within(screen.getByRole("gridcell", { name: "Updates" })).getByRole("button", { name: "Open Updates" }));
    stillHome();
    await userEvent.click(await screen.findByRole("button", { name: "Recent chats" }));
    stillHome();
    expect(screen.queryByText("Library page")).toBeNull();
    expect(screen.queryByText("Journal page")).toBeNull();
    expect(screen.queryByText("History page")).toBeNull();
    expect(screen.queryByText("Updates page")).toBeNull();
  });

  it("on the web app the chat can't open History either", async () => {
    api.getCapabilities.mockResolvedValue(WEB);
    render(<App />);
    await screen.findByRole("button", { name: "Home" });
    await userEvent.click(tab("Chat"));
    await userEvent.click(screen.getByRole("button", { name: "Recent chats from chat" }));
    expect(tab("Chat")).toHaveAttribute("aria-current", "page");
    expect(screen.getByText("Chat page")).toBeVisible();
    expect(screen.queryByText("History page")).toBeNull();
  });

  it("on the desktop the same taps open their pages, Updates & Drivers included", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await screen.findByRole("button", { name: "Home" });
    await userEvent.click(tab("Chat"));
    await userEvent.click(await screen.findByRole("button", { name: "Recent chats from chat" }));
    expect(await screen.findByText("History page")).toBeVisible();
    expect(tab("History")).toHaveAttribute("aria-current", "page");

    await userEvent.click(tab("Home"));
    await userEvent.click(within(await screen.findByRole("gridcell", { name: "Journal" })).getByRole("button", { name: "Open Journal" }));
    expect(await screen.findByText("Journal page")).toBeVisible();

    await userEvent.click(tab("Home"));
    await userEvent.click(within(screen.getByRole("gridcell", { name: "Updates" })).getByRole("button", { name: "Open Updates" }));
    expect(await screen.findByText("Updates page")).toBeVisible();
    expect(screen.queryByRole("gridcell", { name: "Updates" })).toBeNull();

    // This desktop has no Library page, so its tile stays on Home.
    await userEvent.click(tab("Home"));
    await userEvent.click(within(screen.getByRole("gridcell", { name: "Game Mode" })).getByRole("button", { name: "Library" }));
    expect(tab("Home")).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("gridcell", { name: "Game Mode" })).toBeVisible();
    expect(screen.queryByText("Library page")).toBeNull();
  });
});

function customTile(module: string, name: string, tile: HomeTile): HomeSlot {
  return { slot: module, size: "large", module, name, purpose: "", refreshSecs: null, tile };
}

function actionTile(module: string, name: string, label: string, action: TileAction): HomeSlot {
  const slot = navTile(module, name, label, "home");
  if (slot.tile.kind === "view") slot.tile.view.buttons[0].action = action;
  return slot;
}

describe("Home deep links", () => {
  const ALL: Capabilities = {
    ...DESKTOP,
    pulse: true,
    webAccess: true,
    plugins: true,
    library: true,
    mods: true,
    printLab: true,
  };

  function show(slots: HomeSlot[], caps: Capabilities = ALL) {
    const page = { ...PAGE, slots };
    api.getCapabilities.mockReset().mockResolvedValue(caps);
    api.getHomeLayout.mockReset().mockResolvedValue(page);
    api.quickChips.mockReset().mockResolvedValue([]);
    render(<App />);
  }

  it("starts on Home and opens every page a tile names", async () => {
    const pages: [string, string][] = [
      ["print-lab", "Print Lab page viewport"],
      ["agents", "Agents page"],
      ["team", "Team page"],
      ["skills", "Skills page"],
      ["mods", "Mods page"],
      ["devices", "Devices page"],
      ["fleet", "Fleet page"],
      ["marketplace", "Marketplace page"],
      ["settings", "Settings page"],
    ];
    show([
      ...pages.map(([page]) => navTile(page, page, `Go ${page}`, page)),
      navTile("unknown", "Unknown", "Go unknown", "not-a-page"),
    ]);
    await screen.findByRole("gridcell", { name: "print-lab" });
    expect(tab("Home")).toHaveAttribute("aria-current", "page");
    await screen.findByRole("button", { name: "Print Lab · Printers" });
    for (const [page, text] of pages) {
      await userEvent.click(within(screen.getByRole("gridcell", { name: page })).getByRole("button", { name: `Go ${page}` }));
      expect(await screen.findByText(text)).toBeVisible();
      await userEvent.click(tab("Home"));
    }
    await userEvent.click(screen.getByRole("button", { name: "Go unknown" }));
    expect(tab("Home")).toHaveAttribute("aria-current", "page");
  });

  it("opens the exact Pulse card, saved chat, Workboard card, automation and Print Lab target", async () => {
    show([
      customTile("pulse", "Pulse tile", {
        kind: "pulse",
        post: { id: "post-7", title: "Seventh post", summary: "", ago: "1h ago" },
        idea: { id: "idea-3", title: "Third idea", action: "", skill: true },
      }),
      customTile("recent", "Recent", { kind: "recentChats", chats: [{ id: "chat-4", title: "Fourth chat", updated: 1 }] }),
      customTile("autos", "Autos", { kind: "automations", active: 1, next: [{ id: "auto-2", name: "Morning", summary: "Daily" }] }),
      actionTile("board", "Board", "Open board card", { kind: "nav", page: "workboard", entityId: "card-9" }),
      actionTile("model", "Model", "Open model", { kind: "nav", page: "print-lab", entityId: "/home/user/model.stl" }),
      actionTile("settings", "Settings tile", "Open privacy", { kind: "nav", page: "settings", entityId: "privacy" }),
    ]);
    const back = async () => userEvent.click(tab("Home"));

    await userEvent.click(await screen.findByRole("button", { name: "Open Pulse" }));
    expect(await screen.findByText("Pulse page post-7")).toBeVisible();
    await back();
    await userEvent.click(screen.getByRole("button", { name: "Third idea" }));
    expect(await screen.findByText("Pulse page idea-3")).toBeVisible();
    await back();
    await userEvent.click(screen.getByRole("button", { name: "Fourth chat" }));
    expect(await screen.findByText("Saved chat chat-4")).toBeVisible();
    await back();
    await userEvent.click(screen.getByRole("button", { name: "Open board card" }));
    expect(await screen.findByText("Workboard page card-9")).toBeVisible();
    await back();
    await userEvent.click(screen.getByRole("button", { name: "Morning Daily" }));
    await waitFor(() => expect(screen.getByText("Second automation")).toHaveFocus());
    await back();
    await userEvent.click(screen.getByRole("button", { name: "Open model" }));
    expect(await screen.findByText("Print Lab page viewport /home/user/model.stl")).toBeVisible();
    await back();
    await userEvent.click(screen.getByRole("button", { name: "Open privacy" }));
    expect(await screen.findByText("Settings page privacy")).toBeVisible();
    await back();
    await userEvent.click(screen.getByRole("button", { name: "Print Lab · Printers" }));
    expect(await screen.findByText("Print Lab page printers")).toBeVisible();
    await back();
    await userEvent.click(screen.getByRole("button", { name: "Print Lab · Viewport" }));
    expect(await screen.findByText("Print Lab page viewport")).toBeVisible();
  });

  it.each<[string, HomeSlot]>([
    [
      "the Pulse tile's idea",
      {
        ...navTile("pulse", "Pulse", "", "pulse"),
        tile: { kind: "pulse", post: null, idea: { id: "i1", title: "Take it", action: "tidy my downloads" } } as unknown as HomeTile,
      },
    ],
    ["a tile's idea button", actionTile("daily_drop", "Daily Drop", "Take it", { kind: "draftIdea", id: "i1", text: "tidy my downloads" })],
  ])("%s that can't be marked taken still opens in Chat, where a toast says why", async (_name, slot) => {
    clearHomeSnapshotCache();
    window.localStorage.clear();
    api.pulseAct.mockClear().mockRejectedValueOnce(new Error("invoke failed: disk full\n    at act (src/api.ts:42:9)"));
    show([slot]);
    await userEvent.click(await screen.findByRole("button", { name: "Take it" }));
    expect(api.pulseAct.mock.calls).toEqual([["i1", "accept"]]);
    expect(await screen.findByText("Drafts tidy my downloads")).toBeVisible();
    const toasts = screen.getByRole("list", { name: "Recent notifications" });
    expect(within(toasts).getByRole("status")).toHaveTextContent("Pulse couldn't mark that idea as taken: disk full");
    // The person's own click, so the bell keeps nothing.
    await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
    expect(screen.getByRole("dialog", { name: "Notifications" })).toHaveTextContent("Nothing new.");
  });

  it("keeps a paired browser on Home when a tile targets Print Lab", async () => {
    show(
      [actionTile("printers", "Printers", "Open printers", { kind: "nav", page: "print-lab", anchorId: "printers" })],
      { ...ALL, remote: true },
    );
    await userEvent.click(await screen.findByRole("button", { name: "Open printers" }));
    expect(tab("Home")).toHaveAttribute("aria-current", "page");
    expect(screen.queryByText(/Print Lab page/)).toBeNull();
    expect(screen.queryByRole("button", { name: "Print Lab · Printers" })).toBeNull();
  });
});

describe("Home triage and the Notifications drawer", () => {
  const post = (id: string, title: string) => ({
    id,
    badge: "new",
    source: "pulse",
    title,
    summary: "",
    ago: null,
    targetView: "pulse",
    targetId: id,
    risk: "low",
  });
  const SNAPSHOT = {
    version: 1,
    updatedAtMs: 1,
    stale: false,
    payload: {
      needsAttention: {
        total: 1,
        counts: { decisions: 0, workboard: 0, openLoops: 1, helperQuestions: 0, printerAlerts: 0 },
        items: [
          {
            id: "open_loop:check-logs",
            source: "open_loop",
            title: "Check gateway logs",
            detail: "Open loop",
            severity: "normal",
            targetView: "chat",
            targetId: "check-logs",
            createdAtMs: 1,
            actions: [{ id: "dismiss", label: "Dismiss", kind: "dismiss", risk: "low" }],
          },
        ],
      },
      live: { activeCount: 0, printers: [], bgRuns: { liveCount: 0, jobs: [] }, routines: [] },
      whatsNew: {
        items: [post("pulse:p-1", "First post"), post("pulse:p-2", "Second post"), post("pulse:p-3", "Third post")],
        pulsePosts: [],
        ideas: [],
        appUpdate: {
          version: "3.16.0",
          channel: "beta",
          updatable: true,
          phase: "idle",
          targetVersion: null,
          downloadPct: null,
          note: null,
          checkFailed: null,
        },
        updatesTile: { headline: "", caption: "", detail: null, tone: "normal", checked: true, waitingCount: 0 },
        modelDrops: [],
      },
      quickActions: [],
    },
  } as HomeCenterSnapshot;

  it("Resume run on a paused run sends its prompt in Chat", async () => {
    clearHomeSnapshotCache();
    window.localStorage.clear();
    const run = {
      ...SNAPSHOT.payload.needsAttention.items[0]!,
      id: "workboard:wb-1",
      source: "workboard",
      title: "Deploy check",
      targetView: "workboard",
      targetId: "wb-1",
      actions: [{ id: "resume", label: "Resume run", kind: "resume", risk: "low" }],
    };
    api.getCapabilities.mockReset().mockResolvedValue({ ...DESKTOP, pulse: true });
    api.getHomeLayout.mockReset().mockResolvedValue(PAGE);
    api.quickChips.mockReset().mockResolvedValue([]);
    api.workboardResume.mockReset().mockResolvedValue({
      conversationId: "shell-run",
      prompt: "Pick up where you left off.",
      background: false,
    });
    homeCenter.getHomeCenter.mockReset().mockResolvedValue({
      ...SNAPSHOT,
      payload: { ...SNAPSHOT.payload, needsAttention: { ...SNAPSHOT.payload.needsAttention, items: [run] } },
    });
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: "Resume run" }));
    expect(await screen.findByText("Sends Pick up where you left off.")).toBeInTheDocument();
    expect(api.workboardResume).toHaveBeenCalledWith("wb-1", "shell-new");
  });

  it("Dismiss and Mark all seen show a toast with Undo but leave the drawer empty", async () => {
    clearHomeSnapshotCache();
    window.localStorage.clear();
    api.pulseAct.mockClear();
    api.getCapabilities.mockReset().mockResolvedValue({ ...DESKTOP, pulse: true });
    api.getHomeLayout.mockReset().mockResolvedValue(PAGE);
    api.quickChips.mockReset().mockResolvedValue([]);
    homeCenter.getHomeCenter.mockReset().mockResolvedValue(SNAPSHOT);
    render(<App />);
    const whatsNew = await screen.findByRole("region", { name: "What's new" });
    const toasts = () => screen.getByRole("list", { name: "Recent notifications" });

    await userEvent.click(
      within(screen.getByRole("region", { name: "Needs attention" })).getByRole("button", { name: "Dismiss" }),
    );
    expect(screen.queryByText("Check gateway logs")).toBeNull();
    expect(screen.queryByRole("list", { name: "Recent notifications" })).toBeNull();
    await userEvent.click(
      within(within(whatsNew).getByText("First post").closest("li")!).getByRole("button", { name: "Dismiss" }),
    );
    expect(within(toasts()).getByText("Dismissed: First post")).toBeInTheDocument();
    await userEvent.click(within(whatsNew).getByRole("button", { name: "Mark all seen" }));
    const marked = within(toasts()).getByText("Marked 2 items seen");

    // The toast's Undo works.
    await userEvent.click(within(marked.closest("li")!).getByRole("button", { name: "Undo" }));
    expect(within(whatsNew).getByText("Second post")).toBeInTheDocument();
    expect(within(whatsNew).queryByText("First post")).toBeNull();
    expect(api.pulseAct).not.toHaveBeenCalled();

    // No unread number on the bell, and nothing in the menu.
    await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
    const drawer = screen.getByRole("dialog", { name: "Notifications" });
    expect(within(drawer).queryAllByRole("listitem")).toHaveLength(0);
    expect(drawer).toHaveTextContent("Nothing new.");
  });
});
