import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Capabilities, ChatEnvelope, ChatRow, Transcript, HomePage, MemoryNotes, QuickChip, PulsePage, SavedFind, Settings } from "./api";

// The real Chat, Settings and Memory pages in the real App: what a page keeps
// while another one shows.
const api = vi.hoisted(() => ({
  CORE_ONLY: {
    desktopControl: false,
    pulse: false,
    localAi: false,
    tray: false,
    webAccess: false,
    plugins: false,
  } as Capabilities,
  chatHandlers: [] as ((envelope: ChatEnvelope) => void)[],
  sentTo: [] as string[],
  sentTexts: [] as string[],
  quickChips: vi.fn<(surface: string) => Promise<QuickChip[]>>(),
  getHomeLayout: vi.fn<(id?: string) => Promise<HomePage>>(),
  getCapabilities: vi.fn<() => Promise<Capabilities>>(),
  getSettings: vi.fn<() => Promise<Settings>>(),
  saveDockLayout: vi.fn(() => Promise.resolve({} as Settings)),
  getMemory: vi.fn<() => Promise<MemoryNotes>>(),
  getPulse: vi.fn<() => Promise<PulsePage>>(),
  pulseSaved: vi.fn<() => Promise<SavedFind[]>>(),
  getStartChat: vi.fn<() => Promise<Transcript | null>>(),
  getQueue: vi.fn(async (_id: string) => ({ todos: [], tasks: [] })),
  loadChat: vi.fn<(id: string) => Promise<Transcript>>(),
  listChats: vi.fn(async (): Promise<ChatRow[]> => []),
  searchChats: vi.fn(async (_q: string): Promise<ChatRow[]> => []),
  // False for a plain browser, true for the desktop app's own window.
  shell: false,
}));

vi.mock("./transport", async (original) => ({
  ...(await original<typeof import("./transport")>()),
  inShell: () => api.shell,
}));

vi.mock("./api", async () => {
  const { chatTabApiStubs } = await import("./chatTabApiStubs");
  return {
  ...chatTabApiStubs(),
  // No chat saved from an earlier launch.
  getStartChat: api.getStartChat,
  quickChips: api.quickChips,
  getHomeLayout: api.getHomeLayout,
  chipOutcome: () => Promise.resolve(true),
  loadChat: api.loadChat,
  getQueue: api.getQueue,
  listChats: api.listChats,
  searchChats: api.searchChats,
  slashHits: () => Promise.resolve([]),
  closeChat: () => Promise.resolve(),
  CORE_ONLY: api.CORE_ONLY,
  WEB: { ...api.CORE_ONLY, pulse: true, remote: true },
  getCapabilities: api.getCapabilities,
  getSettings: api.getSettings,
  saveDockLayout: api.saveDockLayout,
  setDockPanels: () => Promise.resolve(settings()),
  getMemory: api.getMemory,
  getPulse: api.getPulse,
  pulseSaved: api.pulseSaved,
  getMemoryFiles: () =>
    Promise.resolve({
      soul: "",
      user: "",
      memory: "",
      soulPath: "/cfg/memory/SOUL.md",
      userPath: "/cfg/memory/USER.md",
      memoryPath: "/cfg/memory/MEMORY.md",
      soulPrev: false,
      userPrev: false,
      memoryPrev: false,
      rawLines: [],
      rawTidyDone: true,
    }),
  onMemoryDocsChanged: () => Promise.resolve(() => {}),
  PERSONAL_ADD_GROUPS: [["about", "About you"]],
  getWorkboard: () => Promise.resolve({ followUp: [], columns: [], archived: [], stamp: 0 }),
  onChatEvent: (handler: (envelope: ChatEnvelope) => void) => {
    api.chatHandlers.push(handler);
    return Promise.resolve(() => {});
  },
  helperQuestions: () => Promise.resolve([]),
  onEventGap: () => Promise.resolve(() => {}),
  // The scheduler has its own tests (App.test.tsx, Automations.test.tsx).
  onRemoteAlert: () => Promise.resolve(() => {}),
  onAutomationRan: () => Promise.resolve(() => {}),
  onUpdateAvailable: () => Promise.resolve(() => {}),
  onLocalEngineEvent: () => Promise.resolve(() => {}),
  onCompanionEvent: () => Promise.resolve(() => {}),
  takeSkillInstallOffer: () => Promise.resolve(null),
  onSkillInstallOffer: () => Promise.resolve(() => {}),
  workboardSweepUndo: () => Promise.resolve({}),
  shareSchedulerClock: () => Promise.resolve(),
  onFileDrop: () => Promise.resolve(() => {}),
  // The turn stays open, so its events keep landing.
  sendChat: (conversationId: string, text: string) => {
    api.sentTo.push(conversationId);
    api.sentTexts.push(text);
    return new Promise<string>(() => {});
  },
};
});
vi.mock("./Automations", () => ({ Automations: () => null, resultLine: () => "" }));

