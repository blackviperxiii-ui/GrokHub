import "@testing-library/jest-dom/vitest";
import { Profiler } from "react";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Capabilities, ChatRow, Profile, RecordStatus } from "./api";

// The App's own chat listener (the Activity Dock); tests push events through it.
const chatHandlers = vi.hoisted(() => [] as ((envelope: unknown) => void)[]);
const remoteHandlers = vi.hoisted(() => [] as ((alert: unknown) => void)[]);
const viewedChatHandler = vi.hoisted(() => ({ current: undefined as ((id: string) => void) | undefined }));
// The tray's Halt and Super+Shift+Esc reach the window through this.
const haltHandlers = vi.hoisted(() => [] as ((stopped: string[]) => void)[]);
const ranHandlers = vi.hoisted(() => [] as ((run: unknown) => void)[]);
const gameNotices = vi.hoisted(() => [] as ((line: string) => void)[]);
const updateHandlers = vi.hoisted(() => [] as ((update: unknown) => void)[]);
const companionHandlers = vi.hoisted(() => [] as ((event: unknown) => void)[]);
const skillOffers = vi.hoisted(() => [] as ((preview: unknown) => void)[]);
const api = vi.hoisted(() => ({
  CORE_ONLY: { desktopControl: false, pulse: false, localAi: false, tray: false, webAccess: false, plugins: false, library: false },
  WEB: { desktopControl: false, pulse: true, localAi: false, tray: false, webAccess: false, plugins: false, library: false, remote: true },
  getCapabilities: vi.fn<() => Promise<Capabilities>>(),
  getSettings: vi.fn(() => Promise.resolve({ theme: "light", desktopControl: false })),
  getNotificationStatus: vi.fn(() => Promise.resolve({ dnd: false, quiet: false, gaming: false })),
  setDnd: vi.fn((on: boolean) => Promise.resolve({ theme: "light", desktopControl: false, dnd: on })),
  haltDesktop: vi.fn<() => Promise<string[]>>(() => Promise.resolve([])),
  slashHits: vi.fn(async (draft: string) =>
    [
      { cmd: "/plan", hint: "Plan first", insert: "/plan ", runOnPick: false, disabled: null },
      { cmd: "/play", hint: "", insert: "/play", runOnPick: true, disabled: "Not in this app" },
    ].filter((hit) => hit.cmd.startsWith(draft)),
  ),
  // One card, worked by chat "shell-c1", so its dock item can open it.
  getWorkboard: vi.fn(() =>
    Promise.resolve({
      columns: [{ lane: "blocked", label: "Needs Attention", cards: [{ id: "w1", chat: "shell-c1" }] }],
      archived: [],
      stamp: 1,
    }),
  ),
  onChatEvent: vi.fn((handler: (envelope: unknown) => void) => {
    chatHandlers.push(handler);
    return Promise.resolve(() => {});
  }),
  onHalt: vi.fn((handler: (stopped: string[]) => void) => {
    haltHandlers.push(handler);
    return Promise.resolve(() => {});
  }),
  onAutomationRan: vi.fn((handler: (run: unknown) => void) => {
    ranHandlers.push(handler);
    return Promise.resolve(() => {});
  }),
  onUpdateAvailable: vi.fn((handler: (update: unknown) => void) => {
    updateHandlers.push(handler);
    return Promise.resolve(() => {});
  }),
  onLocalEngineEvent: vi.fn(() => Promise.resolve(() => {})),
  onSyncApplied: vi.fn(() => Promise.resolve(() => {})),
  onRemoteAlert: vi.fn((handler: (alert: unknown) => void) => {
    remoteHandlers.push(handler);
    return Promise.resolve(() => {});
  }),
  setViewedChat: vi.fn(() => Promise.resolve()),
  setTrayUnread: vi.fn<(count: number) => Promise<void>>(() => Promise.resolve()),
  onCompanionEvent: vi.fn((handler: (event: unknown) => void) => {
    companionHandlers.push(handler);
    return Promise.resolve(() => {});
  }),
  takeSkillInstallOffer: vi.fn(() => Promise.resolve(null)),
  onSkillInstallOffer: vi.fn((handler: (preview: unknown) => void) => {
    skillOffers.push(handler);
    return Promise.resolve(() => {});
  }),
  confirmSkillInstall: vi.fn(() => Promise.resolve({ note: "Installed Tidy Desk." })),
  undoForgetMemoryRow: vi.fn(() => Promise.resolve({})),
  setFreeCloud: vi.fn(() => Promise.resolve({})),
  workboardSweepUndo: vi.fn(() => Promise.resolve({})),
  listChats: vi.fn((): Promise<ChatRow[]> => Promise.resolve([{ id: "shell-c9", title: "Trip plans", created: 1, updated: 2 }])),
  shareSchedulerClock: vi.fn(() => Promise.resolve()),
  quickChips: vi.fn(() => Promise.resolve([])),
  chipOutcome: vi.fn(() => Promise.resolve(true)),
  recordStatus: vi.fn<() => Promise<RecordStatus>>(() => Promise.resolve({ recording: null, listening: null, diagnosing: null, events: [] })),
  recordStop: vi.fn(() => Promise.resolve(false)),
  getWakeWord: vi.fn(() => Promise.resolve({ phase: "off", listeningActive: false, voiceBusy: false, gameMuted: false })),
  wakeWordAct: vi.fn(() => Promise.resolve({ phase: "off", listeningActive: false, voiceBusy: false, gameMuted: false })),
  getPrivacy: vi.fn(() => Promise.reject(new Error("not mocked"))),
  getPersonalities: vi.fn(() => Promise.reject(new Error("not mocked"))),
  // No avatar on the rail unless a test gives a profile.
  getProfile: vi.fn<() => Promise<Profile>>(() => Promise.reject(new Error("not mocked"))),
  reportError: vi.fn(() => Promise.resolve({ id: "er-test" })),
}));

vi.mock("./gameSession", () => ({
  onGameSession: () => Promise.resolve(() => {}),
  onGameCompanionNotice: (fn: (line: string) => void) => {
    gameNotices.push(fn);
    return Promise.resolve(() => {});
  },
}));
vi.mock("./api", async () => {
  const { chatTabApiStubs } = await import("./chatTabApiStubs");
  return { ...chatTabApiStubs(), ...api };
});
const teamApi = vi.hoisted(() => ({
  getTeam: vi.fn(() => Promise.reject<unknown>(new Error("not mocked"))),
  getAgentTasks: vi.fn(() => Promise.resolve([])),
  pairedComputers: vi.fn(() => Promise.resolve([])),
}));
vi.mock("./teamApi", () => teamApi);
const reloadUiMock = vi.hoisted(() => ({ reloadUi: vi.fn() }));
vi.mock("./features/page-boundary/reloadUi", () => reloadUiMock);
const paneThrows = vi.hoisted(() => ({ chat: false, automations: false }));
// Each page has its own tests; here only the tabs matter.
vi.mock("./Chat", () => ({
  newConversationId: () => "shell-new",
  Chat: ({
    prefill,
    open,
    deleted,
    clear,
    onSignIn,
    onConversation,
  }: {
    prefill?: { text: string; n: number; conversationId?: string; send?: boolean; focus?: boolean };
    open?: { id: string; n: number };
    deleted?: { id: string; ids?: string[]; n: number };
    clear?: { n: number };
    onSignIn: () => void;
    onConversation: (id: string) => void;
  }) => {
    viewedChatHandler.current = onConversation;
    if (paneThrows.chat) throw new Error("chat blew up");
    return (
      <div>
        <p>Chat page{prefill && `: ${prefill.text} in ${prefill.conversationId ?? "this chat"}`}</p>
        {prefill?.send && <p>Sends {prefill.text}</p>}
        {prefill?.focus && <p>Cursor in the box</p>}
        {open && <p>Opened {open.id}</p>}
        {deleted && <p>Deleted {deleted.id}</p>}
        {deleted && <p>Every deleted chat: {(deleted.ids ?? []).join(", ")}</p>}
        {clear && <p>Cleared {clear.n}</p>}
        <button type="button" onClick={onSignIn}>
          Sign in
        </button>
      </div>

    );
  },
}));
vi.mock("./Journal", () => ({
  Journal: ({ onMission }: { onMission: (m: { conversationId: string; title: string; prompt: string }) => void }) => (
    <button type="button" onClick={() => onMission({ conversationId: "shell-m1", title: "Q", prompt: "Mission: Q" })}>
      To mission
    </button>
  ),
}));
vi.mock("./History", () => ({
  History: ({
    onOpen,
    onDeleted,
  }: {
    onOpen: (id: string) => void;
    onDeleted: (id: string) => void;
  }) => (
    <div>
      <button type="button" onClick={() => onOpen("shell-old")}>
        Open old chat
      </button>
      <button type="button" onClick={() => onOpen("shell-code")}>
        Open code session
      </button>
      <button type="button" onClick={() => onDeleted("shell-gone")}>
        Delete a chat
      </button>
      <button
        type="button"
        onClick={() => {
          // Delete all reports every chat it deleted in one tick.
          for (const id of ["shell-a", "shell-b", "shell-c"]) onDeleted(id);
        }}
      >
        Delete three chats
      </button>
    </div>
  ),
}));
vi.mock("./Workboard", () => ({
  Workboard: ({
    onWork,
    resumable = true,
    openCard,
    onResume,
  }: {
    onWork: (prompt: string) => void;
    resumable?: boolean;
    openCard?: { id: string };
    onResume?: (r: { conversationId: string; prompt: string }) => void;
  }) => (
    <div>
      <p>
        Workboard page{resumable ? "" : " without Resume"}
        {openCard && ` at ${openCard.id}`}
      </p>
      <button type="button" onClick={() => onWork("Work on this workboard card: Ship it")}>
        Work
      </button>
      <button type="button" onClick={() => onResume?.({ conversationId: "chat-w1", prompt: "Resume the work card" })}>
        Resume
      </button>
    </div>
  ),
}));
vi.mock("./Automations", () => ({
  Automations: () => {
    if (paneThrows.automations) throw new Error("automations blew up");
    return null;
  },
  resultLine: (r: { text: string; error: string }) => r.error || r.text,
}));
const memoryThrows = vi.hoisted(() => ({ current: false }));
vi.mock("./Memory", () => ({
  Memory: ({ soulFocus, onForget }: { soulFocus?: { n: number }; onForget?: (id: string, text: string) => void }) => {
    if (memoryThrows.current) throw new Error("Corrupt vector index");
    return (
      <>
        <p>Memory page</p>
        {soulFocus && <p>SOUL.md request {soulFocus.n}</p>}
        <button type="button" onClick={() => onForget?.("mem-1", "Drinks green tea")}>Forget a memory</button>
      </>
    );
  },
}));
vi.mock("./Agents", () => ({
  Agents: ({
    conversationId,
    onOpenChat,
    onRun,
  }: {
    conversationId?: string;
    onOpenChat: () => void;
    onRun?: (prompt: string, threadId: string) => void;
  }) => (
    <>
      <button type="button" onClick={onOpenChat}>
        Agents for {conversationId ?? "no chat"}
      </button>
      <button type="button" onClick={() => onRun?.("Summarize the logs", "shell-t7")}>
        Run queued job
      </button>
    </>
  ),
}));
vi.mock("./Connectors", () => ({ Connectors: () => null }));
vi.mock("./Devices", () => ({
  Devices: ({ onOpenWebAccess, onRun }: { onOpenWebAccess: () => void; onRun?: (text: string) => void }) => (
    <>
      <button type="button" onClick={onOpenWebAccess}>
        Devices page
      </button>
      <button type="button" onClick={() => onRun?.("tidy my downloads")}>
        Devices run
      </button>
    </>
  ),
}));
vi.mock("./Skills", () => ({
  Skills: ({ onUse }: { onUse: (text: string) => void }) => (
    <button type="button" onClick={() => onUse("deploy the site")}>
      Use
    </button>
  ),
}));
vi.mock("./Home", () => ({
  Home: ({ onOpen, conversationId }: { onOpen: (view: string) => void; conversationId?: string }) => (
    <div>
      <p>Home page for {conversationId ?? "the last chat"}</p>
      <button type="button" onClick={() => onOpen("objectives")}>
        Objectives tile
      </button>
    </div>
  ),
}));
vi.mock("./Objectives", () => ({
  Objectives: ({ onHome }: { onHome: () => void }) => (
    <button type="button" onClick={onHome}>
      Objectives page
    </button>
  ),
}));
vi.mock("./Pulse", () => ({
  Pulse: ({ onOpenModel }: { onOpenModel?: (id: string) => void }) => (
    <div>
      <p>Pulse page</p>
      {onOpenModel && (
        <button type="button" onClick={() => onOpenModel("gemma-4-26b-a4b-it-abliterated-q4_k")}>
          Open in Settings
        </button>
      )}
    </div>
  ),
}));
vi.mock("./Imagine", () => ({ Imagine: () => <p>Imagine page</p> }));
vi.mock("./features/print-lab/lowFilamentApi", () => ({
  askLowFilament: vi.fn(() => Promise.resolve("never")),
  setLowFilamentPrefs: vi.fn(() => Promise.resolve({ enabled: false, answered: true })),
  lowFilamentPrefs: vi.fn(() => Promise.resolve({ enabled: false, answered: true })),
}));
vi.mock("./features/print-lab/PrintLab", () => ({
  PrintLab: ({ startTab, focusPrinter }: { startTab?: string; focusPrinter?: string }) => (
    <p>
      Print Lab page on {startTab} at {focusPrinter ?? "no printer"}
    </p>
  ),
}));
vi.mock("./Library", () => ({ Library: () => <p>Library page</p> }));
vi.mock("./Settings", () => ({
  Settings: ({ caps, goTo, onOpenSoul, onOpenGrowth, onToast }: { caps: Capabilities; goTo?: { section: string; model?: string; targetText?: string }; onOpenSoul?: () => void; onOpenGrowth?: () => void; onToast?: (kind: "success", text: string, action: undefined, from: string) => void }) => (
    <>
      <button type="button" onClick={() => onToast?.("success", "Quiet hours saved", undefined, "Settings")}>Save a setting</button>
      <p>
        Settings for {caps.desktopControl ? "a desktop" : "a phone"}
        {goTo && ` at ${goTo.section}`}
        {goTo?.model && ` on ${goTo.model}`}
      </p>
      {goTo?.targetText && <span data-testid="settings-target">{goTo.targetText}</span>}
      {!caps.remote && <button type="button" onClick={onOpenSoul}>Open SOUL destination</button>}
      {!caps.remote && <button type="button" onClick={onOpenGrowth}>Open Growth destination</button>}
    </>
  ),
}));

