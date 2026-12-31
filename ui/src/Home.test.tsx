import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { HomePage, HomeSlot, HomeTile, PulseAct, PulsePage, QuickChip, TileRow, TileView, Xp } from "./api";

const api = vi.hoisted(() => ({
  getHome: vi.fn<(conversationId?: string) => Promise<HomePage>>(),
  getHomeLayout: vi.fn<(conversationId?: string) => Promise<HomePage>>(),
  getHomeSlot: vi.fn<(module: string, conversationId?: string, reroll?: boolean) => Promise<HomeTile>>(),
  uiReady: vi.fn<(mark?: string, uiMs?: number) => Promise<void>>(),
  pulseAct: vi.fn<(id: string, act: PulseAct) => Promise<PulsePage>>(),
  quickChips: vi.fn<(surface: string) => Promise<QuickChip[]>>(),
  chipOutcome: vi.fn<(surface: string, id: string, picked: boolean) => Promise<boolean>>(),
  settleHiddenChip: vi.fn<(surface: string, id: string, answer: string) => Promise<boolean>>(),
  libraryPlay: vi.fn<(appId: number) => Promise<string>>(),
  libraryCover: vi.fn<(appId: number, shape: string) => Promise<string | null>>(),
  homeOpenClip: vi.fn<(index: number) => Promise<void>>(),
  homePcDetails: vi.fn<() => Promise<TileRow[] | null>>(),
  libraryFriends: vi.fn<() => Promise<void>>(),
  librarySteamSettings: vi.fn<() => Promise<void>>(),
  homeRunPlaybook: vi.fn<(id: string) => Promise<{ prompt: string }>>(),
  homeTurnOn: vi.fn<(feature: string) => Promise<void>>(),
  homeSetup: vi.fn<(module: string, undo: boolean) => Promise<string>>(),
  homeSetupSteps: vi.fn<(module: string) => Promise<string>>(),
  homeCatalog: vi.fn(),
  setHomeLayout: vi.fn(),
  openUrl: vi.fn<(url: string) => Promise<void>>(),
  companionNote: vi.fn<(appId: number) => Promise<{ game: string; note: string }>>(),
  companionSetNote: vi.fn<(appId: number, text: string) => Promise<string>>(),
}));

vi.mock("./api", () => api);

const pairingApi = vi.hoisted(() => ({
  getChannelPairingRequests: vi.fn(async () => [] as Array<{
    id: string;
    channel: "telegram" | "discord" | "slack";
    channelName: string;
    label: string;
    expiresMs: number;
    notified: boolean;
  }>),
  markChannelPairingNotified: vi.fn(async () => null),
  approveChannelPairing: vi.fn(),
  ignoreChannelPairing: vi.fn(),
}));
vi.mock("./channelsApi", async () => {
  const actual = await vi.importActual<typeof import("./channelsApi")>("./channelsApi");
  return { ...actual, ...pairingApi };
});
const transportMock = vi.hoisted(() => ({
  inShell: vi.fn(() => true),
  subscribe: vi.fn(async () => () => {}),
}));
vi.mock("./transport", async () => {
  const actual = await vi.importActual<typeof import("./transport")>("./transport");
  return { ...actual, inShell: () => transportMock.inShell(), subscribe: transportMock.subscribe };
});

import { Home, SETUP_COPIED, pollSecs, runAction, staleLabel } from "./Home";
import {
  clearHomeSnapshotCache,
  writeCachedHomeCenter,
  writeCachedHomePage,
} from "./features/home-center/snapshot";
import { grouped } from "./xp";
import { resetPendingPairsForTest } from "./features/channel-pairing/pairingStore";
import homeTilesCss from "./features/home-tiles/home-tiles-visuals.css?raw";

const XP: Xp = {
  level: 3,
  title: "Rookie",
  xp: 1240,
  nextLevelXp: 1500,
  frac: 0.48,
  today: 110,
  week: {
    days: [false, true, false, false, true, false, true],
    today: 6,
    active: 3,
    target: 4,
    inARow: 5,
    played: 7,
    freezes: 2,
  },
};

function view(over: Partial<TileView>): TileView {
  return {
    state: "ready",
    tag: null,
    text: { big: "", caption: "", detail: null, tone: "normal" },
    rows: [],
    progress: null,
    buttons: [],
    tap: null,
    updatedMs: 1,
    ...over,
  };
}

const PC: TileView = view({
  text: { big: "RTX 4070", caption: "12 GB VRAM · 32 GB RAM", detail: null, tone: "normal" },
  rows: ["GPU driver", "Memory", "Free for models", "Fan", "Extra"].map((label) => ({
    label,
    value: `${label} value`,
    tone: label === "Free for models" ? "warn" : "normal",
    tap: null,
  })),
  buttons: [
    { label: "Tune-up", action: { kind: "ask", ask: "Check this PC and suggest a tune-up." }, primary: true },
    { label: "Details", action: { kind: "details", module: "pc_loadout" }, primary: false },
  ],
  tap: { kind: "details", module: "pc_loadout" },
});

const SQUAD: TileView = view({
  state: "empty",
  text: { big: "—", caption: "Friends online show here once Steam friends are linked", detail: null, tone: "quiet" },
  buttons: [{ label: "Find a duo", action: { kind: "ask", ask: "Find a duo tonight" }, primary: true }],
  tap: { kind: "ask", ask: "Find a duo tonight" },
});

function slot(over: Partial<HomeSlot> & Pick<HomeSlot, "slot" | "module" | "name" | "tile">): HomeSlot {
  return { size: "small", purpose: "", refreshSecs: null, ...over };
}

/** The Mission Control layout with every tile the shell fills, and two it doesn't. */
const PAGE: HomePage = {
  preset: "mission_control",
  xpBar: true,
  xp: XP,
  glance: { memories: 12, proposed: 2, connectors: 3, connected: 2, failing: 1 },
  slots: [
    slot({
      slot: "large",
      size: "large",
      module: "objectives",
      name: "Objectives",
      tile: {
        kind: "objectives",
        xp: XP,
        today: [
          { id: "1", title: "Read the logs", detail: "Done", done: true },
          { id: "3", title: "Restart the service", detail: "0 / 1", done: false },
        ],
      },
    }),
    slot({
      slot: "medium-1",
      size: "medium",
      module: "pc_loadout",
      name: "PC Rig",
      purpose: "Health at a glance: score, temps, storage, RAM, startup apps",
      tile: { kind: "view", view: PC },
    }),
    slot({
      slot: "medium-2",
      size: "medium",
      module: "recent_chats",
      name: "Recent Chats",
      tile: {
        kind: "recentChats",
        chats: [
          { id: "shell-a", title: "Trip plan", updated: 2 },
          { id: "shell-b", title: "", updated: 1 },
        ],
      },
    }),
    slot({
      slot: "small-1",
      module: "automations",
      name: "Automations",
      tile: {
        kind: "automations",
        active: 2,
        next: [{ id: "a1", name: "Morning brief", summary: "daily at 08:00 · next today 8:00 AM" }],
      },
    }),
    slot({
      slot: "small-2",
      module: "pulse",
      name: "Pulse · For You",
      tile: {
        kind: "pulse",
        post: { id: "p1", title: "New GPU driver", summary: "", ago: "2h ago" },
        idea: {
          id: "i1",
          title: "I can tidy your downloads",
          action: "tidy my downloads folder",
          skill: false,
        },
      },
    }),
    slot({
      slot: "small-3",
      module: "up_next",
      name: "Up Next",
      tile: { kind: "upNext", games: [{ appId: 10, name: "Portal 2" }] },
    }),
    slot({ slot: "small-4", module: "squad", name: "Squad", tile: { kind: "view", view: SQUAD } }),
  ],
};

function routes() {
  return { onOpen: vi.fn(), onOpenChat: vi.fn(), onAsk: vi.fn(), onAskNow: vi.fn(), onResumeRun: vi.fn(), onSettings: vi.fn() };
}

const tile = (name: string) => screen.getByRole("gridcell", { name });