import { App } from "./App";

function settings(over: Partial<Settings> = {}): Settings {
  return {
    closeToTray: true,
    hasApiKey: true,
    workspace: "",
    workspacePath: "/home/user/work",
    approvals: "always",
    desktopControl: false,
    theme: "system",
    version: "3.1.0",
    summonHotkey: false,
    notifications: true,
    dockPanels: false,
    dockLayout: { panes: [{ tabs: ["chat"], active: 0, share: 1000, id: "pane-1" }], focused: 0 },
    ...over,
  };
}

function tab(name: string) {
  return within(screen.getByRole("navigation", { name: "Views" })).getByRole("button", { name });
}

/** Opens a page from the grouped rail. */
async function openPage(name: string) {
  await userEvent.click(tab(name));
}

/** Caps start as WEB (remote) when `shell` is false; the mock then loads
 * CORE_ONLY. Full Settings (category tabs / section menu) only mounts after
 * that — opening Settings too early lands on RemoteSettings with neither.
 * Also warms the lazy Settings chunk so a busy Windows CI worker does not
 * burn the findByRole budget on the dynamic import. */
async function desktopCapsReady() {
  await import("./Settings");
  const views = await screen.findByRole("navigation", { name: "Views" });
  // WEB shows Pulse; CORE_ONLY does not.
  await waitFor(() => {
    expect(within(views).queryByRole("button", { name: "Pulse" })).not.toBeInTheDocument();
  });
}