import { App } from "./App";
import { NOTICES_STORAGE_KEY } from "./notices";
import { resetDeveloperSettingsFlags } from "./features/fleet/detectedTools";
import { dispatch } from "./transport";
import { HALT_DONE } from "./Halt";

const DESKTOP: Capabilities = {
  desktopControl: true,
  pulse: true,
  localAi: true,
  tray: true,
  webAccess: true,
  plugins: true,
  library: true,
};

/** Page buttons on the rail (mode / section / More chrome stay out of this list). */
function isPageRailButton(item: HTMLElement) {
  return (
    !item.classList.contains("rail-mode-btn") &&
    !item.classList.contains("rail-section-toggle") &&
    !item.classList.contains("rail-more")
  );
}

/** The rail's items, top to bottom, by their (visually hidden) labels. */
function rail() {
  const nav = screen.getByRole("navigation", { name: "Views" });
  return within(nav)
    .getAllByRole("button")
    .filter(isPageRailButton)
    .map((item) => item.textContent);
}

/** One rail item. */
function view(name: string) {
  return within(screen.getByRole("navigation", { name: "Views" })).getByRole("button", { name });
}

/** Opens a page from the grouped rail, after capabilities have painted it. */
async function openPage(name: string) {
  const nav = await screen.findByRole("navigation", { name: "Views" });
  let button = within(nav).queryByRole("button", { name });
  if (!button) {
    await userEvent.click(within(nav).getByRole("button", { name: "More" }));
    button = await within(nav).findByRole("button", { name });
  }
  await userEvent.click(button);
}