describe("Home", () => {
  beforeEach(() => {
    clearHomeSnapshotCache();
    // Default off so remote openExternal still uses window.open in this file.
    transportMock.inShell.mockReset().mockReturnValue(false);
    transportMock.subscribe.mockReset().mockImplementation(async () => () => {});
    pairingApi.getChannelPairingRequests.mockReset().mockResolvedValue([]);
    pairingApi.markChannelPairingNotified.mockReset().mockResolvedValue(null);
    let lastPage: HomePage | null = null;
    api.getHome.mockReset();
    api.getHomeLayout.mockReset().mockImplementation(async (conversationId?: string) => {
      const p = await api.getHome(conversationId);
      lastPage = p;
      return p;
    });
    api.getHomeSlot.mockReset().mockImplementation(async (module: string) => {
      const slotMatch = lastPage?.slots.find((s) => s.module === module);
      if (!slotMatch) throw new Error(`missing slot ${module}`);
      return slotMatch.tile;
    });
    api.uiReady.mockReset().mockResolvedValue();
    api.pulseAct.mockReset().mockResolvedValue({} as PulsePage);
    api.quickChips.mockReset().mockResolvedValue([]);
    api.chipOutcome.mockReset().mockResolvedValue(true);
    api.settleHiddenChip.mockReset().mockResolvedValue(true);
    api.libraryPlay.mockReset().mockResolvedValue("Starting");
    api.libraryCover.mockReset().mockResolvedValue(null);
    api.homeOpenClip.mockReset().mockResolvedValue();
    api.libraryFriends.mockReset().mockResolvedValue();
    api.librarySteamSettings.mockReset().mockResolvedValue();
    api.homeRunPlaybook.mockReset().mockResolvedValue({ prompt: "Work on this workboard card: Linux repair" });
    api.homeTurnOn.mockReset().mockResolvedValue();
    api.homeSetup.mockReset().mockResolvedValue("Frame Rate is set up and counting frames.");
    api.homeSetupSteps.mockReset().mockResolvedValue("sudo setcap cap_perfmon+ep /usr/local/lib/loadout/fps-probe");
    api.openUrl.mockReset().mockResolvedValue();
    resetPendingPairsForTest();
    pairingApi.getChannelPairingRequests.mockReset().mockResolvedValue([]);
  });

  it("renders the layout's tiles in order from the fixture", async () => {
    api.getHome.mockResolvedValue(PAGE);
    render(<Home {...routes()} conversationId="shell-m" remote={false} />);
    const grid = await screen.findByRole("grid", { name: "Tiles" });
    expect(api.getHome).toHaveBeenCalledWith("shell-m");
    const names = within(grid)
      .getAllByRole("heading")
      .map((h) => h.textContent);
    expect(names).toEqual(["Objectives", "PC Rig", "Recent Chats", "Automations", "Pulse · For You", "Up Next", "Squad"]);
    expect(tile("Objectives")).toHaveClass("home-tile", "large");
    // The amber-washed objective surface follows the module, not the large slot.
    expect(tile("Objectives")).toHaveClass("objective-tile");
    expect(tile("PC Rig")).not.toHaveClass("objective-tile");
    expect(tile("Recent Chats")).toHaveClass("medium");
    expect(tile("Automations")).toHaveClass("small");

    const objectives = tile("Objectives");
    expect(objectives).toHaveTextContent("1 / 2");
    expect(objectives).toHaveTextContent("Today");
    expect(within(objectives).getByText("Read the logs")).toHaveClass("done");
    expect(within(objectives).getByText("Restart the service")).not.toHaveClass("done");
    expect(within(objectives).getByText("· 0 / 1")).toBeInTheDocument();
    expect(objectives).toHaveTextContent("Lvl 3 · Rookie");
    expect(objectives).toHaveTextContent("1,240 XP");

    expect(within(tile("Recent Chats")).getByRole("button", { name: "Untitled chat" })).toBeInTheDocument();
    expect(tile("Automations")).toHaveTextContent("2 on");
    expect(within(tile("Automations")).getByRole("button", { name: "Morning brief daily at 08:00 · next today 8:00 AM" })).toBeInTheDocument();
    expect(tile("Pulse · For You")).toHaveTextContent("New GPU driver2h ago");
    expect(tile("Up Next")).toHaveTextContent("Portal 2");

    // The page's XP bar and the glance row.
    const bar = screen.getAllByRole("progressbar", { name: "Level 3" })[0];
    expect(bar).toHaveAttribute("aria-valuenow", "48");
    expect(screen.getByText("1,240 / 1,500 XP")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Memory · 12 (2 to review)" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Connectors · 2 / 3 connected · 1 failing" })).toBeInTheDocument();
    expect(screen.getByText(/Mission Control layout\./)).toBeInTheDocument();
  });

  it("draws every other module from the shared tile model, cut to its size", async () => {
    api.getHome.mockResolvedValue(PAGE);
    const go = routes();
    render(<Home {...go} remote={false} />);
    const pc = await screen.findByRole("gridcell", { name: "PC Rig" });
    expect(pc).not.toHaveClass("away");
    expect(pc).toHaveTextContent("RTX 4070");
    expect(pc).toHaveTextContent("12 GB VRAM · 32 GB RAM");
    // Medium holds four rows; the fifth waits for a Large slot.
    expect(within(pc).getAllByRole("listitem")).toHaveLength(4);
    expect(pc).not.toHaveTextContent("Extra");
    expect(within(pc).getByText("Free for models value")).toHaveClass("tone-warn");
    await userEvent.click(within(pc).getByRole("button", { name: "Tune-up" }));
    expect(go.onAskNow).toHaveBeenLastCalledWith("Check this PC and suggest a tune-up.");
    // A Small empty tile says what it will show and offers its primary action.
    const squad = tile("Squad");
    expect(squad).toHaveTextContent("Friends online show here");
    await userEvent.click(within(squad).getByRole("button", { name: "Find a duo" }));
    expect(go.onAskNow).toHaveBeenLastCalledWith("Find a duo tonight");
    expect(screen.queryByText(/cabin\b(?! to change)/)).toBeNull();
  });

  it("PC Rig → Details opens This PC from the hardware read, and Esc closes it", async () => {
    api.getHome.mockResolvedValue(PAGE);
    api.homePcDetails.mockReset().mockResolvedValue([
      { label: "CPU", value: "16 cores, 32 threads · AVX2", tone: "normal", tap: null },
      { label: "RAM", value: "64 GB (40 GB free)", tone: "normal", tap: null },
    ]);
    const go = routes();
    render(<Home {...go} remote={false} />);
    const pc = await screen.findByRole("gridcell", { name: "PC Rig" });
    const details = within(pc).getByRole("button", { name: "Details" });
    await userEvent.click(details);
    const sheet = await screen.findByRole("dialog", { name: "This PC" });
    expect(await within(sheet).findByText("16 cores, 32 threads · AVX2")).toBeVisible();
    expect(within(sheet).getByText("CPU")).toBeVisible();
    expect(within(sheet).getByText("64 GB (40 GB free)")).toBeVisible();
    expect(api.homePcDetails).toHaveBeenCalledTimes(1);
    expect(within(sheet).getByRole("button", { name: "Close" })).toHaveFocus();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(details).toHaveFocus();
    expect(go.onAsk).not.toHaveBeenCalled();
    expect(go.onAskNow).not.toHaveBeenCalled();
    // A tap on the tile itself opens the same sheet.
    await userEvent.click(within(pc).getByRole("button", { name: "PC Rig: RTX 4070" }));
    expect(await screen.findByRole("dialog", { name: "This PC" })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("This PC says it is still reading until the launch read lands", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.getHome.mockResolvedValue(PAGE);
      api.homePcDetails
        .mockReset()
        .mockResolvedValueOnce(null)
        .mockResolvedValue([{ label: "Power", value: "Plugged in", tone: "normal", tap: null }]);
      render(<Home {...routes()} remote={false} />);
      const pc = await screen.findByRole("gridcell", { name: "PC Rig" });
      await userEvent.click(within(pc).getByRole("button", { name: "Details" }));
      const sheet = await screen.findByRole("dialog", { name: "This PC" });
      expect(await within(sheet).findByText("Reading this PC…")).toBeVisible();
      await vi.advanceTimersByTimeAsync(5_000);
      expect(await within(sheet).findByText("Plugged in")).toBeVisible();
      expect(within(sheet).queryByText("Reading this PC…")).toBeNull();
      expect(api.homePcDetails).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("a paired browser gets no Details, and a Small PC tile taps Tune-up there", async () => {
    api.getHome.mockResolvedValue(PAGE);
    api.homePcDetails.mockReset().mockResolvedValue([]);
    const go = routes();
    const { unmount } = render(<Home {...go} remote />);
    const pc = await screen.findByRole("gridcell", { name: "PC Rig" });
    expect(within(pc).getAllByRole("button").map((b) => b.textContent)).toEqual(["Tune-up"]);
    unmount();

    api.getHome.mockResolvedValue({
      ...PAGE,
      slots: PAGE.slots.map((s) => (s.module === "pc_loadout" ? { ...s, size: "small" } : s)),
    });
    render(<Home {...go} remote />);
    const small = await screen.findByRole("gridcell", { name: "PC Rig" });
    await userEvent.click(within(small).getByRole("button", { name: "PC Rig: RTX 4070" }));
    expect(go.onAskNow).toHaveBeenLastCalledWith("Check this PC and suggest a tune-up.");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(api.homePcDetails).not.toHaveBeenCalled();
  });

  it("This PC stops reading once rows land, shows a failed read, and leaves Esc to a window on top", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.getHome.mockResolvedValue(PAGE);
      api.homePcDetails
        .mockReset()
        .mockResolvedValue([{ label: "Power", value: "Plugged in", tone: "normal", tap: null }]);
      const { unmount } = render(<Home {...routes()} remote={false} />);
      const pc = await screen.findByRole("gridcell", { name: "PC Rig" });
      await userEvent.click(within(pc).getByRole("button", { name: "Details" }));
      const sheet = await screen.findByRole("dialog", { name: "This PC" });
      expect(await within(sheet).findByText("Plugged in")).toBeVisible();
      await vi.advanceTimersByTimeAsync(15_000);
      expect(api.homePcDetails).toHaveBeenCalledTimes(1);

      // Esc pressed in another window (the palette) is that window's.
      const top = document.createElement("div");
      top.setAttribute("role", "dialog");
      top.tabIndex = -1;
      document.body.append(top);
      top.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      expect(screen.getByRole("dialog", { name: "This PC" })).toBeVisible();
      const handled = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
      handled.preventDefault();
      window.dispatchEvent(handled);
      expect(screen.getByRole("dialog", { name: "This PC" })).toBeVisible();
      top.remove();
      unmount();

      api.homePcDetails.mockReset().mockRejectedValue("The hardware read failed.");
      render(<Home {...routes()} remote={false} />);
      const again = await screen.findByRole("gridcell", { name: "PC Rig" });
      await userEvent.click(within(again).getByRole("button", { name: "Details" }));
      const failed = await screen.findByRole("dialog", { name: "This PC" });
      expect(await within(failed).findByRole("status")).toHaveTextContent("The hardware read failed.");
    } finally {
      vi.useRealTimers();
    }
  });

  it("a clip row plays that clip on the PC, by its place in the list", async () => {
    api.getHome.mockResolvedValue({
      ...PAGE,
      slots: [
        slot({
          slot: "large",
          size: "large",
          module: "clips",
          name: "Clips",
          tile: {
            kind: "view",
            view: view({
              text: { big: "Ace", caption: "Newest clip · 2h ago · 2 this week", detail: null, tone: "normal" },
              rows: [
                { label: "Ace", value: "2h ago", tone: "normal", tap: { kind: "openClip", index: 0 } },
                { label: "Clutch", value: "1d ago", tone: "normal", tap: { kind: "openClip", index: 1 } },
              ],
            }),
          },
        }),
      ],
    });
    render(<Home {...routes()} remote={false} />);
    await userEvent.click(await screen.findByRole("button", { name: /Clutch/ }));
    expect(api.homeOpenClip).toHaveBeenCalledWith(1);
  });

  it("Turn on switches the internet log in place and reads Home again", async () => {
    const offPage = {
      ...PAGE,
      slots: [
        slot({
          slot: "medium-1",
          size: "medium",
          module: "speeds",
          name: "Speeds",
          tile: {
            kind: "view",
            view: view({
              state: "off",
              text: { big: "Off", caption: "Turn on the internet log", detail: null, tone: "quiet" },
              buttons: [{ label: "Turn on", action: { kind: "turnOn", feature: "net_log" }, primary: true }],
            }),
          },
        }),
      ],
    };
    api.getHome.mockResolvedValue(offPage);
    const go = routes();
    render(<Home {...go} remote={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Turn on" }));
    expect(api.homeTurnOn).toHaveBeenCalledWith("net_log");
    await vi.waitFor(() => expect(api.getHome.mock.calls.length).toBeGreaterThan(1));
    expect(go.onSettings).not.toHaveBeenCalled();
  });

  it("Customize opens the Tiles Hub from the Home header", async () => {
    api.getHome.mockResolvedValue(PAGE);
    api.homeCatalog.mockReturnValue(new Promise(() => {}));
    render(<Home {...routes()} remote={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Customize" }));
    expect(screen.getByRole("region", { name: "Tiles Hub" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Customize" })).not.toBeInTheDocument();
  });

  it("Frame Rate's Set up runs the setup on the PC, then reads Home again", async () => {
    const setupPage = {
      ...PAGE,
      slots: [
        slot({
          slot: "medium-1",
          size: "medium",
          module: "frame_rate",
          name: "Frame Rate",
          tile: {
            kind: "view",
            view: view({
              text: { big: "Not read", caption: "Needs a one-time setup", detail: null, tone: "warn" },
              buttons: [
                { label: "Set up", action: { kind: "setup", module: "frame_rate", undo: false }, primary: true },
                { label: "Copy setup", action: { kind: "copySetup", module: "frame_rate" }, primary: false },
              ],
            }),
          },
        }),
      ],
    };
    api.getHome.mockResolvedValue(setupPage);
    const user = userEvent.setup();
    const { unmount } = render(<Home {...routes()} remote={false} />);
    await user.click(await screen.findByRole("button", { name: "Set up" }));
    expect(api.homeSetup).toHaveBeenCalledWith("frame_rate", false);
    expect(await screen.findByRole("status")).toHaveTextContent("Frame Rate is set up and counting frames.");
    await vi.waitFor(() => expect(api.getHome.mock.calls.length).toBeGreaterThan(1));
    await user.click(screen.getByRole("button", { name: "Copy setup" }));
    await vi.waitFor(() => expect(screen.getByRole("status")).toHaveTextContent(SETUP_COPIED));
    expect(api.homeSetupSteps).toHaveBeenCalledWith("frame_rate");
    await vi.waitFor(async () =>
      expect(await navigator.clipboard.readText()).toBe("sudo setcap cap_perfmon+ep /usr/local/lib/loadout/fps-probe"),
    );
    unmount();
    render(<Home {...routes()} remote />);
    await user.click(await screen.findByRole("button", { name: "Set up" }));
    expect(api.homeSetup).toHaveBeenCalledTimes(1);
  });

  it("the Squad tile opens Steam's friends list on the PC only", async () => {
    const squadPage = {
      ...PAGE,
      slots: [
        slot({
          slot: "medium-1",
          size: "medium",
          module: "squad",
          name: "Squad",
          tile: {
            kind: "view",
            view: view({
              text: { big: "14 friends", caption: "On Steam · open the list to see who's on", detail: null, tone: "normal" },
              buttons: [{ label: "Friends list", action: { kind: "steamFriends" }, primary: true }],
            }),
          },
        }),
      ],
    };
    api.getHome.mockResolvedValue(squadPage);
    const { unmount } = render(<Home {...routes()} remote={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Friends list" }));
    expect(api.libraryFriends).toHaveBeenCalledTimes(1);
    unmount();
    render(<Home {...routes()} remote />);
    await userEvent.click(await screen.findByRole("button", { name: "Friends list" }));
    expect(api.libraryFriends).toHaveBeenCalledTimes(1);
  });

  it("a Playbooks row starts it on a card and sends the ask; Clips opens Steam's settings", async () => {
    api.getHome.mockResolvedValue({
      ...PAGE,
      slots: [
        slot({
          slot: "medium-1",
          size: "medium",
          module: "clips",
          name: "Clips",
          tile: {
            kind: "view",
            view: view({
              text: { big: "", caption: "", detail: null, tone: "normal" },
              buttons: [{ label: "Steam settings", action: { kind: "steamSettings" }, primary: true }],
            }),
          },
        }),
        slot({
          slot: "medium-2",
          size: "medium",
          module: "playbooks",
          name: "Playbooks",
          tile: {
            kind: "view",
            view: view({
              buttons: [{ label: "Linux repair", action: { kind: "runPlaybook", id: "linux_repair" }, primary: true }],
            }),
          },
        }),
      ],
    });
    const go = routes();
    const { unmount } = render(<Home {...go} remote={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Steam settings" }));
    expect(api.librarySteamSettings).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByRole("button", { name: "Linux repair" }));
    expect(api.homeRunPlaybook).toHaveBeenCalledWith("linux_repair");
    await vi.waitFor(() => expect(go.onAskNow).toHaveBeenCalledWith("Work on this workboard card: Linux repair"));
    unmount();
    // A paired browser starts nothing on the PC.
    const far = routes();
    render(<Home {...far} remote />);
    await userEvent.click(await screen.findByRole("button", { name: "Linux repair" }));
    expect(api.homeRunPlaybook).toHaveBeenCalledTimes(1);
    expect(far.onSettings).toHaveBeenCalledWith("playbooks");
  });

  it("a tile this device can't read draws quiet, and Play never starts a game from a browser", async () => {
    api.getHome.mockResolvedValue({
      ...PAGE,
      slots: [
        slot({
          slot: "medium-1",
          size: "medium",
          module: "storage",
          name: "Storage",
          tile: { kind: "view", view: view({ state: "unsupported", text: { big: "—", caption: "Shows on the PC that runs Nyx Agent", detail: null, tone: "quiet" } }) },
        }),
        slot({
          slot: "medium-2",
          size: "medium",
          module: "what_to_play",
          name: "What To Play",
          tile: {
            kind: "view",
            view: view({
              text: { big: "Portal 2", caption: "Last played 9d ago", detail: null, tone: "normal" },
              buttons: [{ label: "Play", action: { kind: "play", appId: 620 }, primary: true }],
            }),
          },
        }),
      ],
    });
    const { unmount } = render(<Home {...routes()} remote />);
    expect(await screen.findByRole("gridcell", { name: "Storage" })).toHaveClass("away");
    await userEvent.click(within(tile("What To Play")).getByRole("button", { name: "Play" }));
    expect(api.libraryPlay).not.toHaveBeenCalled();
    unmount();
    render(<Home {...routes()} remote={false} />);
    await userEvent.click(within(await screen.findByRole("gridcell", { name: "What To Play" })).getByRole("button", { name: "Play" }));
    expect(api.libraryPlay).toHaveBeenCalledWith(620);
  });

  it("carries a failed playbook message into the Settings fallback", async () => {
    api.homeRunPlaybook.mockRejectedValueOnce(new Error("Playbook is unavailable."));
    const go = routes();
    const say = vi.fn();
    runAction({ kind: "runPlaybook", id: "linux_repair" }, go, false, vi.fn(), say);
    await waitFor(() => expect(go.onSettings).toHaveBeenCalledWith("playbooks", "Playbook is unavailable."));
    expect(say).toHaveBeenCalledWith("Playbook is unavailable.");
  });

  it("shows a status when Play or opening a link fails", async () => {
    api.libraryPlay.mockRejectedValueOnce(new Error("Steam is not running."));
    api.openUrl.mockRejectedValueOnce(new Error("Browser is unavailable."));
    api.getHome.mockResolvedValue({
      ...PAGE,
      slots: [slot({
        slot: "medium-1", size: "medium", module: "news", name: "News",
        tile: { kind: "view", view: view({ buttons: [
          { label: "Play", action: { kind: "play", appId: 620 }, primary: true },
          { label: "Read", action: { kind: "openUrl", url: "https://example.com" }, primary: false },
        ] }) },
      })],
    });
    render(<Home {...routes()} remote={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Play" }));
    expect(await screen.findByRole("status")).toHaveTextContent("Steam is not running.");
    await userEvent.click(screen.getByRole("button", { name: "Read" }));
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Browser is unavailable."));
  });

  it("on a paired browser a tile link opens a web page in a new tab, and nothing else", async () => {
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    const links = (url: string): HomePage => ({
      ...PAGE,
      slots: [
        slot({
          slot: "medium-1",
          size: "medium",
          module: "news",
          name: "News",
          tile: { kind: "view", view: view({ buttons: [{ label: "Read", action: { kind: "openUrl", url }, primary: true }] }) },
        }),
      ],
    });
    try {
      api.getHome.mockResolvedValue(links("javascript:alert(1)"));
      const { unmount } = render(<Home {...routes()} remote />);
      await userEvent.click(within(await screen.findByRole("gridcell", { name: "News" })).getByRole("button", { name: "Read" }));
      expect(open).not.toHaveBeenCalled();
      unmount();

      api.getHome.mockResolvedValue(links("https://news.example/post"));
      render(<Home {...routes()} remote />);
      await userEvent.click(within(await screen.findByRole("gridcell", { name: "News" })).getByRole("button", { name: "Read" }));
      expect(open.mock.calls).toEqual([["https://news.example/post", "_blank", "noopener,noreferrer"]]);
      expect(api.openUrl).not.toHaveBeenCalled();
    } finally {
      open.mockRestore();
    }
  });

  it("a skill idea on the Pulse tile opens Pulse and asks nothing", async () => {
    const skillPage = {
      ...PAGE,
      slots: PAGE.slots.map((s) =>
        s.tile.kind === "pulse"
          ? {
              ...s,
              tile: {
                ...s.tile,
                idea: { id: "i2", title: "Tidy the board", action: "sort cards", skill: true },
              },
            }
          : s,
      ),
    };
    api.getHome.mockResolvedValue(skillPage);
    const go = routes();
    render(<Home {...go} remote={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Tidy the board" }));
    expect(go.onOpen).toHaveBeenLastCalledWith("pulse");
    expect(go.onAsk).not.toHaveBeenCalled();
    expect(go.onAskNow).not.toHaveBeenCalled();
    expect(api.pulseAct).not.toHaveBeenCalled();
  });

  it("a tile click opens its page, a chat row its chat, and an idea fills the chat box", async () => {
    api.getHome.mockResolvedValue(PAGE);
    const go = routes();
    render(<Home {...go} remote={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Open Objectives" }));
    expect(go.onOpen).toHaveBeenLastCalledWith("objectives");
    await userEvent.click(screen.getByRole("button", { name: "Open Automations" }));
    expect(go.onOpen).toHaveBeenLastCalledWith("automations");
    await userEvent.click(screen.getByRole("button", { name: "Open Pulse" }));
    expect(go.onOpen).toHaveBeenLastCalledWith("pulse");
    await userEvent.click(screen.getByRole("button", { name: "Open Library" }));
    expect(go.onOpen).toHaveBeenLastCalledWith("library");
    await userEvent.click(screen.getByRole("button", { name: "Trip plan" }));
    expect(go.onOpenChat).toHaveBeenCalledWith("shell-a");
    await userEvent.click(screen.getByRole("button", { name: "I can tidy your downloads" }));
    expect(go.onAsk).toHaveBeenCalledWith("tidy my downloads folder");
    expect(go.onAskNow).not.toHaveBeenCalled();
    expect(api.pulseAct).toHaveBeenCalledWith("i1", "accept");
    await userEvent.click(screen.getByRole("button", { name: /^Memory/ }));
    expect(go.onOpen).toHaveBeenLastCalledWith("memory");
    await userEvent.click(screen.getByRole("button", { name: /^Connectors/ }));
    expect(go.onOpen).toHaveBeenLastCalledWith("connectors");
    await userEvent.click(screen.getByRole("button", { name: "Message me from my phone" }));
    expect(go.onOpen).toHaveBeenLastCalledWith("connectors");
  });

  it("routes the Message me from my phone tile through onOpenChannels on desktop and hides it remotely", async () => {
    api.getHome.mockResolvedValue(PAGE);
    const onOpenChannels = vi.fn();
    const go = { ...routes(), onOpenChannels };
    const { unmount } = render(<Home {...go} remote={false} />);
    const phoneBtn = await screen.findByRole("button", { name: "Message me from my phone" });
    expect(phoneBtn).toHaveTextContent("Easiest: Telegram · Scan QR to pair");
    await userEvent.click(phoneBtn);
    expect(onOpenChannels).toHaveBeenCalledTimes(1);
    unmount();

    api.getHome.mockResolvedValue({ ...PAGE, phone: { app: "Telegram", lastDoneMs: null, problem: false } });
    render(<Home {...go} remote />);
    await screen.findByRole("grid", { name: "Tiles" });
    expect(screen.queryByRole("button", { name: "Message me from my phone" })).toBeNull();
    expect(screen.queryByText(/Telegram connected/)).not.toBeInTheDocument();
  });

  it("shows a pending-pair badge on the phone tile even when nobody is paired yet", async () => {
    transportMock.inShell.mockReturnValue(true);
    api.getHome.mockResolvedValue(PAGE);
    pairingApi.getChannelPairingRequests.mockResolvedValue([
      {
        id: "r1",
        channel: "telegram",
        channelName: "Telegram",
        label: "@one",
        expiresMs: Date.now() + 60_000,
        notified: true,
      },
      {
        id: "r2",
        channel: "discord",
        channelName: "Discord",
        label: "@two",
        expiresMs: Date.now() + 60_000,
        notified: true,
      },
    ]);
    render(<Home {...routes()} onOpenChannels={vi.fn()} remote={false} />);
    const phoneBtn = await screen.findByRole("button", { name: "Message me from my phone" });
    await waitFor(() => expect(phoneBtn).toHaveAttribute("aria-description", expect.stringContaining("2 waiting to pair")));
    expect(phoneBtn).toHaveTextContent("2");
    expect(phoneBtn).toHaveTextContent("2 waiting to pair");
  });

  it("drops the Home phone badge from 1 to 0 when a pending request expires without busy polling", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      transportMock.inShell.mockReturnValue(true);
      api.getHome.mockResolvedValue(PAGE);
      const start = Date.now();
      pairingApi.getChannelPairingRequests.mockResolvedValue([
        {
          id: "r-exp",
          channel: "telegram",
          channelName: "Telegram",
          label: "@soon",
          expiresMs: start + 60_000,
          notified: true,
        },
      ]);
      render(<Home {...routes()} onOpenChannels={vi.fn()} remote={false} />);
      const phoneBtn = await screen.findByRole("button", { name: "Message me from my phone" });
      await waitFor(() => expect(phoneBtn).toHaveAttribute("aria-description", expect.stringContaining("1 waiting to pair")));
      expect(phoneBtn.querySelector(".home-phone-badge")).toHaveTextContent("1");
      expect(pairingApi.getChannelPairingRequests).toHaveBeenCalledTimes(1);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(59_000);
      });
      expect(phoneBtn.querySelector(".home-phone-badge")).toHaveTextContent("1");
      expect(pairingApi.getChannelPairingRequests).toHaveBeenCalledTimes(1);

      pairingApi.getChannelPairingRequests.mockResolvedValue([]);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1_500);
      });
      await waitFor(() => expect(phoneBtn.querySelector(".home-phone-badge")).toBeNull());
      expect(phoneBtn).not.toHaveTextContent("waiting to pair");
      expect(phoneBtn.getAttribute("aria-description") ?? "").not.toContain("waiting to pair");
    } finally {
      vi.useRealTimers();
    }
  });

  it.each([
    { app: "Telegram", lastDoneMs: Date.now() - 7_200_000, problem: false, status: "Telegram connected · last message 2h ago" },
    { app: "Discord", lastDoneMs: null, problem: false, status: "Discord connected · No messages yet" },
    { app: "Telegram", lastDoneMs: Date.now() - 7_200_000, problem: true, status: "Telegram connected · last message 2h ago" },
  ])("shows the paired phone status and last-message warning when needed", async ({ app, lastDoneMs, problem, status }) => {
    api.getHome.mockResolvedValue({ ...PAGE, phone: { app, lastDoneMs, problem } });
    const onOpenChannels = vi.fn();
    render(<Home {...routes()} onOpenChannels={onOpenChannels} remote={false} />);
    const button = await screen.findByRole("button", { name: "Message me from my phone" });
    expect(button).toHaveTextContent(status);
    expect(button).not.toHaveTextContent("Scan QR to pair");
    if (problem) {
      expect(button).toHaveTextContent("There was a problem with the last message.");
    } else {
      expect(button).not.toHaveTextContent("There was a problem with the last message.");
    }
    await userEvent.click(button);
    expect(onOpenChannels).toHaveBeenCalledTimes(1);
  });

  it("the objective surface follows the Objectives module, not the large slot", async () => {
    api.getHome.mockResolvedValue({
      ...PAGE,
      slots: [
        slot({ slot: "large", size: "large", module: "pc_loadout", name: "PC Rig", tile: { kind: "view", view: PC } }),
        slot({ slot: "small-1", module: "objectives", name: "Objectives", tile: { kind: "objectives", today: [], xp: XP } }),
      ],
    });
    render(<Home {...routes()} remote={false} />);
    expect(await screen.findByText("No objectives for today. Add one on Objectives.")).toBeInTheDocument();
    expect(tile("PC Rig")).toHaveClass("large");
    expect(tile("PC Rig")).not.toHaveClass("objective-tile");
    expect(tile("Objectives")).toHaveClass("small", "objective-tile");
  });

  it("an empty checklist asks for a plan, and the streak tile shows weeks in a row", async () => {
    api.getHome.mockResolvedValue({
      ...PAGE,
      xpBar: false,
      slots: [
        slot({ slot: "large", size: "large", module: "objectives", name: "Objectives", tile: { kind: "objectives", today: [], xp: XP } }),
        slot({ slot: "small-1", module: "streak", name: "Streak & XP", tile: { kind: "streak", xp: XP } }),
        slot({ slot: "small-2", module: "personality", name: "Personality", tile: { kind: "personality", name: "Viper", picture: null } }),
      ],
    });
    const go = routes();
    render(<Home {...go} remote={false} />);
    expect(await screen.findByText("No objectives for today. Add one on Objectives.")).toBeInTheDocument();
    expect(tile("Streak & XP")).toHaveTextContent("Weeks in a row5");
    expect(tile("Streak & XP")).toHaveTextContent("This week: 3 of 4 days");
    expect(tile("Streak & XP")).toHaveTextContent("Lvl 3 · Rookie");
    // xp_bar off in the layout: no bar over the grid.
    expect(screen.queryByText("1,240 / 1,500 XP")).toBeNull();
    expect(tile("Personality")).toHaveTextContent("How Nyx responds");
    expect(tile("Personality")).not.toHaveTextContent("Viper");
    await userEvent.click(screen.getByRole("button", { name: "Open Personality settings" }));
    expect(go.onSettings).toHaveBeenCalledWith("personality");
  });

  it("the objectives tile shows a goal follow-up whose Plan it sends the prompt", async () => {
    const followUp = {
      id: "g2",
      title: "Elden Ring · Finish",
      line: "Want to pick a night for your next Elden Ring session?",
      prompt: "Help me pick a night this week for my next Elden Ring session. My goal there: Finish.",
      stop: false,
    };
    api.getHome.mockResolvedValue({
      ...PAGE,
      slots: [slot({ slot: "large", size: "large", module: "objectives", name: "Objectives", tile: { kind: "objectives", today: [], xp: XP, followUp } })],
    });
    const go = routes();
    render(<Home {...go} remote={false} />);
    expect(await screen.findByText(followUp.line)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Plan it" }));
    expect(go.onAskNow).toHaveBeenCalledWith(followUp.prompt, {
      planOrigin: "nyx",
      planTrigger: "follow_up",
    });
    expect(go.onOpen).not.toHaveBeenCalled();
  });

  it("Home's chip row sends a complete ask or opens a page, and teaches what was picked", async () => {
    api.getHome.mockResolvedValue(PAGE);
    api.quickChips.mockResolvedValue([
      { id: "pred-1", label: "Plan my day", value: "Plan my day", action: "ask", hint: "You often start here", primary: true },
      { id: "nav-1", label: "Automations", value: "__nav:night", action: "go", hint: "", primary: false, view: "automations" },
    ]);
    const go = routes();
    render(<Home {...go} remote={false} />);
    const row = await screen.findByRole("group", { name: "Suggestions" });
    expect(api.quickChips).toHaveBeenCalledWith("home", undefined, "", undefined);
    await userEvent.click(within(row).getByRole("button", { name: "Plan my day" }));
    expect(go.onAskNow).toHaveBeenCalledWith("Plan my day");
    expect(go.onAsk).not.toHaveBeenCalled();
    expect(api.chipOutcome).toHaveBeenCalledWith("home", "pred-1", true);
    await userEvent.click(await screen.findByRole("button", { name: "Automations" }));
    expect(go.onOpen).toHaveBeenCalledWith("automations");
    expect(go.onAskNow).toHaveBeenCalledTimes(1);
    expect(go.onAsk).not.toHaveBeenCalled();
  });

  it("Shift+click on Home's chip puts it in Chat's box, and × offers to undo or mute it", async () => {
    api.getHome.mockResolvedValue(PAGE);
    api.quickChips.mockResolvedValue([
      { id: "pred-1", label: "Plan my day", value: "Plan my day", action: "ask", hint: "", primary: true },
    ]);
    const go = routes();
    render(<Home {...go} remote={false} />);
    fireEvent.click(await screen.findByRole("button", { name: "Plan my day" }), { shiftKey: true, detail: 1 });
    expect(go.onAsk).toHaveBeenCalledWith("Plan my day");
    expect(go.onAskNow).not.toHaveBeenCalled();
    await userEvent.click(await screen.findByRole("button", { name: "Hide Plan my day" }));
    await userEvent.click(screen.getByRole("button", { name: "Don't suggest again" }));
    await waitFor(() => expect(api.settleHiddenChip.mock.calls).toEqual([["home", "pred-1", "mute"]]));
  });

  it("a game's note chip opens the note dialog instead of asking, and Save keeps the note", async () => {
    const note: QuickChip = {
      id: "game:note:7",
      label: "Leave a note for Hades next time",
      value: "note 7",
      action: "note",
      noteFor: 7,
      hint: "Shown on the card the next time you launch it",
      primary: false,
    };
    api.getHome.mockResolvedValue(PAGE);
    api.quickChips.mockResolvedValue([note]);
    api.companionNote.mockResolvedValue({ game: "Hades", note: "" });
    api.companionSetNote.mockResolvedValue("beat Megaera next");
    const go = routes();
    render(<Home {...go} remote={false} />);
    const row = await screen.findByRole("group", { name: "Suggestions" });
    await userEvent.click(within(row).getByRole("button", { name: "Leave a note for Hades next time" }));
    const dialog = await screen.findByRole("dialog", { name: "Note for Hades" });
    expect(go.onAsk).not.toHaveBeenCalled();
    expect(go.onAskNow).not.toHaveBeenCalled();
    expect(api.chipOutcome).toHaveBeenCalledWith("home", "game:note:7", true);
    await userEvent.type(within(dialog).getByRole("textbox", { name: "Your note" }), "beat Megaera next");
    await userEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(api.companionSetNote).toHaveBeenCalledWith(7, "beat Megaera next");
    expect(await screen.findByText("Saved. It shows on the card next time you launch it.")).toBeVisible();
    expect(screen.queryByRole("dialog", { name: "Note for Hades" })).toBeNull();
  });

  it("says why when Home can't load, and tries again on a tap", async () => {
    api.getHome.mockRejectedValue("home_layout.json: no access");
    render(<Home {...routes()} remote />);
    const status = await screen.findByRole("status");
    expect(status).toHaveTextContent("home_layout.json: no access");
    api.getHome.mockResolvedValue(PAGE);
    await userEvent.click(within(status).getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("gridcell", { name: "PC Rig" })).toBeInTheDocument();
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("asks again at its fastest tile's pace and keeps the last read when offline", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.getHome.mockResolvedValue({
        ...PAGE,
        slots: PAGE.slots.map((s) => (s.module === "pc_loadout" ? { ...s, refreshSecs: 30 } : s)),
      });
      render(<Home {...routes()} remote={false} />);
      await screen.findByRole("gridcell", { name: "PC Rig" });
      expect(api.getHome).toHaveBeenCalledTimes(1);
      api.getHome.mockRejectedValue("offline");
      await vi.advanceTimersByTimeAsync(29_000);
      expect(api.getHome).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(2_000);
      await waitFor(() => expect(api.getHome).toHaveBeenCalledTimes(2));
      expect(await screen.findByRole("status")).toHaveTextContent("show what Home last read");
      expect(screen.getByRole("gridcell", { name: "PC Rig" })).toHaveTextContent("RTX 4070");
    } finally {
      vi.useRealTimers();
    }
  });

  it("moves a tile's XP fill from 10 to 80 and ends the progressbar on 80", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const withProgress = (progress: number): HomePage => ({
        ...PAGE,
        slots: PAGE.slots.map((s) =>
          s.module === "pc_loadout" ? { ...s, refreshSecs: 10, tile: { kind: "view", view: { ...PC, progress } } } : s,
        ),
      });
      api.getHome.mockResolvedValue(withProgress(10));
      render(<Home {...routes()} remote={false} />);
      const pc = await screen.findByRole("gridcell", { name: "PC Rig" });
      const bar = () => within(pc).getByRole("progressbar", { name: PC.text.caption });
      expect(bar()).toHaveAttribute("aria-valuenow", "10");
      expect(bar().querySelector(".xp-fill")).toHaveStyle({ width: "10%" });

      api.getHome.mockResolvedValue(withProgress(80));
      await vi.advanceTimersByTimeAsync(11_000);
      await waitFor(() => expect(bar()).toHaveAttribute("aria-valuenow", "80"));
      expect(bar().querySelector(".xp-fill")).toHaveStyle({ width: "80%" });
    } finally {
      vi.useRealTimers();
    }
  });

  it("polls no faster than ten seconds and marks data past twice its age", () => {
    const at = (refreshSecs: number | null) => slot({ slot: "small-1", module: "x", name: "X", tile: { kind: "view", view: PC }, refreshSecs });
    expect(pollSecs([at(2), at(60)])).toBe(10);
    expect(pollSecs([at(60), at(null)])).toBe(60);
    expect(pollSecs([at(null)])).toBeNull();
    const now = 10_000_000;
    expect(staleLabel(now - 100_000, 60, now)).toBeNull();
    expect(staleLabel(now - 300_000, 60, now)).toBe("Updated 5 min ago");
    expect(staleLabel(now - 3 * 3_600_000, 60, now)).toBe("Updated 3 h ago");
    expect(staleLabel(null, 60, now)).toBeNull();
  });

  it("groups XP as the cabin does", () => {
    expect(grouped(2340)).toBe("2,340");
    expect(grouped(0)).toBe("0");
  });

  it("a reload keeps each slow tile on screen until its new read lands, never Loading…", async () => {
    const retry = { label: "Read again", action: { kind: "retry" }, primary: false } as const;
    api.getHome.mockResolvedValue({
      ...PAGE,
      slots: PAGE.slots.map((s) =>
        s.module === "pc_loadout" ? { ...s, tile: { kind: "view", view: { ...PC, buttons: [retry, ...PC.buttons] } } } : s,
      ),
    });
    const user = userEvent.setup();
    render(<Home {...routes()} remote={false} />);
    expect(await within(await screen.findByRole("gridcell", { name: "PC Rig" })).findByText("RTX 4070")).toBeVisible();
    const layoutReads = api.getHomeLayout.mock.calls.length;
    api.getHomeSlot.mockImplementation(() => new Promise(() => {}));
    await user.click(within(tile("PC Rig")).getByRole("button", { name: "Read again" }));
    await vi.waitFor(() => expect(api.getHomeLayout.mock.calls.length).toBeGreaterThan(layoutReads));
    expect(within(tile("PC Rig")).getByText("RTX 4070")).toBeVisible();
    expect(within(tile("PC Rig")).queryByText("Loading…")).toBeNull();
  });

  it("renders Home heading and 3 slot frames while slow slots are still loading, never Loading Home…", async () => {
    const missionControl: HomePage = {
      ...PAGE,
      slots: [
        PAGE.slots[0],
        PAGE.slots[1],
        PAGE.slots.find((s) => s.module === "up_next")!,
      ],
    };
    api.getHomeLayout.mockResolvedValue(missionControl);
    api.getHomeSlot.mockImplementation(() => new Promise(() => {}));
    render(<Home {...routes()} remote={false} />);
    expect(screen.getByRole("heading", { name: "Home" })).toBeVisible();
    const grid = await screen.findByRole("grid", { name: "Tiles" });
    expect(within(grid).getAllByRole("gridcell")).toHaveLength(3);
    expect(screen.queryByText(/Loading Home/)).toBeNull();
    expect(within(tile("PC Rig")).getByText("Loading…")).toBeVisible();
    expect(within(tile("Up Next")).getByText("Loading…")).toBeVisible();
  });

  it("shows a failed slow tile's own Try again button without affecting the rest of Home", async () => {
    const missionControl: HomePage = {
      ...PAGE,
      slots: [
        PAGE.slots[0],
        PAGE.slots[1],
        PAGE.slots.find((s) => s.module === "up_next")!,
      ],
    };
    api.getHomeLayout.mockResolvedValue(missionControl);
    api.getHomeSlot.mockImplementation(async (module: string) => {
      if (module === "pc_loadout") throw new Error("pc probe timed out");
      return missionControl.slots.find((s) => s.module === module)!.tile;
    });
    render(<Home {...routes()} remote={false} />);
    const pcTile = await screen.findByRole("gridcell", { name: "PC Rig" });
    expect(await within(pcTile).findByRole("button", { name: "Try again" })).toBeVisible();
    expect(tile("Objectives")).toHaveTextContent("Restart the service");
    expect(tile("Up Next")).toHaveTextContent("Portal 2");
  });

  it("does not start overlapping getHomeSlot('pc_loadout') calls while one is pending", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const missionControl: HomePage = {
        ...PAGE,
        slots: PAGE.slots
          .filter((s) => ["objectives", "pc_loadout", "up_next"].includes(s.module))
          .map((s) => (s.module === "pc_loadout" ? { ...s, refreshSecs: 10 } : s)),
      };
      api.getHomeLayout.mockResolvedValue(missionControl);
      api.getHomeSlot.mockImplementation((module: string) => {
        if (module === "pc_loadout") return new Promise(() => {});
        const found = missionControl.slots.find((s) => s.module === module);
        return Promise.resolve(found!.tile);
      });
      render(<Home {...routes()} remote={false} />);
      await screen.findByRole("gridcell", { name: "PC Rig" });
      await waitFor(() => {
        expect(api.getHomeSlot.mock.calls.filter(([m]) => m === "pc_loadout")).toHaveLength(1);
      });
      await vi.advanceTimersByTimeAsync(15_000);
      expect(api.getHomeSlot.mock.calls.filter(([m]) => m === "pc_loadout")).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("avoids duplicate XP bars when page.xpBar is on, keeps secondary non-large actions off .cta, shows a loading skeleton, and labels streak days", async () => {
    let resolveLayout: (page: HomePage) => void = () => {};
    api.getHome.mockReturnValueOnce(new Promise<HomePage>((resolve) => (resolveLayout = resolve)));
    const { container } = render(<Home {...routes()} remote={false} />);
    expect(screen.getByRole("list", { name: "Loading tiles" })).toHaveAttribute("aria-busy", "true");
    expect(container.querySelectorAll(".home-tile.skeleton").length).toBeGreaterThan(0);

    resolveLayout({
      ...PAGE,
      slots: [
        ...PAGE.slots.slice(0, 3),
        slot({ slot: "small-1", module: "streak", name: "Streak & XP", tile: { kind: "streak", xp: XP } }),
      ],
    });

    const pc = await screen.findByRole("gridcell", { name: "PC Rig" });
    await waitFor(() => expect(within(pc).getByRole("button", { name: "Tune-up" })).toBeVisible());
    expect(screen.getAllByRole("progressbar", { name: "Level 3" })).toHaveLength(1);
    expect(within(pc).getByRole("button", { name: "Tune-up" })).not.toHaveClass("cta");
    const streak = tile("Streak & XP");
    const days = within(streak).getAllByRole("listitem");
    expect(days).toHaveLength(7);
    expect(days[6]).toHaveClass("on", "today");
    expect(days[6]).toHaveAttribute("aria-label", "Sunday (today): XP earned");
  });

  it("clears the loading skeleton and shows Try again if the first Home read fails", async () => {
    let rejectLayout: (err: unknown) => void = () => {};
    api.getHome.mockReturnValueOnce(new Promise<HomePage>((_resolve, reject) => (rejectLayout = reject)));
    const { container } = render(<Home {...routes()} remote={false} />);
    expect(screen.getByRole("list", { name: "Loading tiles" })).toHaveAttribute("aria-busy", "true");
    expect(container.querySelectorAll(".home-tile.skeleton")).toHaveLength(4);

    rejectLayout(new Error("Home unreachable"));
    expect(await screen.findByText(/Home unreachable/)).toBeVisible();
    expect(screen.queryByRole("list", { name: "Loading tiles" })).toBeNull();
    expect(container.querySelectorAll(".home-tile.skeleton")).toHaveLength(0);
    expect(screen.getByRole("button", { name: "Try again" })).toBeVisible();
  });
  it("drafts the Daily Drop idea and records that it was accepted", async () => {
    api.getHome.mockResolvedValue({
      ...PAGE,
      slots: [
        slot({
          slot: "small-1",
          module: "daily_drop",
          name: "Daily Drop",
          tile: {
            kind: "view",
            view: view({
              text: { big: "Tidy downloads", caption: "Today's pick", detail: null, tone: "normal" },
              buttons: [
                {
                  label: "Let's do it",
                  action: { kind: "draftIdea", id: "i1", text: "tidy my downloads folder" },
                  primary: true,
                },
              ],
            }),
          },
        }),
      ],
    });
    const go = routes();
    render(<Home {...go} remote={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Let's do it" }));
    expect(api.pulseAct).toHaveBeenCalledWith("i1", "accept");
    expect(go.onAsk).toHaveBeenCalledWith("tidy my downloads folder");
    expect(go.onAskNow).not.toHaveBeenCalled();
  });

  it("asks What To Play for another game", async () => {
    const pick = (name: string): HomeTile => ({
      kind: "view",
      view: view({
        text: { big: name, caption: "Never played · installed", detail: null, tone: "normal" },
        buttons: [{ label: "Another", action: { kind: "reroll" }, primary: false }],
      }),
    });
    api.getHome.mockResolvedValue({
      ...PAGE,
      slots: [slot({ slot: "medium-1", size: "medium", module: "what_to_play", name: "What To Play", tile: pick("Hades") })],
    });
    render(<Home {...routes()} conversationId="c1" remote={false} />);
    await waitFor(() => expect(api.getHomeSlot).toHaveBeenCalledWith("what_to_play", "c1"));
    api.getHomeSlot.mockImplementation(async (_module, _conv, reroll) => pick(reroll ? "Celeste" : "Hades"));
    await userEvent.click(await screen.findByRole("button", { name: "Another" }));
    expect(await screen.findByText("Celeste")).toBeInTheDocument();
    expect(api.getHomeSlot).toHaveBeenLastCalledWith("what_to_play", "c1", true);
  });

  it("drops a rerolled game that arrives after switching to another chat", async () => {
    const pick = (name: string): HomeTile => ({
      kind: "view",
      view: view({
        text: { big: name, caption: "Never played · installed", detail: null, tone: "normal" },
        buttons: [{ label: "Another", action: { kind: "reroll" }, primary: false }],
      }),
    });
    api.getHome.mockResolvedValue({
      ...PAGE,
      slots: [slot({ slot: "medium-1", size: "medium", module: "what_to_play", name: "What To Play", tile: pick("Hades") })],
    });
    const go = routes();
    const { rerender } = render(<Home {...go} conversationId="c1" remote={false} />);
    await waitFor(() => expect(api.getHomeSlot).toHaveBeenCalledWith("what_to_play", "c1"));
    let finish: (tile: HomeTile) => void = () => {};
    api.getHomeSlot.mockImplementation(async (_module, conv, reroll) => {
      if (reroll) return new Promise<HomeTile>((resolve) => { finish = resolve; });
      return pick(conv === "c2" ? "Portal 2" : "Hades");
    });
    await userEvent.click(await screen.findByRole("button", { name: "Another" }));
    await waitFor(() => expect(api.getHomeSlot).toHaveBeenCalledWith("what_to_play", "c1", true));
    rerender(<Home {...go} conversationId="c2" remote={false} />);
    expect(await screen.findByText("Portal 2")).toBeInTheDocument();
    await act(async () => { finish(pick("Celeste")); });
    expect(screen.getByText("Portal 2")).toBeInTheDocument();
    expect(screen.queryByText("Celeste")).toBeNull();
  });

  it("shows two rows in a small list tile and cover art with play details in Up Next", async () => {
    api.libraryCover.mockResolvedValue("data:image/png;base64,AAAA");
    api.getHome.mockResolvedValue({
      ...PAGE,
      slots: [
        slot({
          slot: "small-1",
          module: "game_library",
          name: "Game Library",
          tile: {
            kind: "view",
            view: view({
              text: { big: "3 games", caption: "3 installed · Steam", detail: null, tone: "normal" },
              rows: ["Hades", "Celeste", "Portal 2"].map((label) => ({ label, value: "Installed", tone: "normal", tap: null })),
              buttons: [{ label: "Open Library", action: { kind: "nav", page: "library" }, primary: false }],
            }),
          },
        }),
        slot({
          slot: "small-2",
          module: "up_next",
          name: "Up Next",
          tile: {
            kind: "upNext",
            games: [
              { appId: 10, name: "Portal", detail: "2.0 h played · last played 3 days ago" },
              { appId: 11, name: "Half-Life", detail: "Installed · never played" },
              { appId: 12, name: "Team Fortress 2", detail: "Installed · never played" },
            ],
          },
        }),
      ],
    });
    render(<Home {...routes()} remote={false} />);
    const lib = await screen.findByRole("gridcell", { name: "Game Library" });
    expect(within(lib).getByText("Hades")).toBeInTheDocument();
    expect(within(lib).getByText("Celeste")).toBeInTheDocument();
    expect(within(lib).queryByText("Portal 2")).toBeNull();
    const next = tile("Up Next");
    await waitFor(() => expect(next.querySelectorAll("img")).toHaveLength(2));
    expect(api.libraryCover).toHaveBeenCalledWith(10, "tall");
    expect(next).toHaveTextContent("2.0 h played · last played 3 days ago");
    expect(next).not.toHaveTextContent("Team Fortress 2");
  });

  it("reads Frame Rate every two seconds without reloading Home", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const fps = (n: number): HomeTile => ({
        kind: "view",
        view: view({ text: { big: `${n} FPS`, caption: "Frame rate", detail: null, tone: "normal" }, updatedMs: null }),
      });
      api.getHome.mockResolvedValue({
        ...PAGE,
        slots: [slot({ slot: "small-1", module: "frame_rate", name: "Frame Rate", refreshSecs: 2, tile: fps(60) })],
      });
      let n = 60;
      api.getHomeSlot.mockImplementation(async () => fps(n));
      render(<Home {...routes()} remote={false} />);
      expect(await screen.findByText("60 FPS")).toBeInTheDocument();
      await waitFor(() => expect(api.getHomeSlot).toHaveBeenCalledTimes(1));
      const layouts = api.getHomeLayout.mock.calls.length;
      n = 90;
      await vi.advanceTimersByTimeAsync(2000);
      expect(await screen.findByText("90 FPS")).toBeInTheDocument();
      n = 120;
      await vi.advanceTimersByTimeAsync(2000);
      expect(await screen.findByText("120 FPS")).toBeInTheDocument();
      expect(api.getHomeLayout.mock.calls.length).toBe(layouts);
    } finally {
      vi.useRealTimers();
    }
  });

  it("opens the Pulse post shown on Home and shows level and XP beside the header bar", async () => {
    api.getHome.mockResolvedValue({
      ...PAGE,
      xpBar: true,
      slots: [
        PAGE.slots.find((s) => s.module === "pulse")!,
        slot({ slot: "small-3", module: "streak", name: "Streak & XP", tile: { kind: "streak", xp: XP } }),
      ],
    });
    const go = routes();
    const onDeepLink = vi.fn();
    render(<Home {...go} onDeepLink={onDeepLink} remote={false} />);
    await userEvent.click(await screen.findByRole("button", { name: "Open Pulse" }));
    expect(onDeepLink).toHaveBeenCalledWith({ tab: "pulse", entityId: "p1", action: "focus" });
    expect(tile("Streak & XP")).toHaveTextContent("Lvl 3 · Rookie");
    expect(tile("Streak & XP")).toHaveTextContent("1,240 XP");
  });

  it("opens PC helpers when the internet log can't be turned on here", () => {
    const go = routes();
    runAction({ kind: "turnOn", feature: "net_log" }, go, true, () => {});
    expect(go.onSettings).toHaveBeenCalledWith("pcHelpers");
  });

  it("paints the cached snapshot immediately on cold start without skeleton and updates in place", async () => {
    writeCachedHomePage(PAGE, { pc_loadout: { kind: "view", view: PC } }, "shell-snap", false);
    let resolveLayout: (page: HomePage) => void = () => {};
    api.getHomeLayout.mockReturnValueOnce(
      new Promise<HomePage>((resolve) => (resolveLayout = resolve)),
    );

    render(<Home {...routes()} conversationId="shell-snap" remote={false} />);

    // Frame 0: cached tiles are visible and no skeleton wall appears.
    expect(screen.queryByRole("list", { name: "Loading tiles" })).toBeNull();
    expect(tile("Objectives")).toHaveTextContent("Restart the service");
    expect(tile("PC Rig")).toHaveTextContent("RTX 4070");

    // Live refresh updates values in place.
    const updatedPage: HomePage = {
      ...PAGE,
      slots: PAGE.slots.map((s) =>
        s.module === "pc_loadout"
          ? {
              ...s,
              tile: {
                kind: "view",
                view: { ...PC, text: { ...PC.text, big: "RTX 5080" } },
              },
            }
          : s,
      ),
    };
    api.getHomeSlot.mockResolvedValueOnce(
      updatedPage.slots.find((s) => s.module === "pc_loadout")!.tile,
    );
    resolveLayout(updatedPage);

    await waitFor(() => expect(tile("PC Rig")).toHaveTextContent("RTX 5080"));
    expect(screen.queryByRole("list", { name: "Loading tiles" })).toBeNull();
  });

  it("keeps nothing in a paired browser, and removes a copy an older version left there", async () => {
    localStorage.setItem("grokhub.home_page_snapshot.v1", JSON.stringify({ version: 1, scope: "remote:", page: PAGE }));
    api.getHome.mockResolvedValue(PAGE);
    const { unmount } = render(<Home {...routes()} remote />);
    await waitFor(() => expect(tile("Objectives")).toHaveTextContent("Restart the service"));
    unmount();
    expect(Object.keys(localStorage)).toEqual([]);
  });

  it("renders cached Home Command Center snapshot immediately without skeleton while layout loads", () => {
    writeCachedHomeCenter({
      version: 1,
      updatedAtMs: 1_750_000_000_000,
      stale: true,
      payload: {
        needsAttention: {
          total: 1,
          counts: {
            decisions: 1,
            workboard: 0,
            openLoops: 0,
            helperQuestions: 0,
            printerAlerts: 0,
          },
          items: [
            {
              id: "decision_inbox:cold-1",
              source: "decision_inbox",
              title: "Review cold-start approval",
              detail: "Approval waiting",
              severity: "normal",
              targetView: "chat",
              targetId: "chat-cold",
              createdAtMs: null,
              actions: [{ id: "allow", label: "Allow", kind: "approve", risk: "confirm" }],
            },
          ],
        },
        live: {
          activeCount: 0,
          printers: [],
          bgRuns: { liveCount: 0, jobs: [] },
          routines: [],
        },
        whatsNew: {
          items: [
            {
              id: "pulse:cold-p1",
              badge: "new",
              source: "pulse",
              title: "Cold-start digest item",
              summary: "Rendered before layout finishes.",
              ago: "1m ago",
              targetView: "pulse",
              targetId: "cold-p1",
              risk: "low",
            },
          ],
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
          updatesTile: {
            headline: "Up to date",
            caption: "",
            detail: null,
            tone: "normal",
            checked: true,
            waitingCount: 0,
          },
          modelDrops: [],
        },
        quickActions: [],
      },
    });
    api.getHomeLayout.mockReturnValueOnce(new Promise<HomePage>(() => {}));

    render(<Home {...routes()} conversationId="cold-cc" remote={false} />);

    expect(screen.queryByRole("list", { name: "Loading tiles" })).toBeNull();
    expect(screen.getByRole("region", { name: "Needs attention" })).toHaveTextContent(
      "Review cold-start approval",
    );
    expect(screen.getByRole("region", { name: "What's new" })).toHaveTextContent(
      "Cold-start digest item",
    );
    expect(screen.queryByRole("region", { name: "Live and in motion" })).toBeNull();
  });

  it("regroups tile rows, and the arrow keys with them, when the page widens", async () => {
    const wide: HomePage = {
      ...PAGE,
      slots: ["large", "medium", "medium", "small", "small"].map((size, i) =>
        slot({ slot: `s${i}`, module: `m${i}`, name: `Tile ${i}`, size: size as "large", tile: PAGE.slots[0]!.tile }),
      ),
    };
    api.getHomeLayout.mockResolvedValue(wide);
    const resized: (() => void)[] = [];
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(cb: () => void) {
          resized.push(cb);
        }
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    );
    try {
      render(<Home {...routes()} remote={false} />);
      const grid = await screen.findByRole("grid", { name: "Tiles" });
      const rowSizes = () =>
        within(grid).getAllByRole("row").map((r) => within(r).getAllByRole("gridcell").length);
      expect(rowSizes()).toEqual([2, 3]);
      // Tile 2 moves up a row; focus must stay on it.
      within(grid).getAllByRole("gridcell")[2]!.focus();

      grid.style.gridTemplateColumns = "300px 300px 300px 300px 300px 300px";
      act(() => resized.forEach((cb) => cb()));
      expect(rowSizes()).toEqual([3, 2]);
      const cells = within(grid).getAllByRole("gridcell");
      expect(cells[2]).toHaveFocus();
      cells[1]!.focus();
      await userEvent.keyboard("{ArrowDown}");
      expect(cells[4]).toHaveFocus();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("exposes Tiles as a labeled section with WAI-ARIA grid roving tabindex, arrow keys, and Tab exit", async () => {
    const user = userEvent.setup();
    api.getHomeLayout.mockResolvedValue(PAGE);
    render(<Home {...routes()} remote={false} />);

    const tilesRegion = await screen.findByRole("region", { name: "Tiles" });
    expect(tilesRegion.tagName).toBe("SECTION");
    expect(tilesRegion).toHaveAttribute("aria-labelledby");

    const grid = within(tilesRegion).getByRole("grid", { name: "Tiles" });
    expect(within(grid).getAllByRole("row").length).toBeGreaterThanOrEqual(2);
    const cells = within(grid).getAllByRole("gridcell");
    expect(cells.length).toBe(PAGE.slots.length);

    // Exactly one cell has tabindex="0", rest have "-1".
    expect(cells.filter((c) => c.getAttribute("tabindex") === "0")).toHaveLength(1);
    expect(cells[0]).toHaveAttribute("tabindex", "0");

    cells[0]!.focus();
    await user.keyboard("{ArrowRight}");
    expect(cells[1]).toHaveFocus();
    expect(cells[1]).toHaveAttribute("tabindex", "0");
    expect(cells[0]).toHaveAttribute("tabindex", "-1");

    await user.keyboard("{End}");
    expect(cells[cells.length - 1]).toHaveFocus();
    await user.keyboard("{Home}");
    expect(cells[0]).toHaveFocus();

    // ArrowDown moves to the next row.
    await user.keyboard("{ArrowDown}");
    expect(grid.contains(document.activeElement)).toBe(true);
    expect(document.activeElement).not.toBe(cells[0]);

    // ArrowUp returns to the first row.
    await user.keyboard("{ArrowUp}");
    expect(cells[0]).toHaveFocus();

    // Tab moves focus into cell controls and eventually exits the grid without trapping.
    let exited = false;
    for (let i = 0; i < 20; i += 1) {
      await user.tab();
      if (!grid.contains(document.activeElement)) {
        exited = true;
        break;
      }
    }
    expect(exited).toBe(true);
  });

  it("renders Lucide icons, semantic status pills, all 5 tile states, and visual system CSS", async () => {
    const fiveStatePage: HomePage = {
      ...PAGE,
      slots: [
        slot({
          slot: "large",
          module: "objectives",
          name: "Objectives",
          size: "large",
          tile: {
            kind: "view",
            view: view({
              state: "ready",
              tag: "LIVE",
              text: { big: "3 / 4", caption: "Active goals", detail: null, tone: "normal" },
            }),
          },
        }),
        slot({
          slot: "medium-0",
          module: "storage",
          name: "Storage",
          size: "medium",
          tile: {
            kind: "view",
            view: view({
              state: "empty",
              tag: "Info",
              text: { big: "No drives", caption: "Connect a drive to track space", detail: null, tone: "quiet" },
            }),
          },
        }),
        slot({
          slot: "medium-1",
          module: "speeds",
          name: "Speeds",
          size: "medium",
          refreshSecs: 60,
          tile: {
            kind: "view",
            view: view({
              state: "ready",
              tag: "Pending",
              updatedMs: Date.now() - 10 * 60_000,
              text: { big: "220 Mbps", caption: "Down", detail: null, tone: "warn" },
            }),
          },
        }),
        slot({
          slot: "small-0",
          module: "pc_loadout",
          name: "PC Rig",
          size: "small",
          tile: {
            kind: "view",
            view: view({
              state: "ready",
              tag: "OK",
              text: { big: "92", caption: "Health", detail: null, tone: "normal" },
            }),
          },
        }),
      ],
    };
    api.getHomeLayout.mockResolvedValue(fiveStatePage);
    api.getHomeSlot.mockImplementation((module: string) => {
      if (module === "pc_loadout") return Promise.reject(new Error("Sensor offline"));
      return Promise.resolve(fiveStatePage.slots.find((s) => s.module === module)!.tile);
    });

    render(<Home {...routes()} remote={false} />);

    const obj = await screen.findByRole("gridcell", { name: "Objectives" });
    expect(obj).toHaveAttribute("data-tile-state", "live");
    expect(obj.querySelector("h3 svg")).toHaveAttribute("aria-hidden", "true");
    expect(within(obj).getByText("LIVE")).toHaveClass("home-tag", "tag-live");

    const storage = screen.getByRole("gridcell", { name: "Storage" });
    expect(storage).toHaveAttribute("data-tile-state", "empty");
    expect(within(storage).getByText("Info")).toHaveClass("home-tag", "tag-info");

    const speeds = screen.getByRole("gridcell", { name: "Speeds" });
    expect(speeds).toHaveAttribute("data-tile-state", "stale");
    expect(within(speeds).getByText("Pending")).toHaveClass("home-tag", "tag-warn");
    expect(within(speeds).getByText(/Updated \d+ min ago/)).toHaveClass("home-stale-pill");

    const pc = screen.getByRole("gridcell", { name: "PC Rig" });
    await waitFor(() => expect(pc).toHaveAttribute("data-tile-state", "error"));
    expect(within(pc).getByRole("heading", { name: /PC Rig/ })).toBeInTheDocument();
    expect(within(pc).getByText("Error")).toHaveClass("home-tag", "tag-error");
    expect(within(pc).getByRole("button", { name: "Try again" })).toBeVisible();

    // Real CSS checks for Home 7 visual system.
    expect(homeTilesCss).toContain("container-type: inline-size");
    expect(homeTilesCss).toContain("grid-template-rows: subgrid");
    expect(homeTilesCss).toContain("font-variant-numeric: tabular-nums");
    expect(homeTilesCss).toContain("calc(var(--home-tile-inner-r) + 6px)");
    expect(homeTilesCss).toContain(".home-tag.tag-live");
    expect(homeTilesCss).toContain(".home-tag.tag-warn");
    expect(homeTilesCss).toContain(".home-tag.tag-error");
    expect(homeTilesCss).toContain(".home-tag.tag-info");
  });
});