describe("App pages with dockable panels", () => {
  beforeEach(() => {
    api.chatHandlers.length = 0;
    api.sentTo.length = 0;
    api.sentTexts.length = 0;
    api.quickChips.mockReset().mockResolvedValue([]);
    api.getCapabilities.mockReset().mockResolvedValue(api.CORE_ONLY);
    api.getSettings.mockReset().mockResolvedValue(settings());
    api.saveDockLayout.mockReset().mockResolvedValue(settings());
    api.getMemory.mockReset();
    api.getStartChat.mockReset().mockResolvedValue(null);
    api.shell = false;
  });

  it("off: pages render as they always have, with no dock", async () => {
    api.shell = true;
    const { container } = render(<App />);
    expect(await screen.findByRole("navigation", { name: "Views" })).toBeInTheDocument();
    expect(container.querySelector(".dock")).toBeNull();
  });

  it("on: a saved two-pane layout shows both pages side by side", async () => {
    api.shell = true;
    api.getSettings.mockResolvedValue(
      settings({
        dockPanels: true,
        dockLayout: {
          panes: [
            { id: "left", tabs: ["chat"], active: 0, share: 500 },
            { id: "right", tabs: ["automations"], active: 0, share: 500 },
          ],
          focused: 0,
        },
      }),
    );
    const { container } = render(<App />);
    await waitFor(() => expect(container.querySelectorAll(".dock-pane")).toHaveLength(2));
    await userEvent.click(await within(screen.getByRole("navigation", { name: "Views" })).findByRole("button", { name: "Chat" }));
    // Chat's tab in one pane, Automations' in the other; the pages this
    // window has but the layout had not placed fold into the focused pane.
    expect(screen.getByRole("tab", { name: "Chat" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Automations" })).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("tab", { name: "Skills" })).toBeInTheDocument());
  });

  it("does not re-fire saveDockLayout IPC on unrelated re-renders when layout content is unchanged", async () => {
    api.shell = true;
    api.getSettings.mockResolvedValue(
      settings({
        dockPanels: true,
        dockLayout: {
          panes: [{ id: "pane-1", tabs: ["chat"], active: 0, share: 1000 }],
          focused: 0,
        },
      }),
    );
    const { container } = render(<App />);
    await waitFor(() => expect(container.querySelectorAll(".dock-pane")).toHaveLength(1));
    await waitFor(() => expect(api.saveDockLayout).toHaveBeenCalledTimes(1));

    // Trigger an unrelated Chat event (re-renders App) without changing dock layout.
    await act(async () => {
      for (const handler of api.chatHandlers) {
        handler({ conversationId: "shell-1", event: { kind: "text", text: "ping" } });
      }
    });
    expect(api.saveDockLayout).toHaveBeenCalledTimes(1);
  });
});

describe("App pages", () => {
  beforeEach(() => {
    api.chatHandlers.length = 0;
    api.sentTo.length = 0;
    api.sentTexts.length = 0;
    api.quickChips.mockReset().mockResolvedValue([]);
    api.getCapabilities.mockReset().mockResolvedValue(api.CORE_ONLY);
    api.getSettings.mockReset().mockResolvedValue(settings());
    api.saveDockLayout.mockReset().mockResolvedValue(settings());
    api.getMemory.mockReset();
    api.getStartChat.mockReset().mockResolvedValue(null);
    api.shell = false;
  });

  // The desktop refuses get_start_chat from a browser, so the web app must not
  // ask for it, not even in the render before its capabilities arrive.
  it("tapping a real Home ask chip opens Chat and immediately dispatches the prompt", async () => {
    api.getHomeLayout.mockResolvedValue({
      preset: "performance", xpBar: false, slots: [],
      xp: { level: 1, title: "Rookie", xp: 0, nextLevelXp: 100, frac: 0, today: 0,
        week: { days: [false, false, false, false, false, false, false], today: 0, active: 0, target: 3, inARow: 0, played: 0, freezes: 0 } },
      glance: { memories: 0, proposed: 0, connectors: 0, connected: 0, failing: 0 },
    });
    api.quickChips.mockImplementation(async (surface) => surface === "home" ? [
      { id: "home-ask", label: "Plan my day", value: "Help me plan my day", action: "ask", primary: true, hint: "" },
    ] : []);
    render(<App />);
    await screen.findByRole("navigation", { name: "Views" });
    await openPage("Home");
    await userEvent.click(await screen.findByRole("button", { name: "Plan my day" }));
    await waitFor(() => expect(api.sentTexts).toEqual(["Help me plan my day"]));
    expect(tab("Chat")).toHaveAttribute("aria-current", "page");
    expect(screen.getByLabelText("Message")).toHaveValue("");
    expect(api.sentTo).toHaveLength(1);
  });

  it("Saved Discuss opens Chat with an editable draft and sends only on Send", async () => {
    api.getCapabilities.mockResolvedValue({ ...api.CORE_ONLY, pulse: true, remote: true });
    api.getPulse.mockResolvedValue({ feed: [], today: 0, note: "", ideas: [] });
    const find: SavedFind = {
      title: "Saved independent find", url: "https://example.com/saved", sourceName: "Example",
      summary: "The original summary", because: null, savedMs: 100,
    };
    api.pulseSaved.mockResolvedValue([find]);
    render(<App />);
    await screen.findByRole("navigation", { name: "Views" });
    await openPage("Pulse");
    await userEvent.click(await screen.findByRole("button", { name: "Saved", pressed: false }));
    const card = await screen.findByRole("listitem", { name: find.title });
    await userEvent.click(within(card).getByRole("button", { name: "Discuss" }));
    const message = await screen.findByLabelText("Message");
    await waitFor(() => expect(message).toHaveValue(
      "Let's talk about this saved Pulse find.\n\n**Saved independent find**\n\nThe original summary\n\nSource: https://example.com/saved",
    ));
    expect(tab("Chat")).toHaveAttribute("aria-current", "page");
    expect(api.sentTo).toHaveLength(0);
    await userEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(api.sentTo).toHaveLength(1));
  });

  it("a browser never asks the desktop for the last chat", async () => {
    api.getCapabilities.mockResolvedValue({ ...api.CORE_ONLY, pulse: true, remote: true });
    render(<App />);
    await waitFor(() => expect(api.getCapabilities).toHaveBeenCalledTimes(1));
    expect(await screen.findByRole("navigation", { name: "Views" })).toBeInTheDocument();
    await act(() => new Promise<void>((done) => setTimeout(done, 0)));
    expect(api.getStartChat).toHaveBeenCalledTimes(0);
  });

  it("the desktop app asks for the last chat once", async () => {
    api.shell = true;
    render(<App />);
    expect(await screen.findByRole("navigation", { name: "Views" })).toBeInTheDocument();
    await waitFor(() => expect(api.getStartChat).toHaveBeenCalledTimes(1));
    await act(() => new Promise<void>((done) => setTimeout(done, 0)));
    expect(api.getStartChat).toHaveBeenCalledTimes(1);
  });

  it("Settings keeps an unsaved edit after Chat, and an untouched field takes the fresh value", async () => {
    render(<App />);
    await desktopCapsReady();
    await userEvent.click(tab("Settings"));
    const tabs = await screen.findByRole("navigation", { name: "Settings categories" });
    await userEvent.click(within(tabs).getByRole("button", { name: "AI & chat" }));
    const nav = screen.getByRole("navigation", { name: "Settings sections" });
    await userEvent.click(within(nav).getByRole("button", { name: "Defaults" }));
    const folder = await screen.findByLabelText("Work folder");
    await userEvent.clear(folder);
    await userEvent.type(folder, "/home/user/kept");

    // Chat's approvals chips saved "always" meanwhile.
    api.getSettings.mockResolvedValue(settings({ approvals: "always" }));
    await userEvent.click(tab("Chat"));
    expect(screen.getByLabelText("Work folder")).not.toBeVisible();
    await userEvent.click(tab("Settings"));

    await waitFor(() => expect(screen.getByRole("combobox", { name: "When the AI wants to change things" })).toHaveValue("always"));
    expect(screen.getByLabelText("Work folder")).toHaveValue("/home/user/kept");
    expect(screen.getByLabelText("Work folder")).toBeVisible();
  });

  it("Settings opens again on the section that was open", async () => {
    render(<App />);
    await desktopCapsReady();
    await userEvent.click(tab("Settings"));
    const tabs = await screen.findByRole("navigation", { name: "Settings categories" });
    await userEvent.click(within(tabs).getByRole("button", { name: "Account" }));
    await userEvent.click(tab("Chat"));
    await userEvent.click(tab("Settings"));
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Account");
    expect(within(tabs).getByRole("button", { name: "Account" })).toHaveAttribute("aria-pressed", "true");
    const nav = screen.getByRole("navigation", { name: "Settings sections" });
    expect(within(nav).getByRole("button", { name: "Account" })).toHaveAttribute("aria-pressed", "true");
    // The way out names the screen it goes back to.
    await userEvent.click(screen.getByRole("button", { name: "Back to Chat" }));
    expect(tab("Chat")).toHaveAttribute("aria-current", "page");
  });

  it("a reply that streams in while Settings shows is in the chat log", async () => {
    render(<App />);
    await desktopCapsReady();
    await userEvent.click(tab("Chat"));
    await userEvent.type(screen.getByLabelText("Message"), "hello{Enter}");
    await waitFor(() => expect(api.sentTo).toHaveLength(1));
    await userEvent.click(tab("Settings"));
    expect(await screen.findByRole("navigation", { name: "Settings sections" })).toBeVisible();

    act(() => {
      for (const handler of api.chatHandlers) {
        handler({ conversationId: api.sentTo[0], event: { kind: "text", text: "Hi while away" } });
      }
    });
    await userEvent.click(tab("Chat"));
    expect(within(screen.getByRole("log")).getByText("Hi while away")).toBeVisible();
  });

  it("Memory keeps an unsaved note edit and reloads the rest when it shows again", async () => {
    const notes: MemoryNotes = {
      global: "I like short answers\n",
      workspace: "the build needs node 22\n",
      globalPath: "/cfg/memory/MEMORY.md",
      workspacePath: "/ws/MEMORY.md",
      amr: false,
      writesOn: true,
      rows: [],
      cleanup: null,
    };
    api.getMemory.mockResolvedValue(notes);
    render(<App />);
    await openPage("Personal");
    const project = await screen.findByLabelText("Project notes");
    await userEvent.type(project, "half typed");

    api.getMemory.mockResolvedValue({ ...notes, global: "I like long answers\n" });
    await userEvent.click(tab("Chat"));
    await openPage("Personal");

    await waitFor(() => expect(screen.getByLabelText("Global notes")).toHaveValue("I like long answers\n"));
    expect(screen.getByLabelText("Project notes")).toHaveValue("the build needs node 22\nhalf typed");
    expect(api.getMemory).toHaveBeenCalledTimes(2);
  });
});

describe("App and the open chat", () => {
  const MAIN: Transcript = { id: "shell-main", title: "Main", earlier: 0, lines: [{ role: "user", text: "hello main" }] };
  const TRIP: Transcript = { id: "shell-trip", title: "Trip budget", earlier: 0, lines: [{ role: "user", text: "plan the trip" }] };
  const ROW: ChatRow = { id: TRIP.id, title: TRIP.title, created: 1, updated: 2 };
  const HOME: HomePage = {
    preset: "performance", xpBar: false, slots: [],
    xp: { level: 1, title: "Rookie", xp: 0, nextLevelXp: 100, frac: 0, today: 0,
      week: { days: [false, false, false, false, false, false, false], today: 0, active: 0, target: 3, inARow: 0, played: 0, freezes: 0 } },
    glance: { memories: 0, proposed: 0, connectors: 0, connected: 0, failing: 0 },
  };

  async function openRunningNow() {
    const nav = await screen.findByRole("navigation", { name: "Views" });
    if (!within(nav).queryByRole("button", { name: "Running now" })) {
      await userEvent.click(within(nav).getByRole("button", { name: "More" }));
    }
    await userEvent.click(await within(nav).findByRole("button", { name: "Running now" }));
    return screen.findByRole("region", { name: "Running now" });
  }

  async function openTripFromPalette() {
    await userEvent.keyboard("{Control>}k{/Control}");
    const dialog = await screen.findByRole("dialog", { name: "Command palette" });
    expect(await within(dialog).findByRole("option", { name: "Chat: Trip budget" })).toBeInTheDocument();
    await userEvent.keyboard("trip");
    await waitFor(() => expect(api.searchChats).toHaveBeenCalledWith("trip"));
    await waitFor(() =>
      expect(within(dialog).getByRole("option", { name: "Chat: Trip budget" })).toHaveAttribute("aria-selected", "true"),
    );
    await userEvent.keyboard("{Enter}");
  }

  beforeEach(() => {
    localStorage.clear();
    api.chatHandlers.length = 0;
    api.quickChips.mockReset().mockResolvedValue([]);
    api.getCapabilities.mockReset().mockResolvedValue(api.CORE_ONLY);
    api.getSettings.mockReset().mockResolvedValue(settings());
    api.getHomeLayout.mockReset().mockResolvedValue(HOME);
    api.getStartChat.mockReset().mockResolvedValue(MAIN);
    api.getQueue.mockClear();
    api.loadChat.mockReset().mockResolvedValue(TRIP);
    api.listChats.mockReset().mockResolvedValue([ROW]);
    api.searchChats.mockReset().mockResolvedValue([ROW]);
    api.shell = true;
  });

  it("Running now reads the open chat from launch, whatever chat spoke last", async () => {
    await import("./Agents");
    render(<App />);
    await screen.findByText("hello main");
    const page = await openRunningNow();
    expect(within(page).getByRole("button", { name: "Open chat" })).toBeEnabled();
    await waitFor(() => expect(api.getQueue).toHaveBeenCalledWith("shell-main"));
    act(() => {
      for (const handler of api.chatHandlers) {
        handler({ conversationId: "shell-elsewhere", event: { kind: "text", text: "ping" } });
      }
    });
    await act(() => new Promise<void>((done) => setTimeout(done, 20)));
    expect(api.getQueue).not.toHaveBeenCalledWith("shell-elsewhere");
  });

  it("the palette finds a saved chat and opens it, and Home follows that chat", async () => {
    await import("./Palette");
    render(<App />);
    await screen.findByText("hello main");
    await waitFor(() => expect(api.getHomeLayout).toHaveBeenCalled());
    expect(api.getHomeLayout.mock.calls.every(([id]) => id === undefined)).toBe(true);
    await openTripFromPalette();
    await waitFor(() => expect(api.loadChat.mock.calls[0]?.[0]).toBe("shell-trip"));
    expect(await screen.findByText("plan the trip")).toBeVisible();
    await openPage("Home");
    await waitFor(() => expect(api.getHomeLayout).toHaveBeenLastCalledWith("shell-trip"));
  });
});