describe("App", () => {
  beforeEach(() => {
    // The bell is saved between reloads; each test starts with an empty one.
    localStorage.removeItem(NOTICES_STORAGE_KEY);
    resetDeveloperSettingsFlags();
    paneThrows.chat = false;
    paneThrows.automations = false;
    api.getCapabilities.mockReset();
    api.getProfile.mockReset();
    api.getProfile.mockRejectedValue(new Error("not mocked"));
    api.listChats.mockReset().mockResolvedValue([
      { id: "shell-c9", title: "Trip plans", created: 1, updated: 2 },
    ]);
    api.getNotificationStatus.mockReset().mockResolvedValue({ dnd: false, quiet: false, gaming: false });
  });

  it("defaults to Core and You, reveals the rest from More, and hands Settings the report", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: "Pulse" }));
    expect(await screen.findByText("Pulse page")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Simple" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Advanced" })).not.toBeInTheDocument();
    for (const group of ["Core", "You"]) {
      expect(screen.getByRole("button", { name: group })).toHaveAttribute("aria-expanded", "true");
    }
    expect(screen.queryByRole("button", { name: "Work" })).not.toBeInTheDocument();
    expect(rail()).toEqual([
      "Home",
      "Chat",
      "Library",
      "Personal",
      "Pulse",
      "Journal",
      "History",
      "Settings",
    ]);
    await userEvent.click(screen.getByRole("button", { name: "More" }));
    for (const group of ["Work", "Make", "PC"]) {
      expect(screen.getByRole("button", { name: group })).toHaveAttribute("aria-expanded", "true");
    }
    expect(rail()).toEqual([
      "Home",
      "Chat",
      "Library",
      "Personal",
      "Pulse",
      "Journal",
      "History",
      "Workboard",
      "Automations",
      "Running now",
      "Agents",
      "Objectives",
      "Skills",
      "Connectors",
      "Marketplace",
      "Devices",
      "Fleet",
      "Updates & Drivers",
      "Settings",
    ]);
    await userEvent.click(screen.getByRole("button", { name: "Library" }));
    expect(await screen.findByText("Library page")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(await screen.findByText("Settings for a desktop")).toBeInTheDocument();
  });

  it("a Chat or Automations render error leaves the top bar and the rail usable", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    paneThrows.chat = true;
    paneThrows.automations = true;
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      render(<App />);
      await screen.findByRole("button", { name: "Pulse" });
      await openPage("Chat");
      expect(await screen.findByRole("alert")).toHaveTextContent("This page hit a snag. Try again to reload just this page.");
      expect(screen.getByRole("navigation", { name: "Views" })).toBeInTheDocument();
      expect(screen.getByRole("banner")).toBeInTheDocument();
      await userEvent.click(screen.getByRole("button", { name: "Home" }));
      expect(await screen.findByText("Home page for the last chat")).toBeVisible();
    } finally {
      quiet.mockRestore();
    }
  });

  it("opens on Home as the first tab, and Home's tile opens Objectives", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    expect(rail()[0]).toBe("Home");
    expect(view("Home")).toHaveAttribute("aria-current", "page");
    expect(view("Chat")).not.toHaveAttribute("aria-current", "page");
    expect(rail()).not.toContain("Objectives");
    expect(await screen.findByText("Home page for the last chat")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Objectives tile" }));
    await userEvent.click(await screen.findByRole("button", { name: "Objectives page" }));
    expect(await screen.findByText("Home page for the last chat")).toBeVisible();
    expect(view("Home")).toHaveAttribute("aria-current", "page");
  });

  it("marks the open page on the rail and keeps overflow pages after More", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    await openPage("Workboard");
    expect(view("Workboard")).toHaveAttribute("aria-current", "page");
    const nav = screen.getByRole("navigation", { name: "Views" });
    expect(nav.querySelectorAll("[aria-current]")).toHaveLength(1);
    expect(rail()).toContain("Workboard");
    await userEvent.click(view("Chat"));
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
    expect(nav.querySelectorAll("[aria-current]")).toHaveLength(1);
    expect(rail()).toContain("Workboard");
  });

  it("moves through the rail with the arrow keys, Home and End", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    view("Home").focus();
    await userEvent.keyboard("{ArrowDown}");
    expect(view("Chat")).toHaveFocus();
    await userEvent.keyboard("{End}");
    expect(view("Settings")).toHaveFocus();
    await userEvent.keyboard("{ArrowDown}");
    expect(view("Home")).toHaveFocus();
    await userEvent.keyboard("{ArrowUp}");
    expect(view("Settings")).toHaveFocus();
    await userEvent.keyboard("{Home}");
    expect(view("Home")).toHaveFocus();
    await userEvent.keyboard("{Enter}");
    expect(await screen.findByText("Home page for the last chat")).toBeVisible();
  });

  it("the arrow keys reach the avatar, and skip it where the layout hides it", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    api.getProfile.mockResolvedValue({ name: "Pat", shownName: "Pat", initial: "P", picture: null });
    render(<App />);
    const avatar = await screen.findByRole("button", { name: "Pat, Account settings" });
    view("Home").focus();
    await userEvent.keyboard("{End}");
    expect(avatar).toHaveFocus();
    // The phone tab bar hides it (styles.css); the wrap goes Settings → Home.
    avatar.style.display = "none";
    view("Home").focus();
    await userEvent.keyboard("{End}");
    expect(view("Settings")).toHaveFocus();
    await userEvent.keyboard("{ArrowDown}");
    expect(view("Home")).toHaveFocus();
  });

  it("the top bar privacy pill still opens Privacy & data and redundant personality is gone", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    api.getPrivacy.mockResolvedValue({ offlineOnly: false, sent: "0 calls sent off-device this week", sentCalls: 0 } as never);
    api.getPersonalities.mockResolvedValue({ current: "viper", presets: [{ id: "viper", name: "Viper" }] } as never);
    const { unmount } = render(<App />);
    const bar = document.querySelector(".topbar") as HTMLElement;
    expect(within(bar).queryByRole("button", { name: /^Personality/ })).toBeNull();
    await userEvent.click(await within(bar).findByRole("button", { name: "Local · 0 sent" }));
    expect(await screen.findByText("Settings for a desktop at privacy")).toBeInTheDocument();
    unmount();

    api.getCapabilities.mockResolvedValue({ ...api.CORE_ONLY, remote: true });
    render(<App />);
    await waitFor(() => expect(api.getCapabilities).toHaveBeenCalledTimes(2));
    const webBar = document.querySelector(".topbar") as HTMLElement;
    expect(await within(webBar).findByRole("button", { name: "Local · 0 sent" })).toBeInTheDocument();
    expect(within(webBar).queryByRole("button", { name: /^Personality/ })).toBeNull();
    api.getPrivacy.mockImplementation(() => Promise.reject(new Error("not mocked")));
    api.getPersonalities.mockImplementation(() => Promise.reject(new Error("not mocked")));
  });

  it("routes the Personality navigation callbacks to the SOUL tab and the Growth heading", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await openPage("Settings");
    await userEvent.click(await screen.findByRole("button", { name: "Open SOUL destination" }));
    expect(await screen.findByText("SOUL.md request 1")).toBeVisible();
    expect(view("Personal")).toHaveAttribute("aria-current", "page");
    await openPage("Settings");
    await userEvent.click(await screen.findByRole("button", { name: "Open Growth destination" }));
    expect(await screen.findByText("Settings for a desktop at privacy")).toBeVisible();
    expect(screen.getByTestId("settings-target")).toHaveTextContent("What Nyx Learned & Growth");
  });

  it("opens Devices, whose Web access link goes to that Settings section", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await openPage("Devices");
    await userEvent.click(await screen.findByRole("button", { name: "Devices page" }));
    expect(await screen.findByText("Settings for a desktop at webAccess")).toBeInTheDocument();
  });

  it("Run it here on Devices opens Chat and sends the task", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await openPage("Devices");
    await userEvent.click(await screen.findByRole("button", { name: "Devices run" }));
    expect(await screen.findByText("Sends tidy my downloads")).toBeInTheDocument();
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
  });

  it("puts the saved theme on the page at startup", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    delete document.documentElement.dataset.theme;
    render(<App />);
    await waitFor(() => expect(document.documentElement.dataset.theme).toBe("light"));
    delete document.documentElement.dataset.theme;
  });

  it("shows the brand mark and name in the top bar, and an icon on every tab", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    const { container } = render(<App />);
    const bar = container.querySelector(".topbar");
    expect(bar?.querySelector(".brand-mark")).toHaveTextContent("Nyx Agent");
    expect(bar?.querySelector(".brand-mark img")).toHaveAttribute("alt", "");
    await screen.findByRole("button", { name: "Pulse" });
    const nav = screen.getByRole("navigation", { name: "Views" });
    for (const tab of within(nav).getAllByRole("button").filter(isPageRailButton)) {
      expect(tab.querySelector("svg.tab-icon")).not.toBeNull();
      expect(tab).not.toHaveAttribute("title");
      expect(tab.querySelector(".rail-label")?.textContent).toBe(tab.textContent);
    }
  });

  it("with no system title bar the top bar drags the window and holds its buttons; macOS and the web app don't", async () => {
    api.getCapabilities.mockResolvedValue({ ...DESKTOP, windowControls: true });
    const { container, unmount } = render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    const bar = container.querySelector(".topbar");
    expect(bar).toHaveAttribute("data-tauri-drag-region", "");
    expect(bar?.querySelector(".brand-mark")).toHaveAttribute("data-tauri-drag-region", "deep");
    expect(bar?.querySelector(".topbar-fill")).toHaveAttribute("data-tauri-drag-region", "");
    const buttons = [...(bar?.querySelectorAll(".window-controls button") ?? [])].map((b) => b.getAttribute("aria-label"));
    expect(buttons).toEqual(["Minimize", "Maximize", "Close"]);
    // The buttons themselves never start a drag.
    expect(bar?.querySelector(".window-controls [data-tauri-drag-region]")).toBeNull();
    unmount();

    for (const caps of [DESKTOP, { ...api.WEB, windowControls: true }]) {
      api.getCapabilities.mockResolvedValue(caps);
      const view = render(<App />);
      await screen.findByRole("button", { name: "Pulse" });
      expect(view.container.querySelector(".window-controls")).toBeNull();
      expect(view.container.querySelector("[data-tauri-drag-region]")).toBeNull();
      view.unmount();
    }
  });

  it("hides Pulse on a phone", async () => {
    api.getCapabilities.mockResolvedValue(api.CORE_ONLY);
    render(<App />);
    await userEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(await screen.findByText("Settings for a phone")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Pulse" })).not.toBeInTheDocument();
    expect(rail()).toEqual([
      "Home",
      "Chat",
      "Personal",
      "Journal",
      "History",
      "Settings",
    ]);
    await userEvent.click(screen.getByRole("button", { name: "More" }));
    expect(rail()).toEqual([
      "Home",
      "Chat",
      "Personal",
      "Journal",
      "History",
      "Workboard",
      "Automations",
      "Running now",
      "Agents",
      "Objectives",
      "Skills",
      "Connectors",
      "Updates & Drivers",
      "Settings",
    ]);
  });

  it("leaves the Journal and History off the web app and keeps Resume on the desktop", async () => {
    api.getCapabilities.mockResolvedValue({ ...api.CORE_ONLY, remote: true });
    render(<App />);
    await waitFor(() => expect(api.getCapabilities).toHaveBeenCalled());
    expect(rail()).toEqual(["Home", "Chat", "Personal", "Settings"]);
    expect(rail()).not.toContain("Journal");
    expect(rail()).not.toContain("History");
    await openPage("Workboard");
    expect(await screen.findByText("Workboard page without Resume")).toBeVisible();
  });

  it("Resume on the Workboard sends the resume block once in the card's chat", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await openPage("Workboard");
    await userEvent.click(await screen.findByRole("button", { name: "Resume" }));
    expect(screen.getByText("Chat page: Resume the work card in chat-w1")).toBeVisible();
    expect(screen.getByText("Sends Resume the work card")).toBeVisible();
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
  });

  it("To mission puts the prompt in the mission's chat and opens Chat", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await openPage("Journal");
    await userEvent.click(await screen.findByRole("button", { name: "To mission" }));
    expect(screen.getByText("Chat page: Mission: Q in shell-m1")).toBeVisible();
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
  });

  it("every chat Delete all deleted reaches Chat, not only the last one", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await openPage("History");
    await userEvent.click(await screen.findByRole("button", { name: "Delete a chat" }));
    await userEvent.click(screen.getByRole("button", { name: "Delete three chats" }));
    expect(screen.getByText("Deleted shell-c")).toBeInTheDocument();
    expect(
      screen.getByText("Every deleted chat: shell-gone, shell-a, shell-b, shell-c"),
    ).toBeInTheDocument();
  });

  it("a chat picked in History opens in Chat, and a deleted one is passed on", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await openPage("History");
    await userEvent.click(await screen.findByRole("button", { name: "Delete a chat" }));
    expect(screen.getByText("Deleted shell-gone")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Open old chat" }));
    expect(screen.getByText("Opened shell-old")).toBeVisible();
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
  });

  it("right-clicking the Chat rail item pins and unpins uniformly instead of opening a Clear chat menu", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    expect(view("Chat")).toHaveAttribute("aria-description", "Right-click to pin.");
    await userEvent.pointer({ keys: "[MouseRight]", target: view("Chat") });
    expect(screen.queryByRole("menuitem", { name: "Clear chat…" })).toBeNull();
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(view("Chat")).toHaveAttribute("aria-description", "Pinned. Right-click to unpin.");
    expect(rail()[0]).toBe("Chat");

    await userEvent.pointer({ keys: "[MouseRight]", target: view("Chat") });
    expect(view("Chat")).toHaveAttribute("aria-description", "Right-click to pin.");
  });

  it("right-clicking the web app's Chat rail item also pins and unpins uniformly with no Clear chat menu", async () => {
    api.getCapabilities.mockResolvedValue({ ...api.CORE_ONLY, remote: true });
    render(<App />);
    const chatBtn = await screen.findByRole("button", { name: "Chat" });
    await userEvent.pointer({ keys: "[MouseRight]", target: chatBtn });
    expect(screen.queryByRole("menuitem", { name: "Clear chat…" })).toBeNull();
    expect(view("Chat")).toHaveAttribute("aria-description", "Pinned. Right-click to unpin.");
  });

  it("a chat with a project attached opens from History in Chat", async () => {
    api.getCapabilities.mockResolvedValue({ ...DESKTOP, code: true });
    api.listChats.mockResolvedValue([
      { id: "shell-code", title: "Fix the build", created: 1, updated: 2, project: "grokhub" },
    ]);
    render(<App />);
    await openPage("History");
    await userEvent.click(await screen.findByRole("button", { name: "Open code session" }));
    expect(await screen.findByText("Opened shell-code")).toBeVisible();
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
  });

  it("Run on a queued job opens Chat in the job's chat and sends its prompt", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await openPage("Running now");
    await userEvent.click(await screen.findByRole("button", { name: "Run queued job" }));
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
    expect(screen.getByText("Chat page: Summarize the logs in shell-t7")).toBeInTheDocument();
    expect(screen.getByText("Sends Summarize the logs")).toBeInTheDocument();
  });

  it("Running now follows the chat the window last heard from and links back to Chat", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await openPage("Running now");
    expect(await screen.findByRole("button", { name: "Agents for no chat" })).toBeVisible();
    act(() => {
      for (const handler of chatHandlers) handler({ conversationId: "shell-c7", event: { kind: "text", text: "hi" } });
    });
    await userEvent.click(screen.getByRole("button", { name: "Agents for shell-c7" }));
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
  });

  it("Work puts the card's prompt in the chat box and opens Chat", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await openPage("Workboard");
    const page = document.querySelector("main") as HTMLElement;
    await userEvent.click(await within(page).findByRole("button", { name: "Work" }));
    expect(screen.getByText("Chat page: Work on this workboard card: Ship it in this chat")).toBeVisible();
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
  });

  it("falls back to the core features when the report fails", async () => {
    api.getCapabilities.mockRejectedValue("no report");
    render(<App />);
    await waitFor(() =>
      expect(api.getCapabilities.mock.settledResults[0]?.type).toBe("rejected"),
    );
    await userEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(await screen.findByText("Settings for a phone")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Pulse" })).toBeNull();
  });

  it("Ctrl+K opens the palette, and a pick opens its page", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    await userEvent.keyboard("{Control>}k{/Control}");
    const dialog = await screen.findByRole("dialog", { name: "Command palette" });
    expect(within(dialog).getByLabelText("Search pages and commands")).toHaveFocus();
    await userEvent.keyboard("local{Enter}");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(await screen.findByText("Settings for a desktop at localAi")).toBeVisible();
  });

  it("a Pulse model card's Open in Settings lands on Local AI at that model", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: "Pulse" }));
    await userEvent.click(await screen.findByRole("button", { name: "Open in Settings" }));
    expect(
      await screen.findByText("Settings for a desktop at localAi on gemma-4-26b-a4b-it-abliterated-q4_k"),
    ).toBeVisible();
  });

  it("without local AI, Pulse gets no Open in Settings", async () => {
    api.getCapabilities.mockResolvedValue({ ...DESKTOP, localAi: false });
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: "Pulse" }));
    expect(await screen.findByText("Pulse page")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Open in Settings" })).toBeNull();
  });

  it("keeps a pin and a folded group from a legacy simple-mode save", async () => {
    localStorage.setItem(
      "shell.railPrefs",
      JSON.stringify({ mode: "simple", pinned: ["mods"], collapsed: ["pc"] }),
    );
    api.getCapabilities.mockResolvedValue({ ...DESKTOP, mods: true });
    render(<App />);
    expect(await screen.findByRole("button", { name: "Mods" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Simple" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Advanced" })).not.toBeInTheDocument();
    expect(rail()[0]).toBe("Mods");
    await userEvent.click(screen.getByRole("button", { name: "More" }));
    expect(screen.getByRole("button", { name: "PC" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("button", { name: "Devices" })).not.toBeInTheDocument();
    localStorage.removeItem("shell.railPrefs");
  });

  it("resolves old agents and team rail pins to Running now and Agents", async () => {
    localStorage.setItem("shell.railPrefs", JSON.stringify({ pinned: ["agents", "team"], collapsed: [] }));
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    expect(await screen.findByRole("button", { name: "Running now" })).toBeInTheDocument();
    expect(rail().slice(0, 2)).toEqual(["Running now", "Agents"]);
    await userEvent.click(screen.getByRole("button", { name: "Running now" }));
    expect(await screen.findByRole("button", { name: "Agents for no chat" })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Agents" }));
    expect(await screen.findByText("Agents you set up, and what they were asked.")).toBeVisible();
    localStorage.removeItem("shell.railPrefs");
  });

  it("the Command button opens it too, and Ask Nyx Agent fills the chat box", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: "Pulse" }));
    await userEvent.click(screen.getByRole("button", { name: "Command" }));
    await screen.findByRole("dialog", { name: "Command palette" });
    await userEvent.keyboard("tidy the board");
    await userEvent.click(screen.getByRole("option", { name: "Ask Nyx Agent: tidy the board" }));
    expect(screen.getByText("Chat page: tidy the board in this chat")).toBeVisible();
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
  });

  const ONE_AGENT = {
    agents: [{ id: "writer", name: "Writer", kind: "role", access: "auto", about: "", desktop: false, share: false }],
    teams: [],
    problem: null,
    tiers: [],
  };

  it("an agent card starts a message in Chat and reaches Devices from its form", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    teamApi.getTeam.mockResolvedValueOnce(ONE_AGENT);
    render(<App />);
    await openPage("Agents");
    await userEvent.click(await screen.findByRole("button", { name: "Edit" }));
    await userEvent.click(await screen.findByRole("button", { name: "Open Devices" }));
    expect(await screen.findByRole("button", { name: "Devices page" })).toBeVisible();
    await openPage("Agents");
    await userEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    const writer = await screen.findByRole("listitem", { name: "Writer" });
    await userEvent.click(within(writer).getByRole("button", { name: "Chat" }));
    expect(screen.getByText("Chat page: Ask my agent Writer: in this chat")).toBeVisible();
    expect(screen.getByText("Cursor in the box")).toBeVisible();
    expect(screen.queryByText(/^Sends /)).toBeNull();
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
  });

  it("an agent form offers no Open Devices where there is no Devices page", async () => {
    api.getCapabilities.mockResolvedValue({ ...DESKTOP, webAccess: false });
    teamApi.getTeam.mockResolvedValueOnce(ONE_AGENT);
    render(<App />);
    await openPage("Agents");
    await userEvent.click(await screen.findByRole("button", { name: "Edit" }));
    expect(await screen.findByText(/^No computer is paired yet/)).toBeVisible();
    expect(screen.queryByRole("button", { name: "Open Devices" })).toBeNull();
  });

  it("a skill's Use puts its trigger in the chat box and opens Chat", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await openPage("Skills");
    await userEvent.click(await screen.findByRole("button", { name: "Use" }));
    expect(screen.getByText("Chat page: deploy the site in this chat")).toBeVisible();
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
  });

  it("the chat's sign-in opens Settings at Account", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    await openPage("Chat");
    await userEvent.click(screen.getByRole("button", { name: "Sign in" }));
    expect(await screen.findByText("Settings for a desktop at account")).toBeVisible();
  });

  it("shows your name and picture at the rail's foot, which opens Settings at Account", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    api.getProfile.mockResolvedValue({
      name: "Pat",
      shownName: "Pat",
      initial: "P",
      picture: "data:image/png;base64,iVBORw0KGgo=",
    });
    render(<App />);
    const avatar = await screen.findByRole("button", { name: "Pat, Account settings" });
    expect(avatar).not.toHaveAttribute("title");
    await act(async () => {
      avatar.focus();
    });
    expect(await screen.findByRole("tooltip")).toHaveTextContent("Pat");
    expect(avatar.querySelector("img")).toHaveAttribute("src", "data:image/png;base64,iVBORw0KGgo=");
    await userEvent.click(avatar);
    expect(await screen.findByText("Settings for a desktop at account")).toBeVisible();
  });

  it("the web app shows the avatar as a picture only: its Settings has no Account page", async () => {
    api.getCapabilities.mockResolvedValue(api.WEB);
    api.getProfile.mockResolvedValue({ name: "Pat", shownName: "Pat", initial: "P", picture: null });
    render(<App />);
    expect(await screen.findByRole("img", { name: "Pat" })).toHaveTextContent("P");
    expect(screen.queryByRole("button", { name: /Account settings$/ })).toBeNull();
  });

  it("shows your initial when there is no picture, and nothing when the profile can't be read", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    api.getProfile.mockResolvedValueOnce({ name: "", shownName: "You", initial: "Y", picture: null });
    const { unmount } = render(<App />);
    const avatar = await screen.findByRole("button", { name: "You, Account settings" });
    expect(avatar).toHaveTextContent("Y");
    expect(avatar.querySelector("img")).toBeNull();
    unmount();
    api.getProfile.mockRejectedValue(new Error("not mocked"));
    render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    expect(screen.queryByRole("button", { name: /Account settings$/ })).toBeNull();
  });

  it("Ctrl+N starts a new chat from any page", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await openPage("Personal");
    await userEvent.keyboard("{Control>}n{/Control}");
    expect(screen.getByText("Chat page: in shell-new")).toBeVisible();
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
  });

  it("Ctrl+, opens Settings and Ctrl+/ toggles the shortcut sheet", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    await userEvent.keyboard("{Control>},{/Control}");
    expect(await screen.findByText("Settings for a desktop")).toBeVisible();
    await userEvent.keyboard("{Control>}/{/Control}");
    const sheet = screen.getByRole("dialog", { name: "Keyboard shortcuts" });
    expect(within(sheet).getByRole("row", { name: "Ctrl+N New chat" })).toBeInTheDocument();
    // Desktop control is in this shell, so Halt has its keys.
    expect(within(sheet).getByRole("row", { name: "Ctrl+Alt+H Halt" })).toBeInTheDocument();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows Mac ⌘K on the Command button and ⌘ shortcuts in the sheet on a Mac user agent", async () => {
    const spy = vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)",
    );
    try {
      api.getCapabilities.mockResolvedValue(DESKTOP);
      render(<App />);
      await screen.findByRole("button", { name: "Pulse" });
      const cmdBtn = screen.getByRole("button", { name: "Command" });
      expect(cmdBtn).toHaveAttribute("title", "Command palette (⌘K)");
      expect(cmdBtn).toHaveTextContent("⌘K");
      await userEvent.keyboard("{Meta>}/{/Meta}");
      const sheet = screen.getByRole("dialog", { name: "Keyboard shortcuts" });
      expect(within(sheet).getByRole("row", { name: "⌘N New chat" })).toBeInTheDocument();
      expect(within(sheet).getByRole("row", { name: "Ctrl+Alt+H Halt" })).toBeInTheDocument();
      await userEvent.keyboard("{Escape}");
    } finally {
      spy.mockRestore();
    }
  });

  it("the palette's commands start a chat, sign in and show the keys", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    await userEvent.click(screen.getByRole("button", { name: "Command" }));
    // Desktop control is in this shell, so the palette offers Halt.
    expect(await screen.findByRole("option", { name: "Halt" })).toBeInTheDocument();
    await userEvent.keyboard("sign");
    await userEvent.click(await screen.findByRole("option", { name: "Sign in" }));
    expect(await screen.findByText("Settings for a desktop at account")).toBeVisible();
    await userEvent.keyboard("{Control>}k{/Control}");
    await screen.findByRole("dialog", { name: "Command palette" });
    await userEvent.keyboard("keys{Enter}");
    expect(screen.getByRole("dialog", { name: "Keyboard shortcuts" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Close" }));
    await userEvent.keyboard("{Control>}k{/Control}");
    await screen.findByRole("dialog", { name: "Command palette" });
    await userEvent.keyboard("new chat{Enter}");
    expect(screen.getByText("Chat page: in shell-new")).toBeVisible();
  });

  it("a slash query lists the composer's commands, and a pick fills the chat box", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    await userEvent.click(screen.getByRole("button", { name: "Command" }));
    await screen.findByRole("dialog", { name: "Command palette" });
    await userEvent.keyboard("/pl");
    expect(await screen.findByRole("option", { name: "/plan" })).toBeInTheDocument();
    // A command that can't run in this shell has no row.
    expect(screen.queryByRole("option", { name: "/play" })).toBeNull();
    await userEvent.keyboard("{Enter}");
    expect(screen.getByText("Chat page: /plan in this chat")).toBeVisible();
  });

  it("the Sign in row goes once signed in with Grok", async () => {
    api.getCapabilities.mockResolvedValue({ ...DESKTOP, grokSignIn: true });
    api.getSettings.mockResolvedValue({ theme: "light", hasApiKey: false, signedIn: { name: "user" } } as never);
    render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    await userEvent.click(screen.getByRole("button", { name: "Command" }));
    // The theme, Halt's desktop-control check, then the palette's sign-in check.
    await waitFor(() => expect(api.getSettings).toHaveBeenCalledTimes(3));
    await userEvent.keyboard("sign");
    expect(screen.getAllByRole("option").map((o) => o.textContent)).toEqual(["Ask Nyx Agent: sign"]);
    api.getSettings.mockReset();
    api.getSettings.mockImplementation(() => Promise.resolve({ theme: "light", desktopControl: false }));
  });

  it("the Sign in row goes once the key is in", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    api.getSettings.mockResolvedValue({ theme: "light", hasApiKey: true } as never);
    render(<App />);
    await screen.findByRole("button", { name: "Pulse" });
    await userEvent.click(screen.getByRole("button", { name: "Command" }));
    // The theme, Halt's desktop-control check, then the palette's sign-in check.
    await waitFor(() => expect(api.getSettings).toHaveBeenCalledTimes(3));
    await userEvent.keyboard("sign");
    expect(screen.getAllByRole("option").map((o) => o.textContent)).toEqual(["Ask Nyx Agent: sign"]);
    api.getSettings.mockReset();
    api.getSettings.mockImplementation(() => Promise.resolve({ theme: "light", desktopControl: false }));
  });

  it("the Activity Dock shows an approval waiting from any page and opens the chat", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    chatHandlers.length = 0;
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: "Settings" }));
    expect(screen.queryByRole("complementary", { name: "Activity" })).toBeNull();
    await waitFor(() => expect(chatHandlers.length).toBe(1));
    act(() => {
      chatHandlers[0]({
        conversationId: "shell-1",
        event: { kind: "permission", id: "p1", title: "Run npm test", action: "run", reason: "" },
      });
    });
    const dock = screen.getByRole("complementary", { name: "Activity" });
    await userEvent.click(within(dock).getByRole("button", { name: /Activity/ }));
    expect(within(dock).getByRole("listitem", { name: "Chat reply" })).toHaveTextContent(
      "Needs your OK: Run npm test",
    );
    expect(within(dock).queryByRole("button", { name: "Open card" })).toBeNull();
    await userEvent.click(within(dock).getByRole("button", { name: "Review" }));
    expect(view("Chat")).toHaveAttribute("aria-current", "page");
  });

  it("a dock item whose chat works a card opens that card on the Workboard", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    chatHandlers.length = 0;
    render(<App />);
    await waitFor(() => expect(chatHandlers.length).toBe(1));
    await waitFor(() => expect(api.getWorkboard).toHaveBeenCalled());
    act(() => {
      chatHandlers[0]({ conversationId: "shell-c1", event: { kind: "text", text: "On it" } });
    });
    const dock = screen.getByRole("complementary", { name: "Activity" });
    await userEvent.click(within(dock).getByRole("button", { name: /Activity/ }));
    await userEvent.click(within(dock).getByRole("button", { name: "Open card" }));
    expect(await screen.findByText("Workboard page at w1")).toBeVisible();
    expect(view("Workboard")).toHaveAttribute("aria-current", "page");
  });

  it("streamed reply text doesn't re-render the app per chunk", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    chatHandlers.length = 0;
    let commits = 0;
    render(
      <Profiler id="app" onRender={() => (commits += 1)}>
        <App />
      </Profiler>,
    );
    await waitFor(() => expect(chatHandlers.length).toBe(1));
    act(() => {
      chatHandlers[0]({ conversationId: "shell-c9", event: { kind: "text", text: "Hi" } });
    });
    const before = commits;
    // Chunks arrive in separate tasks, as a stream does: one act each.
    for (let i = 0; i < 100; i++) {
      act(() => {
        chatHandlers[0]({ conversationId: "shell-c9", event: { kind: "text", text: ` word${i}` } });
      });
    }
    expect(commits - before).toBeLessThanOrEqual(2);
  });

  it("keeps the bar, with the recording's clock and Stop, in a narrow window while a recording runs", async () => {
    vi.stubGlobal(
      "matchMedia",
      vi.fn((query: string) => ({
        matches: query === "(max-width: 600px)",
        addEventListener: () => {},
        removeEventListener: () => {},
      })),
    );
    api.getCapabilities.mockResolvedValue(DESKTOP);
    // The user scrolls the page down, far enough for the bar to slide away.
    const swipeDown = (page: HTMLElement) => {
      for (const top of [50, 200]) {
        fireEvent.touchMove(page);
        page.scrollTop = top;
        fireEvent.scroll(page);
      }
    };
    try {
      const idle = render(<App />);
      swipeDown(await screen.findByText(/^Chat page/));
      expect(idle.container.querySelector(".app")).toHaveClass("bar-away");
      idle.unmount();

      api.recordStatus.mockResolvedValue({
        recording: { secs: 42, text: "● Recording 0:42 of 2:00" },
        listening: null,
        diagnosing: null,
        events: [],
      });
      const live = render(<App />);
      expect(await screen.findByText("● Recording 0:42 of 2:00")).toBeInTheDocument();
      swipeDown(screen.getByText(/^Chat page/));
      expect(live.container.querySelector(".app")).not.toHaveClass("bar-away");
      expect(screen.getByRole("button", { name: "Stop" })).toBeInTheDocument();
    } finally {
      api.recordStatus.mockResolvedValue({ recording: null, listening: null, diagnosing: null, events: [] });
      vi.unstubAllGlobals();
    }
  });

  describe("Halt", () => {
    beforeEach(() => {
      api.haltDesktop.mockClear();
      api.getSettings.mockResolvedValue({ theme: "light", desktopControl: false });
      chatHandlers.length = 0;
      haltHandlers.length = 0;
    });

    it("stays out of the top bar while desktop control is off and nothing runs", async () => {
      api.getCapabilities.mockResolvedValue(DESKTOP);
      render(<App />);
      await screen.findByRole("button", { name: "Pulse" });
      await waitFor(() => expect(chatHandlers.length).toBe(1));
      expect(screen.queryByRole("button", { name: "Halt" })).toBeNull();
    });

    it("shows while a reply runs, and a press halts and says so", async () => {
      api.getCapabilities.mockResolvedValue(DESKTOP);
      api.haltDesktop.mockResolvedValue(["shell-1"]);
      render(<App />);
      await waitFor(() => expect(chatHandlers.length).toBe(1));
      act(() => chatHandlers[0]({ conversationId: "shell-1", event: { kind: "text", text: "Typing" } }));

      await userEvent.click(await screen.findByRole("button", { name: "Halt" }));
      expect(api.haltDesktop).toHaveBeenCalledTimes(1);
      expect(await screen.findByRole("status")).toHaveTextContent(HALT_DONE);
      act(() => chatHandlers[0]({ conversationId: "shell-1", event: { kind: "done", stop: "halted" } }));
      expect(screen.queryByRole("button", { name: "Halt" })).toBeNull();
      await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
      expect(screen.queryByText(HALT_DONE)).toBeNull();
    });

    it("stays on a computer without desktop control", async () => {
      api.getCapabilities.mockResolvedValue({ ...DESKTOP, desktopControl: false, desktopApp: true });
      api.haltDesktop.mockResolvedValue(["shell-1"]);
      render(<App />);
      await waitFor(() => expect(chatHandlers.length).toBe(1));
      act(() => chatHandlers[0]({ conversationId: "shell-1", event: { kind: "text", text: "Typing" } }));

      await userEvent.click(await screen.findByRole("button", { name: "Halt" }));
      expect(api.haltDesktop).toHaveBeenCalledTimes(1);
      await userEvent.click(screen.getByRole("button", { name: "Command" }));
      expect(await screen.findByRole("option", { name: "Halt" })).toBeInTheDocument();
    });

    it("shows whenever desktop control is on", async () => {
      api.getCapabilities.mockResolvedValue(DESKTOP);
      api.getSettings.mockResolvedValue({ theme: "light", desktopControl: true });
      render(<App />);
      expect(await screen.findByRole("button", { name: "Halt" })).toHaveClass("halt");
    });

    it("Ctrl+Alt+H halts from any page, button shown or not", async () => {
      api.getCapabilities.mockResolvedValue(DESKTOP);
      render(<App />);
      await openPage("Personal");
      await userEvent.keyboard("{Control>}{Alt>}h{/Alt}{/Control}");
      expect(api.haltDesktop).toHaveBeenCalledTimes(1);
      expect(await screen.findByText(HALT_DONE)).toBeInTheDocument();
      await userEvent.keyboard("{Control>}h{/Control}");
      expect(api.haltDesktop).toHaveBeenCalledTimes(1);
    });

    it("a Halt from the tray or Super+Shift+Esc shows the same note", async () => {
      api.getCapabilities.mockResolvedValue(DESKTOP);
      render(<App />);
      await waitFor(() => expect(haltHandlers.length).toBe(1));
      act(() => haltHandlers[0]([]));
      expect(screen.getByRole("status")).toHaveTextContent(HALT_DONE);
      expect(api.haltDesktop).not.toHaveBeenCalled();
    });

    it("a failed Halt says so", async () => {
      api.getCapabilities.mockResolvedValue(DESKTOP);
      api.haltDesktop.mockRejectedValueOnce("The window is closing.");
      api.getSettings.mockResolvedValue({ theme: "light", desktopControl: true });
      render(<App />);
      await userEvent.click(await screen.findByRole("button", { name: "Halt" }));
      expect(await screen.findByRole("status")).toHaveTextContent("Halt didn't go through: The window is closing.");
    });

    it("the web app and phones get no Halt, and the keys do nothing", async () => {
      for (const caps of [{ ...api.CORE_ONLY, remote: true }, { ...DESKTOP, remote: true }, api.CORE_ONLY]) {
        api.getCapabilities.mockResolvedValue(caps);
        api.getSettings.mockResolvedValue({ theme: "light", desktopControl: true });
        const { unmount } = render(<App />);
        await screen.findByRole("button", { name: "Settings" });
        await waitFor(() => expect(api.getCapabilities).toHaveBeenCalled());
        await userEvent.keyboard("{Control>}{Alt>}h{/Alt}{/Control}");
        expect(screen.queryByRole("button", { name: "Halt" })).toBeNull();
        unmount();
      }
      expect(api.haltDesktop).not.toHaveBeenCalled();
    });
  });

  it("shares the clock with the scheduler and shows a scheduled run in the dock", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    ranHandlers.length = 0;
    api.shareSchedulerClock.mockClear();
    render(<App />);
    expect(api.shareSchedulerClock).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(ranHandlers.length).toBe(1));
    act(() => {
      ranHandlers[0]({
        id: "auto-1",
        name: "summarize my inbox",
        result: { text: "3 new mails.", error: "", stop: "end_turn" },
      });
    });
    const dock = screen.getByRole("complementary", { name: "Activity" });
    await userEvent.click(within(dock).getByRole("button", { name: /Activity/ }));
    expect(within(dock).getByRole("listitem", { name: "summarize my inbox" })).toHaveTextContent(
      "3 new mails.",
    );
  });

  it("puts a game companion ping in the bell", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    gameNotices.length = 0;
    render(<App />);
    await waitFor(() => expect(gameNotices.length).toBe(1));
    act(() => gameNotices[0]("Back to Hades · What changed since you last played: Patch 1.1."));
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    expect(menu).toHaveTextContent("Back to Hades · What changed since you last played: Patch 1.1.");
  });

  describe("Creative Moments", () => {
    const desktop = window as unknown as Record<string, unknown>;
    let answered: boolean;
    let listeners: Map<string, (event: unknown) => void>;
    const invoke = vi.fn(async (command: string, args?: Record<string, unknown>): Promise<unknown> => {
      if (command === "plugin:event|listen") {
        listeners.set(String(args?.event), args?.handler as (event: unknown) => void);
        return 1;
      }
      if (command === "plugin:event|unlisten") return null;
      if (command === "creative_moments_action") answered = true;
      if (command.startsWith("creative_moments")) {
        return { enabled: args?.action === "enable", cloud: false, answered, cloudImageCents: 2 };
      }
      throw new Error(`not mocked: ${command}`);
    });

    beforeEach(() => {
      answered = false;
      listeners = new Map();
      invoke.mockClear();
      desktop.__TAURI_INTERNALS__ = { invoke, transformCallback: (fn: unknown) => fn };
      desktop.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
      api.getCapabilities.mockResolvedValue(DESKTOP);
      return () => {
        delete desktop.__TAURI_INTERNALS__;
        delete desktop.__TAURI_EVENT_PLUGIN_INTERNALS__;
      };
    });

    it.each([
      ["Yes", "enable"],
      ["No", "mute"],
    ])("asks once in a notification, and %s clears it", async (name, action) => {
      render(<App />);
      const ask = await screen.findByRole("complementary", { name: "Creative Moments" });
      expect(ask.closest("main")).toBeNull();
      await userEvent.click(within(ask).getByRole("button", { name }));
      await waitFor(() => expect(screen.queryByRole("complementary", { name: "Creative Moments" })).toBeNull());
      expect(invoke).toHaveBeenCalledWith("creative_moments_action", { action }, undefined);
    });

    it("steps aside while the bell or the Activity list is open", async () => {
      ranHandlers.length = 0;
      render(<App />);
      const question = () => screen.queryByRole("complementary", { name: "Creative Moments" });
      await screen.findByRole("complementary", { name: "Creative Moments" });
      await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
      expect(question()).toBeNull();
      await userEvent.keyboard("{Escape}");
      expect(question()).toBeVisible();

      await waitFor(() => expect(ranHandlers.length).toBe(1));
      act(() => ranHandlers[0]({ id: "auto-1", name: "board", result: { text: "Done.", error: "", stop: "end_turn" } }));
      const dock = screen.getByRole("complementary", { name: "Activity" });
      await userEvent.click(within(dock).getByRole("button", { name: /Activity/ }));
      expect(question()).toBeNull();
      await userEvent.click(within(dock).getByRole("button", { name: /Activity/ }));
      expect(question()).toBeVisible();
    });

    it("puts a picture shared in another chat in the bell, which opens that chat", async () => {
      answered = true;
      render(<App />);
      await waitFor(() => expect(listeners.has("creative-moments")).toBe(true));
      await screen.findByRole("navigation", { name: "Views" });
      const share = (conversationId: string) =>
        act(() =>
          listeners.get("creative-moments")?.({
            payload: { conversationId, picture: "/home/user/media/creative-1.png", caption: "For you.", atMs: 1 },
          }),
        );
      await userEvent.click(within(screen.getByRole("navigation", { name: "Views" })).getByRole("button", { name: "Chat" }));
      act(() => viewedChatHandler.current?.("shell-here"));
      share("shell-here");
      expect(screen.queryByRole("button", { name: "Notifications, 1 new" })).toBeNull();

      share("shell-other");
      await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
      const menu = screen.getByRole("dialog", { name: "Notifications" });
      expect(menu).toHaveTextContent("shared a new picture with you.");
      await userEvent.click(within(menu).getByRole("button", { name: "Open picture" }));
      expect(await screen.findByText("Opened shell-other")).toBeInTheDocument();
    });
  });

  describe("the plan nudge", () => {
    const desktop = window as unknown as Record<string, unknown>;
    const TITLE = "A bigger Grok plan includes more capacity for this kind of work. Want details?";
    const invoke = vi.fn(async (command: string): Promise<unknown> => {
      // Unanswered as far as the shell knows, so any second look would show it again.
      if (command === "budget_card") return { title: TITLE, primary: "Details", secondary: "Not now" };
      if (command === "answer_budget_card") return null;
      if (command === "plugin:event|listen") return 1;
      if (command === "plugin:event|unlisten") return null;
      throw new Error(`not mocked: ${command}`);
    });
    const calls = (command: string) => invoke.mock.calls.filter(([c]) => c === command);

    beforeEach(() => {
      invoke.mockClear();
      desktop.__TAURI_INTERNALS__ = { invoke, transformCallback: (fn: unknown) => fn };
      desktop.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
      api.getCapabilities.mockResolvedValue(DESKTOP);
      return () => {
        delete desktop.__TAURI_INTERNALS__;
        delete desktop.__TAURI_EVENT_PLUGIN_INTERNALS__;
      };
    });

    async function openBell() {
      await userEvent.click(await screen.findByRole("button", { name: "Notifications, 1 new" }));
      return screen.getByRole("dialog", { name: "Notifications" });
    }

    it.each([
      ["Not now", false],
      ["Details", true],
    ])("lands in the bell once, and %s clears it", async (name, primary) => {
      render(<App />);
      await screen.findByRole("button", { name: "Notifications, 1 new" });
      expect(screen.queryByText(TITLE)).toBeNull(); // No toast: only the bell's number.
      const menu = await openBell();
      expect(within(menu).getAllByRole("listitem")).toHaveLength(1);
      expect(menu).toHaveTextContent(TITLE);
      await userEvent.click(within(menu).getByRole("button", { name }));
      expect(invoke).toHaveBeenCalledWith("answer_budget_card", { key: "nudge", primary }, undefined);
      expect(screen.queryByText(TITLE)).toBeNull();
      expect(screen.getByRole("button", { name: "Notifications" })).toBeVisible();
      expect(calls("answer_budget_card")).toHaveLength(1);
    });

    it.each(["Clear all", `Dismiss: ${TITLE}`])("%s counts as Not now", async (name) => {
      render(<App />);
      const menu = await openBell();
      await userEvent.click(within(menu).getByRole("button", { name }));
      expect(invoke).toHaveBeenCalledWith("answer_budget_card", { key: "nudge", primary: false }, undefined);
      expect(screen.queryByText(TITLE)).toBeNull();
    });
  });

  describe("the free cloud question", () => {
    const desktop = window as unknown as Record<string, unknown>;
    const TEXT =
      "Nyx Agent can use free cloud models to reduce costs when local models aren't the best fit. Use free cloud models?";
    const invoke = vi.fn(async (command: string): Promise<unknown> => {
      if (command === "ask_free_cloud") return "now";
      if (command === "plugin:event|listen") return 1;
      if (command === "plugin:event|unlisten") return null;
      throw new Error(`not mocked: ${command}`);
    });

    beforeEach(() => {
      api.setFreeCloud.mockClear();
      desktop.__TAURI_INTERNALS__ = { invoke, transformCallback: (fn: unknown) => fn };
      desktop.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
      api.getCapabilities.mockResolvedValue(DESKTOP);
      return () => {
        delete desktop.__TAURI_INTERNALS__;
        delete desktop.__TAURI_EVENT_PLUGIN_INTERNALS__;
      };
    });

    it.each([
      ["Yes", true],
      ["No", false],
    ])("waits in the bell, and %s saves the answer without another notice", async (name, on) => {
      render(<App />);
      await userEvent.click(await screen.findByRole("button", { name: "Notifications, 1 new" }));
      const menu = screen.getByRole("dialog", { name: "Notifications" });
      expect(menu).toHaveTextContent(TEXT);
      await userEvent.click(within(menu).getByRole("button", { name }));
      expect(api.setFreeCloud.mock.calls).toEqual([[on]]);
      expect(screen.queryByText(TEXT)).toBeNull();
      expect(screen.getByRole("button", { name: "Notifications" })).toBeVisible();
    });

    it.each(["Clear all", `Dismiss: ${TEXT}`])("%s answers nothing", async (name) => {
      render(<App />);
      await userEvent.click(await screen.findByRole("button", { name: "Notifications, 1 new" }));
      await userEvent.click(within(screen.getByRole("dialog", { name: "Notifications" })).getByRole("button", { name }));
      expect(screen.queryByText(TEXT)).toBeNull();
      expect(api.setFreeCloud).not.toHaveBeenCalled();
    });
  });

  it("puts a scheduled run's result in the bell, not the chat, with a follow-up", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    ranHandlers.length = 0;
    render(<App />);
    await waitFor(() => expect(ranHandlers.length).toBe(1));
    expect(screen.getByRole("button", { name: "Notifications" })).toBeVisible();
    act(() => {
      ranHandlers[0]({
        id: "auto-2",
        name: "board",
        result: { text: "", error: "API key rejected", stop: "error" },
      });
    });
    const bell = screen.getByRole("button", { name: "Notifications, 1 new" });
    await userEvent.click(bell);
    expect(screen.getByRole("button", { name: "Notifications" })).toBeVisible();
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    expect(menu).toHaveTextContent("board failed");
    await userEvent.click(within(menu).getByRole("button", { name: "Find the cause" }));
    expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
    expect(screen.getByText(/^Chat page: The "board" automation failed: API key rejected/)).toBeVisible();
  });

  /** One desktop event, as the page's own event stream delivers it. */
  function desktopEvent(event: string, payload: unknown) {
    act(() => dispatch(`data: ${JSON.stringify({ event, payload })}`));
  }

  it("a failed run links to its log on Automations beside Find the cause", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    ranHandlers.length = 0;
    render(<App />);
    await waitFor(() => expect(ranHandlers.length).toBe(1));
    act(() => {
      ranHandlers[0]({ id: "auto-2", name: "board", result: { text: "", error: "API key rejected", stop: "error" } });
    });
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    expect(within(menu).getByRole("button", { name: "Find the cause" })).toBeVisible();
    await userEvent.click(within(menu).getByRole("button", { name: "Open Automations" }));
    expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
    expect(view("Automations")).toHaveAttribute("aria-current", "page");
  });

  it("a run that finished offers no Open Automations", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    ranHandlers.length = 0;
    render(<App />);
    await waitFor(() => expect(ranHandlers.length).toBe(1));
    act(() => {
      ranHandlers[0]({ id: "auto-1", name: "digest", result: { text: "3 new mails.", error: "", stop: "end_turn" } });
    });
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    expect(within(menu).getByRole("button", { name: "Ask about it" })).toBeVisible();
    expect(within(menu).queryByRole("button", { name: "Open Automations" })).toBeNull();
  });

  describe("Print Lab alerts", () => {
    const PRINT_LAB: Capabilities = { ...DESKTOP, printLab: true };
    const failed = {
      key: "192.168.1.50:7125:failed",
      alert: "failed",
      priority: "critical",
      printer: "voron",
      title: "voron print failed",
      body: "42% · benchy.gcode",
    };

    it.each(["default", "denied"] as const)(
      "a failed print reaches the bell and a toast with the browser's permission %s",
      async (permission) => {
        const BrowserNotification = Object.assign(vi.fn(), { permission });
        vi.stubGlobal("Notification", BrowserNotification);
        try {
          api.getCapabilities.mockResolvedValue(PRINT_LAB);
          render(<App />);
          await screen.findByRole("button", { name: "Notifications" });
          desktopEvent("print-lab://notice", failed);
          const toast = within(screen.getByRole("list", { name: "Recent notifications" })).getByRole("alert");
          expect(toast).toHaveTextContent("voron print failed. 42% · benchy.gcode");
          expect(toast.closest("li")).toHaveClass("critical");
          await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
          const menu = screen.getByRole("dialog", { name: "Notifications" });
          const row = within(menu).getByRole("listitem");
          expect(within(row).getByText("Print Lab")).toBeVisible();
          expect(within(row).getByText("voron print failed")).toBeVisible();
          expect(within(row).getByText("42% · benchy.gcode")).toBeVisible();
          await userEvent.click(within(menu).getByRole("button", { name: "Open Print Lab" }));
          expect(await screen.findByText("Print Lab page on printers at voron")).toBeVisible();
          expect(BrowserNotification).not.toHaveBeenCalled();
        } finally {
          vi.unstubAllGlobals();
        }
      },
    );

    it("a finished print is a plain toast whose button opens Print Lab in one press", async () => {
      api.getCapabilities.mockResolvedValue(PRINT_LAB);
      render(<App />);
      await screen.findByRole("button", { name: "Notifications" });
      desktopEvent("print-lab://notice", {
        key: "192.168.1.50:7125:finished",
        alert: "finished",
        priority: "high",
        printer: "",
        title: "Printer finished a print",
        body: "",
      });
      const toasts = screen.getByRole("list", { name: "Recent notifications" });
      const toast = within(toasts).getByRole("status");
      expect(toast).toHaveTextContent("Printer finished a print");
      expect(toast.closest("li")).not.toHaveClass("critical");
      await userEvent.click(within(toasts).getByRole("button", { name: "Open Print Lab" }));
      expect(await screen.findByText("Print Lab page on printers at no printer")).toBeVisible();
      expect(screen.queryByRole("dialog")).toBeNull();
    });

    it("a payload that is not an alert shows nothing", async () => {
      api.getCapabilities.mockResolvedValue(PRINT_LAB);
      render(<App />);
      await screen.findByRole("button", { name: "Notifications" });
      desktopEvent("print-lab://notice", { key: "x", alert: "exploded", title: "Nope" });
      desktopEvent("print-lab://notice", null);
      expect(screen.getByRole("button", { name: "Notifications" })).toBeVisible();
      expect(screen.queryByRole("list", { name: "Recent notifications" })).toBeNull();
    });

    it("a missing notification status still lets a finished-print toast through", async () => {
      api.getCapabilities.mockResolvedValue({ ...PRINT_LAB, notifications: true });
      api.getNotificationStatus.mockResolvedValue(null as never);
      render(<App />);
      await screen.findByRole("button", { name: "Notifications" });
      await waitFor(() => expect(api.getNotificationStatus).toHaveBeenCalled());
      desktopEvent("print-lab://notice", {
        key: "192.168.1.50:7125:finished",
        alert: "finished",
        priority: "high",
        printer: "",
        title: "Printer finished a print",
        body: "",
      });
      const toasts = await screen.findByRole("list", { name: "Recent notifications" });
      expect(within(toasts).getByRole("status")).toHaveTextContent("Printer finished a print");
    });
  });

  describe("a clicked desktop notification", () => {
    const PRINT_LAB: Capabilities = { ...DESKTOP, printLab: true };

    it("opens the chat it was about", async () => {
      api.getCapabilities.mockResolvedValue(DESKTOP);
      render(<App />);
      await screen.findByRole("button", { name: "Notifications" });
      desktopEvent("notice://navigate", { kind: "chat", id: "shell-c9" });
      expect(await screen.findByText("Opened shell-c9")).toBeVisible();
      expect(view("Chat")).toHaveAttribute("aria-current", "page");
    });

    it("opens Print Lab at the printer, Automations, the Workboard and Pulse", async () => {
      api.getCapabilities.mockResolvedValue(PRINT_LAB);
      render(<App />);
      await screen.findByRole("button", { name: "Notifications" });
      desktopEvent("notice://navigate", { kind: "printLab", printer: "voron" });
      expect(await screen.findByText("Print Lab page on printers at voron")).toBeVisible();
      desktopEvent("notice://navigate", { kind: "automations" });
      expect(view("Automations")).toHaveAttribute("aria-current", "page");
      desktopEvent("notice://navigate", { kind: "workboard" });
      expect(await screen.findByText("Workboard page")).toBeVisible();
      desktopEvent("notice://navigate", { kind: "pulse" });
      expect(await screen.findByText("Pulse page")).toBeVisible();
    });

    it("ignores a target it does not know and stays where it is", async () => {
      api.getCapabilities.mockResolvedValue(DESKTOP);
      render(<App />);
      await screen.findByRole("button", { name: "Notifications" });
      desktopEvent("notice://navigate", { kind: "chat" });
      desktopEvent("notice://navigate", { kind: "elsewhere" });
      expect(view("Home")).toHaveAttribute("aria-current", "page");
    });
  });

  it("an auto-resume that stopped opens the Workboard from its bell entry", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await screen.findByRole("button", { name: "Notifications" });
    desktopEvent("workboard://auto-resume", { cardId: "w-1", text: "Auto-resume stopped: Morning digest." });
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    await userEvent.click(
      within(screen.getByRole("dialog", { name: "Notifications" })).getByRole("button", { name: "Open Workboard" }),
    );
    expect(await screen.findByText("Workboard page")).toBeVisible();
  });

  it("a game companion ping opens Pulse from its bell entry", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    gameNotices.length = 0;
    render(<App />);
    await waitFor(() => expect(gameNotices.length).toBe(1));
    act(() => gameNotices[0]("Back to Hades · Patch 1.1."));
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    await userEvent.click(
      within(screen.getByRole("dialog", { name: "Notifications" })).getByRole("button", { name: "Open Pulse" }),
    );
    expect(await screen.findByText("Pulse page")).toBeVisible();
  });

  it("an auto-resume that stopped for the day lands in the bell", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);
    await screen.findByRole("button", { name: "Notifications" });
    const text = "Auto-resume stopped: Morning digest. Resume it from the Workboard.";
    act(() => dispatch(`data: ${JSON.stringify({ event: "workboard://auto-resume", payload: { cardId: "w-1", text } })}`));
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    expect(screen.getByRole("dialog", { name: "Notifications" })).toHaveTextContent(text);
  });

  it("a companion's wake opens Chat and lands in the bell", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    companionHandlers.length = 0;
    render(<App />);
    await waitFor(() => expect(companionHandlers.length).toBe(1));
    act(() => companionHandlers[0]({ companion: "pixel", name: "Pixel", kind: "wake", text: "" }));
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    expect(screen.getByRole("dialog", { name: "Notifications" })).toHaveTextContent("Pixel woke this app.");
  });

  it("an update found in the background lands in the bell", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    updateHandlers.length = 0;
    render(<App />);
    await waitFor(() => expect(updateHandlers.length).toBe(1));
    act(() => updateHandlers[0]({ version: "1.0.0", channel: "beta", updatable: true, note: null, available: "1.0.1" }));
    await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
    expect(screen.getByRole("dialog", { name: "Notifications" })).toHaveTextContent(
      "Version 1.0.1 is ready to install.",
    );
  });

  it("while the window is in the background, a finished reply and a Workboard tidy land in the bell", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    api.getWorkboard.mockResolvedValueOnce({
      columns: [],
      archived: [],
      stamp: 1,
      swept: { text: "Archived 2 finished cards", ids: ["a", "b"], at: 7 },
    } as never);
    chatHandlers.length = 0;
    const focus = vi.spyOn(document, "hasFocus").mockReturnValue(false);
    render(<App />);
    await waitFor(() => expect(chatHandlers.length).toBeGreaterThan(0));
    act(() => {
      for (const h of chatHandlers) h({ conversationId: "shell-c9", event: { kind: "text", text: "Hi" } });
      for (const h of chatHandlers) h({ conversationId: "shell-c9", event: { kind: "done", stop: "end_turn", worked: true } });
    });
    focus.mockRestore();
    await userEvent.click(await screen.findByRole("button", { name: "Notifications, 2 new" }));
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    // Each entry says what happened, to what, and where it came from.
    expect(menu).toHaveTextContent('Reply finished in "Trip plans"');
    expect(within(menu).getByText("Chat")).toBeVisible();
    expect(within(menu).getByText("Trip plans · just now")).toBeVisible();
    expect(menu).toHaveTextContent("Archived 2 finished cards");
    expect(menu).toHaveTextContent("Workboard");
    await userEvent.click(within(menu).getByRole("button", { name: "Undo" }));
    expect(api.workboardSweepUndo).toHaveBeenCalledTimes(1);
    // Open chat opens that very chat, not just the Chat page.
    await userEvent.click(screen.getByRole("button", { name: /^Notifications/ }));
    await userEvent.click(
      within(screen.getByRole("dialog", { name: "Notifications" })).getByRole("button", { name: "Open chat" }),
    );
    expect(await screen.findByText("Opened shell-c9")).toBeInTheDocument();
  });

  it("only adds a finished-work bell when the completed chat is not being viewed", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    chatHandlers.length = 0;
    const focus = vi.spyOn(document, "hasFocus").mockReturnValue(true);
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
    try {
      render(<App />);
      await waitFor(() => expect(chatHandlers.length).toBeGreaterThan(0));
      await openPage("Chat");
      act(() => viewedChatHandler.current?.("shell-c9"));
      function finish(id: string, worked: boolean, stop = "end_turn") {
        act(() => {
          for (const h of chatHandlers) h({ conversationId: id, event: { kind: "done", stop, worked } });
        });
      }
      finish("shell-c9", true);
      finish("shell-other", false);
      finish("shell-other", true, "halted");
      expect(screen.queryByRole("button", { name: /Notifications, [1-9]/ })).toBeNull();
      finish("shell-other", true);
      await screen.findByRole("button", { name: "Notifications, 1 new" });
      focus.mockReturnValue(false);
      finish("shell-c9", true);
      await screen.findByRole("button", { name: "Notifications, 2 new" });
      await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
      expect(screen.getByRole("dialog", { name: "Notifications" })).toHaveTextContent('Reply finished in "Trip plans"');
    } finally {
      focus.mockRestore();
      hidden.mockRestore();
    }
  });

  it("remote completion alerts are suppressed for the viewed chat and do not duplicate the bell", async () => {
    api.getCapabilities.mockResolvedValue(api.WEB);
    chatHandlers.length = 0;
    remoteHandlers.length = 0;
    const focus = vi.spyOn(document, "hasFocus").mockReturnValue(true);
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
    try {
      render(<App />);
      await waitFor(() => expect(remoteHandlers.length).toBeGreaterThan(0));
      await waitFor(() => expect(screen.queryByRole("button", { name: "Halt" })).toBeNull());
      await openPage("Chat");
      act(() => viewedChatHandler.current?.("shell-c9"));
      function complete(id: string) {
        act(() => {
          for (const handler of chatHandlers) handler({ conversationId: id, event: { kind: "done", stop: "end_turn", worked: true } });
          remoteHandlers.at(-1)?.({ id: "done:" + id, kind: "run_done", title: "Reply finished", body: "Response is ready.", conversationId: id });
        });
      }
      complete("shell-c9");
      expect(screen.queryByRole("button", { name: /Notifications, [1-9]/ })).toBeNull();
      complete("shell-other");
      await screen.findByRole("button", { name: "Notifications, 1 new" });
    } finally {
      focus.mockRestore();
      hidden.mockRestore();
    }
  });

  it("shows a run_error remote alert as an error toast and keeps needs_you and run_done as they were", async () => {
    api.getCapabilities.mockResolvedValue(api.WEB);
    remoteHandlers.length = 0;
    render(<App />);
    await waitFor(() => expect(remoteHandlers.length).toBeGreaterThan(0));
    act(() => {
      remoteHandlers.at(-1)?.({
        id: "sched:job-1:1",
        kind: "run_error",
        title: "Nightly backup",
        body: "disk is full",
      });
    });
    const errorToast = await screen.findByRole("alert");
    expect(errorToast).toHaveTextContent("disk is full");
    expect(errorToast.closest(".toast")).toHaveClass("error");

    act(() => {
      remoteHandlers.at(-1)?.({
        id: "inbox:ask:1",
        kind: "needs_you",
        title: "Needs you",
        body: "Approve deploy?",
        conversationId: "shell-c9",
      });
    });
    const infoToast = await screen.findByRole("status");
    expect(infoToast).toHaveTextContent("Approve deploy?");
    expect(infoToast.closest(".toast")).toHaveClass("info");

    act(() => {
      remoteHandlers.at(-1)?.({
        id: "sched:job-2:1",
        kind: "run_done",
        title: "Nightly backup",
        body: "Backup finished.",
      });
    });
    await waitFor(() => expect(screen.getByText("Backup finished.")).toBeInTheDocument());
    expect(screen.getByText("Backup finished.").closest(".toast")).toHaveClass("success");
  });

  describe("the bell and what floats over the page", () => {
    const failed = (name: string) => ({ id: name, name, result: { text: "", error: "API key rejected", stop: "error" } });
    const update = { version: "1.0.0", channel: "beta", updatable: true, note: null, available: "1.0.1" };
    const toasts = () => screen.queryByRole("list", { name: "Recent notifications" });

    async function shown() {
      api.getCapabilities.mockResolvedValue(DESKTOP);
      ranHandlers.length = 0;
      updateHandlers.length = 0;
      skillOffers.length = 0;
      const page = render(<App />);
      await waitFor(() => expect(ranHandlers.length).toBe(1));
      await waitFor(() => expect(updateHandlers.length).toBe(1));
      return page;
    }

    it("a saved setting, a forgotten memory and its Undo toast once and never reach the bell", async () => {
      await shown();
      await openPage("Settings");
      await userEvent.click(await screen.findByRole("button", { name: "Save a setting" }));
      expect(within(toasts()!).getByRole("status")).toHaveTextContent("Quiet hours saved");

      await openPage("Personal");
      await userEvent.click(await screen.findByRole("button", { name: "Forget a memory" }));
      const forgot = within(toasts()!).getByText('Forgot "Drinks green tea"').closest("li")!;
      await userEvent.click(within(forgot).getByRole("button", { name: "Undo" }));
      expect(api.undoForgetMemoryRow.mock.calls).toEqual([["mem-1"]]);
      expect(await within(toasts()!).findByText("Restored to Personal.")).toBeVisible();

      await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
      const menu = screen.getByRole("dialog", { name: "Notifications" });
      expect(menu).toHaveTextContent("Nothing new.");
      expect(within(menu).queryAllByRole("listitem")).toHaveLength(0);
    });

    it("opening the bell drops the toasts for good; one that arrives after it closes shows", async () => {
      await shown();
      act(() => ranHandlers[0](failed("board")));
      expect(within(toasts()!).getByRole("alert")).toHaveTextContent("board failed");

      await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
      expect(toasts()).toBeNull();
      act(() => ranHandlers[0](failed("mail")));
      expect(toasts()).toBeNull();
      expect(screen.getByRole("dialog", { name: "Notifications" })).toHaveTextContent("mail failed");

      await userEvent.keyboard("{Escape}");
      expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
      expect(toasts()).toBeNull();
      act(() => ranHandlers[0](failed("notes")));
      expect(within(toasts()!).getAllByRole("alert").map((toast) => toast.textContent)).toEqual([
        expect.stringContaining("notes failed"),
      ]);
    });

    it("an open Activity list hides the toasts, and closing it brings them back", async () => {
      await shown();
      act(() => ranHandlers[0](failed("board")));
      const dock = screen.getByRole("complementary", { name: "Activity" });
      await userEvent.click(within(dock).getByRole("button", { name: /Activity/ }));
      expect(within(dock).getByRole("listitem", { name: "board" })).toBeVisible();
      expect(toasts()).toBeNull();
      await userEvent.click(within(dock).getByRole("button", { name: /Activity/ }));
      expect(within(toasts()!).getByRole("alert")).toHaveTextContent("board failed");
    });

    it("two failures in one batch both show as toasts", async () => {
      await shown();
      act(() => {
        ranHandlers[0](failed("board"));
        ranHandlers[0](failed("mail"));
      });
      expect(within(toasts()!).getAllByRole("alert").map((toast) => toast.textContent)).toEqual([
        expect.stringContaining("board failed"),
        expect.stringContaining("mail failed"),
      ]);
    });

    it("the same update, found again and again, stays one quiet bell entry and never relights a read badge", async () => {
      await shown();
      act(() => updateHandlers[0](update));
      act(() => ranHandlers[0](failed("board")));
      act(() => updateHandlers[0](update));
      expect(within(toasts()!).queryByText("Version 1.0.1 is ready to install.")).toBeNull();
      await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
      const menu = screen.getByRole("dialog", { name: "Notifications" });
      expect(within(menu).getAllByText("Version 1.0.1 is ready to install.")).toHaveLength(1);
      await userEvent.keyboard("{Escape}");

      await openPage("Settings");
      await userEvent.click(await screen.findByRole("button", { name: "Save a setting" }));
      act(() => updateHandlers[0](update));
      expect(screen.getByRole("button", { name: "Notifications" })).toBeVisible();
      expect(within(toasts()!).queryByText("Version 1.0.1 is ready to install.")).toBeNull();
      await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
      expect(
        within(screen.getByRole("dialog", { name: "Notifications" })).getAllByText("Version 1.0.1 is ready to install."),
      ).toHaveLength(1);
    });

    it("an update cleared from the bell stays away until a newer one is found", async () => {
      await shown();
      act(() => updateHandlers[0](update));
      await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
      await userEvent.click(screen.getByRole("button", { name: "Clear all" }));
      await userEvent.keyboard("{Escape}");

      act(() => updateHandlers[0](update));
      expect(screen.getByRole("button", { name: "Notifications" })).toBeVisible();
      act(() => updateHandlers[0]({ ...update, available: "1.0.2" }));
      await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
      const menu = screen.getByRole("dialog", { name: "Notifications" });
      expect(within(menu).getAllByRole("listitem")).toHaveLength(1);
      expect(menu).toHaveTextContent("Version 1.0.2 is ready to install.");
    });

    it("combines clears across filters in one opening so Undo restores every batch in order", async () => {
      await shown();
      act(() => {
        ranHandlers[0]({ id: "first", name: "first", result: { text: "done 1", error: "", stop: "end_turn" } });
        ranHandlers[0](failed("second"));
        ranHandlers[0]({ id: "third", name: "third", result: { text: "done 3", error: "", stop: "end_turn" } });
      });
      await userEvent.click(screen.getByRole("button", { name: "Notifications, 3 new" }));
      const menu = screen.getByRole("dialog", { name: "Notifications" });

      await userEvent.click(within(menu).getByRole("tab", { name: "Needs attention" }));
      await userEvent.click(within(menu).getByRole("button", { name: "Clear these" }));

      await userEvent.click(within(menu).getByRole("tab", { name: "All" }));
      await userEvent.click(within(menu).getByRole("button", { name: "Clear all" }));
      expect(toasts()).toBeNull();

      await userEvent.keyboard("{Escape}");
      expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();

      const toastItems = within(toasts()!).getAllByRole("listitem");
      expect(toastItems).toHaveLength(1);
      expect(toastItems[0]).toHaveTextContent("Cleared all notifications.");
      const undoButtons = within(toasts()!).getAllByRole("button", { name: "Undo" });
      expect(undoButtons).toHaveLength(1);

      await userEvent.click(undoButtons[0]);
      expect(toasts()).toBeNull();

      await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
      const reopened = screen.getByRole("dialog", { name: "Notifications" });
      const rows = within(reopened).getAllByRole("listitem");
      expect(rows.map((row) => row.textContent)).toEqual([
        expect.stringContaining("third finished: done 3"),
        expect.stringContaining("second failed: API key rejected"),
        expect.stringContaining("first finished: done 1"),
      ]);
    });

    it("combines partial clears across filters, keeps surviving read rows and focus behavior, and activates Undo with Enter", async () => {
      await shown();
      act(() => {
        ranHandlers[0]({ id: "oldest", name: "oldest", result: { text: "done 1", error: "", stop: "end_turn" } });
        ranHandlers[0](failed("middle"));
        ranHandlers[0]({ id: "newest", name: "newest", result: { text: "done 3", error: "", stop: "end_turn" } });
      });
      const bell = screen.getByRole("button", { name: "Notifications, 3 new" });
      await userEvent.click(bell);
      const menu = screen.getByRole("dialog", { name: "Notifications" });
      await userEvent.click(within(menu).getByRole("button", { name: /^Mark read: oldest finished/ }));

      await userEvent.click(within(menu).getByRole("tab", { name: "Needs attention" }));
      await userEvent.click(within(menu).getByRole("button", { name: "Clear these" }));

      await userEvent.click(within(menu).getByRole("tab", { name: "Unread" }));
      await userEvent.click(within(menu).getByRole("button", { name: "Clear these" }));

      await userEvent.keyboard("{Escape}");
      expect(screen.getByRole("button", { name: "Notifications" })).toHaveFocus();

      const toastItems = within(toasts()!).getAllByRole("listitem");
      expect(toastItems).toHaveLength(1);
      expect(toastItems[0]).toHaveTextContent("Cleared 2 notifications.");
      const undo = within(toastItems[0]).getByRole("button", { name: "Undo" });
      act(() => undo.focus());
      expect(undo).toHaveFocus();
      await userEvent.keyboard("{Enter}");
      expect(toasts()).toBeNull();

      await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
      const rows = within(screen.getByRole("dialog", { name: "Notifications" })).getAllByRole("listitem");
      expect(rows.map((row) => [row.textContent, row.classList.contains("unread")])).toEqual([
        [expect.stringContaining("newest finished: done 3"), true],
        [expect.stringContaining("middle failed: API key rejected"), true],
        [expect.stringContaining("oldest finished: done 1"), false],
      ]);
    });

    it("single clears keep their existing messages, and closing without clearing shows no Undo", async () => {
      await shown();
      act(() => {
        ranHandlers[0]({ id: "first", name: "first", result: { text: "done 1", error: "", stop: "end_turn" } });
        ranHandlers[0](failed("second"));
      });
      await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
      await userEvent.keyboard("{Escape}");
      expect(toasts()).toBeNull();

      await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
      const menu = screen.getByRole("dialog", { name: "Notifications" });
      await userEvent.click(within(menu).getByRole("tab", { name: "Needs attention" }));
      await userEvent.click(within(menu).getByRole("button", { name: "Clear these" }));
      await userEvent.keyboard("{Escape}");
      expect(within(toasts()!).getByText("Cleared 1 notifications.")).toBeVisible();
      await userEvent.click(within(toasts()!).getByRole("button", { name: "Undo" }));

      await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
      await userEvent.click(within(screen.getByRole("dialog", { name: "Notifications" })).getByRole("button", { name: "Clear all" }));
      await userEvent.keyboard("{Escape}");
      expect(within(toasts()!).getByText("Cleared all notifications.")).toBeVisible();
      await userEvent.click(within(toasts()!).getByRole("button", { name: "Undo" }));

      await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
      expect(within(screen.getByRole("dialog", { name: "Notifications" })).getAllByRole("listitem")).toHaveLength(2);
    });

    it("keeps both cleared batches pending while the bell stays open longer than 6 seconds", async () => {
      vi.useFakeTimers({ shouldAdvanceTime: true });
      try {
        await shown();
        act(() => {
          ranHandlers[0]({ id: "first", name: "first", result: { text: "done 1", error: "", stop: "end_turn" } });
          ranHandlers[0](failed("second"));
          ranHandlers[0]({ id: "third", name: "third", result: { text: "done 3", error: "", stop: "end_turn" } });
        });
        await userEvent.click(screen.getByRole("button", { name: "Notifications, 3 new" }));
        const menu = screen.getByRole("dialog", { name: "Notifications" });
        await userEvent.click(within(menu).getByRole("tab", { name: "Needs attention" }));
        await userEvent.click(within(menu).getByRole("button", { name: "Clear these" }));
        await userEvent.click(within(menu).getByRole("tab", { name: "All" }));
        await userEvent.click(within(menu).getByRole("button", { name: "Clear all" }));

        act(() => vi.advanceTimersByTime(10_000));
        expect(toasts()).toBeNull();

        await userEvent.keyboard("{Escape}");
        expect(within(toasts()!).getByText("Cleared all notifications.")).toBeVisible();
        await userEvent.click(within(toasts()!).getByRole("button", { name: "Undo" }));

        await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
        const rows = within(screen.getByRole("dialog", { name: "Notifications" })).getAllByRole("listitem");
        expect(rows.map((row) => row.textContent)).toEqual([
          expect.stringContaining("third finished: done 3"),
          expect.stringContaining("second failed: API key rejected"),
          expect.stringContaining("first finished: done 1"),
        ]);
      } finally {
        vi.useRealTimers();
      }
    });

    it("after the combined Undo expires, neither batch returns and a later clear only restores itself", async () => {
      vi.useFakeTimers({ shouldAdvanceTime: true });
      try {
        await shown();
        act(() => {
          ranHandlers[0]({ id: "first", name: "first", result: { text: "done 1", error: "", stop: "end_turn" } });
          ranHandlers[0](failed("second"));
          ranHandlers[0]({ id: "third", name: "third", result: { text: "done 3", error: "", stop: "end_turn" } });
        });
        await userEvent.click(screen.getByRole("button", { name: "Notifications, 3 new" }));
        const menu = screen.getByRole("dialog", { name: "Notifications" });
        await userEvent.click(within(menu).getByRole("tab", { name: "Needs attention" }));
        await userEvent.click(within(menu).getByRole("button", { name: "Clear these" }));
        await userEvent.click(within(menu).getByRole("tab", { name: "All" }));
        await userEvent.click(within(menu).getByRole("button", { name: "Clear all" }));
        await userEvent.keyboard("{Escape}");
        expect(within(toasts()!).getByRole("button", { name: "Undo" })).toBeVisible();

        act(() => vi.advanceTimersByTime(6_000));
        expect(toasts()).toBeNull();

        await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
        expect(screen.getByRole("dialog", { name: "Notifications" })).toHaveTextContent("Nothing new.");
        await userEvent.keyboard("{Escape}");

        act(() => {
          ranHandlers[0]({ id: "fourth", name: "fourth", result: { text: "done 4", error: "", stop: "end_turn" } });
        });
        await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
        await userEvent.click(within(screen.getByRole("dialog", { name: "Notifications" })).getByRole("button", { name: "Clear all" }));
        await userEvent.keyboard("{Escape}");
        await userEvent.click(within(toasts()!).getByRole("button", { name: "Undo" }));

        await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
        const rows = within(screen.getByRole("dialog", { name: "Notifications" })).getAllByRole("listitem");
        expect(rows.map((row) => row.textContent)).toEqual([
          expect.stringContaining("fourth finished: done 4"),
        ]);
      } finally {
        vi.useRealTimers();
      }
    });

    it("a plan-only clear after a real clear keeps the pending batch and never restores the plan question", async () => {
      const desktop = window as unknown as Record<string, unknown>;
      const TITLE = "A bigger Grok plan includes more capacity for this kind of work. Want details?";
      const invoke = vi.fn(async (command: string): Promise<unknown> => {
        if (command === "budget_card") return { title: TITLE, primary: "Details", secondary: "Not now" };
        if (command === "answer_budget_card") return null;
        if (command === "plugin:event|listen") return 1;
        if (command === "plugin:event|unlisten") return null;
        throw new Error(`not mocked: ${command}`);
      });
      desktop.__TAURI_INTERNALS__ = { invoke, transformCallback: (fn: unknown) => fn };
      desktop.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
      try {
        const page = await shown();
        await screen.findByRole("button", { name: "Notifications, 1 new" });
        act(() => ranHandlers[0](failed("board")));
        await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
        const menu = screen.getByRole("dialog", { name: "Notifications" });

        await userEvent.click(within(menu).getByRole("tab", { name: "Needs attention" }));
        await userEvent.click(within(menu).getByRole("button", { name: "Clear these" }));

        await userEvent.click(within(menu).getByRole("tab", { name: "All" }));
        expect(within(menu).getAllByRole("listitem")).toHaveLength(1);
        expect(menu).toHaveTextContent(TITLE);
        await userEvent.click(within(menu).getByRole("button", { name: "Clear all" }));
        expect(invoke).toHaveBeenCalledWith("answer_budget_card", { key: "nudge", primary: false }, undefined);

        await userEvent.keyboard("{Escape}");
        const undo = within(toasts()!).getByRole("button", { name: "Undo" });
        await userEvent.click(undo);

        await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
        const rows = within(screen.getByRole("dialog", { name: "Notifications" })).getAllByRole("listitem");
        expect(rows.map((row) => row.textContent)).toEqual([
          expect.stringContaining("board failed: API key rejected"),
        ]);
        expect(screen.getByRole("dialog", { name: "Notifications" })).not.toHaveTextContent(TITLE);
        expect(invoke.mock.calls.filter(([c]) => c === "answer_budget_card")).toHaveLength(1);
        page.unmount();
        await act(async () => {});
      } finally {
        delete desktop.__TAURI_INTERNALS__;
        delete desktop.__TAURI_EVENT_PLUGIN_INTERNALS__;
      }
    });

    it("combining clears that include a plan question restores the other entries and leaves the plan question answered", async () => {
      const desktop = window as unknown as Record<string, unknown>;
      const TITLE = "A bigger Grok plan includes more capacity for this kind of work. Want details?";
      const invoke = vi.fn(async (command: string): Promise<unknown> => {
        if (command === "budget_card") return { title: TITLE, primary: "Details", secondary: "Not now" };
        if (command === "answer_budget_card") return null;
        if (command === "plugin:event|listen") return 1;
        if (command === "plugin:event|unlisten") return null;
        throw new Error(`not mocked: ${command}`);
      });
      desktop.__TAURI_INTERNALS__ = { invoke, transformCallback: (fn: unknown) => fn };
      desktop.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
      try {
        const page = await shown();
        await screen.findByRole("button", { name: "Notifications, 1 new" });
        act(() => {
          ranHandlers[0]({ id: "digest", name: "digest", result: { text: "ok", error: "", stop: "end_turn" } });
          ranHandlers[0](failed("board"));
        });
        await userEvent.click(screen.getByRole("button", { name: "Notifications, 3 new" }));
        const menu = screen.getByRole("dialog", { name: "Notifications" });

        await userEvent.click(within(menu).getByRole("tab", { name: "Needs attention" }));
        await userEvent.click(within(menu).getByRole("button", { name: "Clear these" }));

        await userEvent.click(within(menu).getByRole("tab", { name: "All" }));
        await userEvent.click(within(menu).getByRole("button", { name: "Clear all" }));
        expect(invoke).toHaveBeenCalledWith("answer_budget_card", { key: "nudge", primary: false }, undefined);

        await userEvent.keyboard("{Escape}");
        await userEvent.click(within(toasts()!).getByRole("button", { name: "Undo" }));

        await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
        const rows = within(screen.getByRole("dialog", { name: "Notifications" })).getAllByRole("listitem");
        expect(rows.map((row) => row.textContent)).toEqual([
          expect.stringContaining("board failed: API key rejected"),
          expect.stringContaining("digest finished: ok"),
        ]);
        expect(screen.getByRole("dialog", { name: "Notifications" })).not.toHaveTextContent(TITLE);
        expect(invoke.mock.calls.filter(([c]) => c === "answer_budget_card")).toHaveLength(1);
        page.unmount();
        await act(async () => {});
      } finally {
        delete desktop.__TAURI_INTERNALS__;
        delete desktop.__TAURI_EVENT_PLUGIN_INTERNALS__;
      }
    });

    it.each(["toast", "bell"])("using an entry's button from the %s reads that entry only", async (from) => {
      const first = await shown();
      act(() => ranHandlers[0](failed("board")));
      act(() => ranHandlers[0](failed("mail")));
      if (from === "bell") await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
      const list = from === "bell" ? screen.getByRole("dialog", { name: "Notifications" }) : toasts()!;
      const mail = within(list).getAllByRole("listitem").find((item) => item.textContent?.includes("mail failed"))!;
      await userEvent.click(within(mail).getByRole("button", { name: "Find the cause" }));
      expect(screen.getByRole("button", { name: from === "bell" ? "Notifications" : "Notifications, 1 new" })).toBeVisible();
      first.unmount();

      await shown();
      await userEvent.click(screen.getByRole("button", { name: /^Notifications/ }));
      const rows = within(screen.getByRole("dialog", { name: "Notifications" })).getAllByRole("listitem");
      expect(rows.map((row) => row.classList.contains("unread"))).toEqual([false, true]);
    });

    it("a paired browser keeps no notices in its storage", async () => {
      api.getCapabilities.mockResolvedValue({ ...DESKTOP, remote: true });
      ranHandlers.length = 0;
      render(<App />);
      await waitFor(() => expect(ranHandlers.length).toBe(1));
      act(() => ranHandlers[0](failed("board")));
      expect(await screen.findByRole("button", { name: /^Notifications, 1 new/ })).toBeVisible();
      expect(localStorage.getItem(NOTICES_STORAGE_KEY)).toBeNull();
    });

    it("an update dismissed with × stays away after a restart, until a newer one is found", async () => {
      const first = await shown();
      act(() => updateHandlers[0](update));
      await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
      await userEvent.click(screen.getByRole("button", { name: `Dismiss: Version ${update.available} is ready to install.` }));
      first.unmount();

      await shown();
      act(() => updateHandlers.at(-1)!(update));
      expect(screen.getByRole("button", { name: "Notifications" })).toBeVisible();
      act(() => updateHandlers.at(-1)!({ ...update, available: "1.0.2" }));
      await userEvent.click(screen.getByRole("button", { name: "Notifications, 1 new" }));
      expect(screen.getByRole("dialog", { name: "Notifications" })).toHaveTextContent("Version 1.0.2 is ready to install.");
    });

    it("seen, read and dismissed entries are still so after a restart", async () => {
      const first = await shown();
      for (const name of ["one", "two", "three"]) act(() => ranHandlers[0](failed(name)));
      await userEvent.click(screen.getByRole("button", { name: "Notifications, 3 new" }));
      const menu = screen.getByRole("dialog", { name: "Notifications" });
      await userEvent.click(within(menu).getByRole("button", { name: /^Dismiss: three failed/ }));
      await userEvent.click(within(menu).getByRole("button", { name: /^Mark read: two failed/ }));
      first.unmount();

      await shown();
      await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
      const back = within(screen.getByRole("dialog", { name: "Notifications" })).getAllByRole("listitem");
      expect(back.map((item) => [/(one|two) failed/.exec(item.textContent ?? "")?.[1], item.classList.contains("unread")])).toEqual([
        ["two", false],
        ["one", true],
      ]);
    });

    it("the unread number and the entries survive a reload", async () => {
      const first = await shown();
      act(() => ranHandlers[0]({ id: "digest", name: "digest", result: { text: "3 new posts.", error: "", stop: "end_turn" } }));
      act(() => ranHandlers[0](failed("board")));
      expect(screen.getByRole("button", { name: "Notifications, 2 new" })).toBeVisible();
      first.unmount();

      await shown();
      expect(toasts()).toBeNull();
      await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
      const menu = screen.getByRole("dialog", { name: "Notifications" });
      expect(within(menu).getAllByRole("listitem").map((item) => item.className)).toEqual([
        "notice-item error unread",
        "notice-item success unread",
      ]);
      expect(menu).toHaveTextContent("board failed");
      expect(menu).toHaveTextContent("3 new posts.");
    });

    it("a reload does not list the same Workboard tidy twice", async () => {
      const tidied = { columns: [], archived: [], stamp: 1, swept: { text: "Archived 2 finished cards", ids: ["a", "b"], at: 7 } };
      api.getWorkboard.mockResolvedValueOnce(tidied as never);
      const first = await shown();
      await screen.findByRole("button", { name: "Notifications, 1 new" });
      first.unmount();

      api.getWorkboard.mockClear().mockResolvedValueOnce(tidied as never);
      await shown();
      await waitFor(() => expect(api.getWorkboard).toHaveBeenCalled());
      await userEvent.click(await screen.findByRole("button", { name: "Notifications, 1 new" }));
      const menu = screen.getByRole("dialog", { name: "Notifications" });
      expect(within(menu).getAllByRole("listitem")).toHaveLength(1);
      expect(menu).toHaveTextContent(/Archived 2 finished cards(?! \(x)/);
    });

    describe("in the desktop shell", () => {
      const desktop = window as unknown as Record<string, unknown>;

      beforeEach(() => {
        api.setTrayUnread.mockClear();
        desktop.__TAURI_INTERNALS__ = {
          invoke: async (command: string) => {
            if (command === "plugin:event|listen") return 1;
            if (command === "plugin:event|unlisten") return null;
            if (command.startsWith("creative_moments")) return { enabled: false, cloud: false, answered: true, cloudImageCents: 2 };
            throw new Error(`not mocked: ${command}`);
          },
          transformCallback: (fn: unknown) => fn,
        };
        desktop.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
        return () => {
          delete desktop.__TAURI_INTERNALS__;
          delete desktop.__TAURI_EVENT_PLUGIN_INTERNALS__;
        };
      });

      it("tells the tray the bell's number, and again when it changes", async () => {
        await shown();
        await waitFor(() => expect(api.setTrayUnread.mock.calls).toEqual([[0]]));
        act(() => ranHandlers[0](failed("board")));
        act(() => updateHandlers[0](update));
        await userEvent.click(screen.getByRole("button", { name: "Notifications, 2 new" }));
        expect(api.setTrayUnread.mock.calls).toEqual([[0], [1], [2], [0]]);
      });

      it("a skill install toasts its result and leaves the bell and the tray number alone", async () => {
        await shown();
        await waitFor(() => expect(skillOffers.length).toBe(1));
        act(() =>
          skillOffers[0]({
            identifier: "tidy-desk",
            name: "Tidy Desk",
            source: "example.com/tidy-desk",
            destination: "/home/user/.nyx/skills/tidy-desk",
            description: "",
            skills: [],
          }),
        );
        await userEvent.click(
          within(await screen.findByRole("alertdialog", { name: "Install “Tidy Desk”?" })).getByRole("button", { name: /^Install/ }),
        );
        expect(await within(toasts()!).findByText("Installed Tidy Desk.")).toBeVisible();
        expect(api.confirmSkillInstall.mock.calls).toEqual([["tidy-desk"]]);
        expect(api.setTrayUnread.mock.calls).toEqual([[0]]);
        await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
        expect(screen.getByRole("dialog", { name: "Notifications" })).toHaveTextContent("Nothing new.");
      });
    });

    it("a remote alert is for a paired browser; the desktop window ignores it", async () => {
      api.getCapabilities.mockResolvedValue(DESKTOP);
      remoteHandlers.length = 0;
      ranHandlers.length = 0;
      render(<App />);
      await waitFor(() => expect(ranHandlers.length).toBe(1));
      for (const handler of remoteHandlers) {
        act(() => handler({ id: "sched:job-1:1", kind: "run_error", title: "Nightly backup", body: "disk is full" }));
      }
      expect(screen.queryByText("disk is full")).toBeNull();
      expect(screen.getByRole("button", { name: "Notifications" })).toBeVisible();
    });
  });

  it("a Workboard tidy waits in the bell with Undo; pressing it undoes once and only toasts the result", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    api.getWorkboard.mockResolvedValueOnce({
      columns: [],
      archived: [],
      stamp: 1,
      swept: { text: "Archived 2 finished cards", ids: ["a", "b"], at: 7 },
    } as never);
    render(<App />);
    await userEvent.click(await screen.findByRole("button", { name: "Notifications, 1 new" }));
    expect(screen.queryByRole("list", { name: "Recent notifications" })).toBeNull();
    const menu = screen.getByRole("dialog", { name: "Notifications" });
    expect(menu).toHaveTextContent("Archived 2 finished cards");
    await userEvent.click(within(menu).getByRole("button", { name: "Undo" }));
    expect(api.workboardSweepUndo).toHaveBeenCalledTimes(1);

    const toasts = await screen.findByRole("list", { name: "Recent notifications" });
    expect(within(toasts).getByRole("status")).toHaveTextContent("Put the archived cards back in Todo.");
    await userEvent.click(screen.getByRole("button", { name: "Notifications" }));
    const after = screen.getByRole("dialog", { name: "Notifications" });
    expect(within(after).getAllByRole("listitem")).toHaveLength(1);
    expect(after).toHaveTextContent("Archived 2 finished cards");
    expect(within(after).queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("a running reply shows in Activity as running, with no queued rows", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    chatHandlers.length = 0;
    render(<App />);
    await waitFor(() => expect(chatHandlers.length).toBeGreaterThan(0));
    act(() => {
      for (const h of chatHandlers) h({ conversationId: "shell-c1", event: { kind: "tool", title: "Reading notes.md", status: "in_progress" } });
    });
    const dock = screen.getByRole("complementary", { name: "Activity" });
    const toggle = within(dock).getByRole("button", { name: "Activity, 1 running" });
    await userEvent.click(toggle);
    expect(within(dock).getAllByRole("listitem")).toHaveLength(1);
    expect(dock).not.toHaveTextContent(/queued|Next up|in line/i);
  });

  it("catches a render throw in a tab and offers Reload without unmounting the shell", async () => {
    api.getCapabilities.mockResolvedValue(DESKTOP);
    memoryThrows.current = true;
    reloadUiMock.reloadUi.mockClear();
    const errSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      render(<App />);
      await openPage("Personal");
      const alert = await screen.findByRole("alert");
      expect(alert).toHaveTextContent("This page hit a snag. Try again to reload just this page.");
      expect(screen.getByRole("navigation", { name: "Views" })).toBeVisible();
      await userEvent.click(within(alert).getByRole("button", { name: "Reload everything" }));
      expect(reloadUiMock.reloadUi).toHaveBeenCalledTimes(1);
    } finally {
      memoryThrows.current = false;
      errSpy.mockRestore();
    }
  });

  it("hides Settings: Code in the command palette until Attach project in Chat has been used", async () => {
    api.getCapabilities.mockResolvedValue({ ...DESKTOP, code: true });
    render(<App />);
    await screen.findByRole("navigation", { name: "Views" });

    await userEvent.keyboard("{Control>}k{/Control}");
    let paletteDialog = await screen.findByRole("dialog", { name: "Command palette" });
    expect(within(paletteDialog).queryByRole("option", { name: "Settings: Code" })).toBeNull();
    expect(within(paletteDialog).queryByRole("option", { name: "Code in a project" })).toBeNull();
    await userEvent.keyboard("{Escape}");

    await userEvent.keyboard("{Control>}k{/Control}");
    paletteDialog = await screen.findByRole("dialog", { name: "Command palette" });
    await userEvent.click(within(paletteDialog).getByRole("option", { name: "Attach project in Chat" }));
    expect(view("Chat")).toHaveAttribute("aria-current", "page");

    await userEvent.keyboard("{Control>}k{/Control}");
    paletteDialog = await screen.findByRole("dialog", { name: "Command palette" });
    expect(within(paletteDialog).getByRole("option", { name: "Settings: Code" })).toBeInTheDocument();
  });
});



