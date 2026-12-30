import "@testing-library/jest-dom/vitest";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatRow, HomePage, MissionPage, PulsePage, TileView } from "./api";

const api = vi.hoisted(() => ({
  getMission: vi.fn<(id?: string) => Promise<MissionPage>>(),
  getHome: vi.fn<(id?: string) => Promise<HomePage>>(),
  getPcSnapshot: vi.fn<() => Promise<TileView>>(),
  getPulse: vi.fn<() => Promise<PulsePage>>(),
  listChats: vi.fn<() => Promise<ChatRow[]>>(),
}));
vi.mock("./api", () => api);

// Labs → Desktop companion, for the left column's companion card.
const desk = vi.hoisted(() => ({
  desktopNyxGet: vi.fn(() => Promise.resolve({ enabled: false, undocked: false, outfit: null, outfits: [] })),
  desktopNyxUndock: vi.fn(() => Promise.resolve({ enabled: true, undocked: true, outfit: null, outfits: [] })),
  desktopNyxDock: vi.fn(),
  desktopNyxSetOutfit: vi.fn(),
  onDesktopNyx: vi.fn(() => Promise.resolve(() => {})),
}));
vi.mock("./desktopNyxApi", () => desk);
vi.mock("./transport", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./transport")>()),
  inShell: () => true,
}));

import { ChatLeft, ChatSide, ChatSnapshot, RECENT_EMPTY, recentChats } from "./ChatSide";
import { NyxDock } from "./NyxDock";
import { RailTodoPlan } from "./features/todos/TodoPlan";
import { RailProvider } from "./features/rail/RailContext";
import { NO_STEPS } from "./xp";

const XP = { level: 14, title: "Grinder", xp: 2340, nextLevelXp: 2600, frac: 0.9, today: 0, week: { days: [], streak: 0 } } as unknown as MissionPage["xp"];

const MISSION: MissionPage = {
  xp: XP,
  mission: {
    conversationId: "c1",
    title: "Diamond by Sunday",
    status: "active",
    done: 1,
    total: 3,
    canAccept: false,
    accepted: false,
    steps: [
      { id: "1", text: "Aim routine 12/20", status: "verified" },
      { id: "2", text: "Three ranked wins", status: "attempted" },
      { id: "3", text: "Skip this one", status: "cancelled" },
      { id: "4", text: "Review one replay", status: "pending" },
    ],
  } as unknown as MissionPage["mission"],
};

const PC_SLOT = {
  slot: "medium-1",
  size: "medium",
  module: "pc_loadout",
  name: "PC",
  purpose: "",
  refreshSecs: 5,
  tile: {
    kind: "view",
    view: {
      state: "ok",
      tag: null,
      text: { big: "92%", caption: "GPU 74° · driver latest", detail: null, tone: "normal" },
      rows: [
        { label: "GPU", value: "74°", tone: "warn", tap: null },
        { label: "Driver", value: "Latest", tone: "normal", tap: null },
        { label: "Memory", value: "32 GB", tone: "normal", tap: null },
      ],
      progress: 92,
      buttons: [{ label: "Tune-up", action: { kind: "ask", ask: "Tune up my PC" }, primary: true }],
      tap: null,
      updatedMs: null,
    },
  },
};

const home = (slots: unknown[]) => ({ preset: "mission_control", xpBar: true, slots, xp: XP }) as unknown as HomePage;

/** A local wall-clock time as Unix ms, so a post's day is the same in every zone. */
function at(y: number, m: number, d: number, h = 12, min = 0, s = 0): number {
  return new Date(y, m - 1, d, h, min, s).getTime();
}

/** The frozen clock: 3:10 PM local on Oct 26, 2026. */
const NOW = at(2026, 10, 26, 15, 10);

function pulsePage(feed: { id: string; title: string; ago: string; createdAt: number }[], curated: number): PulsePage {
  return { feed, today: curated, note: "", ideas: [] } as unknown as PulsePage;
}

// The backend's curated count is 3 (all under 24 hours old); two are dated today.
const PULSE = pulsePage(
  [
    { id: "p1", title: "New GPU driver", ago: "2h ago", createdAt: at(2026, 10, 26, 13) },
    { id: "p2", title: "Season patch notes", ago: "3h ago", createdAt: at(2026, 10, 26, 12) },
    { id: "p3", title: "A third post", ago: "17h ago", createdAt: at(2026, 10, 25, 22) },
  ],
  3,
);

describe("ChatSide", () => {
  beforeEach(() => {
    api.getMission.mockReset().mockResolvedValue(MISSION);
    api.getHome.mockReset().mockResolvedValue(home([PC_SLOT]));
    api.getPcSnapshot.mockReset().mockResolvedValue(PC_SLOT.tile.view as unknown as TileView);
    api.getPulse.mockReset().mockResolvedValue(PULSE);
    // Only the date is frozen; timers stay real unless a test fakes them too.
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(NOW);
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("counts only posts dated today as new, not the backend's curated count", async () => {
    render(<ChatSide active pulse onOpen={() => {}} />);
    const pulse = await screen.findByRole("region", { name: "From Pulse" });
    expect(PULSE.today).toBe(3);
    expect(within(pulse).getByText("2 new")).toBeVisible();
    expect(within(pulse).queryByText("3 new")).toBeNull();
  });

  it("previews the grouped feed's first posts: today's ahead of an older one the backend ranked first", async () => {
    api.getPulse.mockResolvedValue(
      pulsePage(
        [
          { id: "old", title: "Late last night", ago: "16h ago", createdAt: at(2026, 10, 25, 23) },
          { id: "a", title: "This morning", ago: "6h ago", createdAt: at(2026, 10, 26, 9) },
          { id: "b", title: "Just now", ago: "1m ago", createdAt: at(2026, 10, 26, 15, 9) },
        ],
        3,
      ),
    );
    render(<ChatSide active pulse onOpen={() => {}} />);
    const pulse = await screen.findByRole("region", { name: "From Pulse" });
    expect(within(pulse).getByText("2 new")).toBeVisible();
    expect(within(pulse).getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "This morning6h ago",
      "Just now1m ago",
    ]);
  });

  it("with nothing posted today, still previews the feed but counts nothing as new", async () => {
    api.getPulse.mockResolvedValue(
      pulsePage(
        [
          { id: "y1", title: "Yesterday evening", ago: "20h ago", createdAt: at(2026, 10, 25, 19) },
          { id: "y2", title: "Yesterday night", ago: "16h ago", createdAt: at(2026, 10, 25, 23) },
          { id: "o1", title: "Two days back", ago: "2d ago", createdAt: at(2026, 10, 24, 12) },
        ],
        2,
      ),
    );
    render(<ChatSide active pulse onOpen={() => {}} />);
    const pulse = await screen.findByRole("region", { name: "From Pulse" });
    expect(within(pulse).getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "Yesterday night16h ago",
      "Yesterday evening20h ago",
    ]);
    expect(within(pulse).queryByText(/new$/)).toBeNull();
  });

  it("drops the new count at local midnight without waiting for a poll", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    vi.setSystemTime(at(2026, 10, 26, 23, 59, 40));
    render(<ChatSide active pulse onOpen={() => {}} />);
    const pulse = await screen.findByRole("region", { name: "From Pulse" });
    expect(within(pulse).getByText("2 new")).toBeVisible();
    const looks = api.getPulse.mock.calls.length;
    // Twenty-one seconds: past midnight, short of the 30 s poll.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(21_000);
    });
    expect(api.getPulse.mock.calls.length).toBe(looks);
    expect(within(pulse).queryByText(/new$/)).toBeNull();
    expect(within(pulse).getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "New GPU driver2h ago",
      "Season patch notes3h ago",
    ]);
  });

  it("recounts when the window regains focus on a later day", async () => {
    render(<ChatSide active pulse onOpen={() => {}} />);
    const pulse = await screen.findByRole("region", { name: "From Pulse" });
    expect(within(pulse).getByText("2 new")).toBeVisible();
    vi.setSystemTime(at(2026, 10, 28, 9));
    act(() => void window.dispatchEvent(new Event("focus")));
    expect(within(pulse).queryByText(/new$/)).toBeNull();
  });

  it("shows the open chat's mission, the PC and the newest two posts, each with a way to its page", async () => {
    const onOpen = vi.fn();
    render(<ChatSide active conversationId="c1" pulse onOpen={onOpen} />);
    const objectives = await screen.findByRole("region", { name: "Objectives" });
    expect(within(objectives).getByText("1 / 3")).toBeVisible();
    expect(within(objectives).getByText("Diamond by Sunday")).toBeVisible();
    expect(within(objectives).getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "Aim routine 12/20",
      "Three ranked wins",
      "Review one replay",
    ]);
    expect(api.getMission).toHaveBeenCalledWith("c1");

    const pc = await screen.findByRole("region", { name: "PC rig" });
    expect(within(pc).getByText("92%")).toBeVisible();
    expect(within(pc).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["GPU74°", "DriverLatest"]);
    // The Tune-up CTA stays on Home: amber is the chat's Send here.
    expect(within(pc).queryByRole("button", { name: "Tune-up" })).toBeNull();

    const pulse = await screen.findByRole("region", { name: "From Pulse" });
    expect(within(pulse).getByText("2 new")).toBeVisible();
    expect(within(pulse).getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "New GPU driver2h ago",
      "Season patch notes3h ago",
    ]);

    await userEvent.click(within(objectives).getByRole("button", { name: "Open Objectives" }));
    await userEvent.click(within(pc).getByRole("button", { name: "Open Home" }));
    await userEvent.click(within(pulse).getByRole("button", { name: "Open Pulse" }));
    expect(onOpen.mock.calls).toEqual([["objectives"], ["home"], ["pulse"]]);
  });

  it("hides empty Objectives filler when there is no mission, and shows this PC without reading Home", async () => {
    api.getMission.mockResolvedValue({ mission: null, xp: XP });
    api.getHome.mockResolvedValue(home([]));
    render(<ChatSide active pulse onOpen={() => {}} />);
    await screen.findByRole("region", { name: "From Pulse" });
    // Empty Objectives filler stays out of the rail when nothing is active.
    expect(screen.queryByRole("region", { name: "Objectives" })).toBeNull();
    // The PC card is this PC's own tile, whether or not Home holds it.
    // Its duplicate caption stays hidden when rows already show those metrics.
    const pc = await screen.findByRole("region", { name: "PC rig" });
    expect(within(pc).getByText("92%")).toBeVisible();
    expect(within(pc).getByText("74°")).toBeVisible();
    expect(within(pc).getByText("Latest")).toBeVisible();
    expect(within(pc).queryByText("GPU 74° · driver latest")).toBeNull();
    expect(api.getPcSnapshot).toHaveBeenCalledTimes(1);
    expect(api.getHome).not.toHaveBeenCalled();
  });

  it("shows the PC rig caption when no detail rows are present", async () => {
    api.getMission.mockResolvedValue({ mission: null, xp: XP });
    api.getPcSnapshot.mockResolvedValue({
      ...(PC_SLOT.tile.view as TileView),
      rows: [],
    });
    render(<ChatSide active pulse={false} onOpen={() => {}} />);
    const pc = await screen.findByRole("region", { name: "PC rig" });
    expect(within(pc).getByText("GPU 74° · driver latest")).toBeVisible();
  });

  it("a paired browser takes the PC card from the host's Home, and none when Home lacks it", async () => {
    const { unmount } = render(<ChatSide active pulse remote onOpen={() => {}} />);
    const pc = await screen.findByRole("region", { name: "PC rig" });
    expect(within(pc).getByText("92%")).toBeVisible();
    expect(api.getHome).toHaveBeenCalledWith(undefined);
    unmount();
    api.getHome.mockResolvedValue(home([]));
    render(<ChatSide active pulse remote onOpen={() => {}} />);
    await screen.findByRole("region", { name: "From Pulse" });
    await act(async () => {});
    expect(screen.queryByRole("region", { name: "PC rig" })).toBeNull();
    expect(api.getPcSnapshot).not.toHaveBeenCalled();
    expect(desk.desktopNyxGet).not.toHaveBeenCalled();
  });

  it("leaves the PC card out on a phone, which has no PC to show", async () => {
    api.getPcSnapshot.mockResolvedValue({ ...(PC_SLOT.tile.view as unknown as TileView), state: "unsupported" });
    render(<ChatSide active pulse onOpen={() => {}} />);
    await screen.findByRole("region", { name: "From Pulse" });
    await act(async () => {});
    expect(api.getPcSnapshot).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("region", { name: "PC rig" })).toBeNull();
  });

  it("reads no Pulse where the app has none, and nothing while Chat is hidden", async () => {
    vi.useFakeTimers();
    const { rerender } = render(<ChatSide active={false} pulse={false} onOpen={() => {}} />);
    render(<ChatSide active={false} pulse={false} remote onOpen={() => {}} />);
    // Let a read that a hidden column wrongly starts land, and a poll tick pass.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(31_000);
    });
    vi.useRealTimers();
    expect(api.getMission).not.toHaveBeenCalled();
    expect(api.getHome).not.toHaveBeenCalled();
    expect(api.getPcSnapshot).not.toHaveBeenCalled();
    rerender(<ChatSide active pulse={false} onOpen={() => {}} />);
    await screen.findByRole("region", { name: "Objectives" });
    expect(api.getPulse).not.toHaveBeenCalled();
    expect(screen.queryByRole("region", { name: "From Pulse" })).toBeNull();
  });

  it("leaves a card out when its read fails", async () => {
    api.getMission.mockRejectedValue(new Error("refused"));
    api.getPulse.mockRejectedValue(new Error("refused"));
    render(<ChatSide active pulse onOpen={() => {}} />);
    await screen.findByRole("region", { name: "PC rig" });
    expect(screen.queryByRole("region", { name: "Objectives" })).toBeNull();
    expect(screen.queryByRole("region", { name: "From Pulse" })).toBeNull();
  });

  it("drops the PC card when this PC's read starts failing", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      render(<ChatSide active pulse={false} onOpen={() => {}} />);
      expect(await screen.findByRole("region", { name: "PC rig" })).toBeVisible();
      api.getPcSnapshot.mockRejectedValue(new Error("refused"));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(30_000);
      });
      expect(api.getPcSnapshot).toHaveBeenCalledTimes(2);
      expect(screen.queryByRole("region", { name: "PC rig" })).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it.each([320, 180])("places an active Plan between Nyx and Objectives in a %ipx rail", async (width) => {
    const plan = [{ id: "1", content: "Fix the parser", status: "in_progress" }];
    const view = (todos: typeof plan) => (
      <RailProvider className="chat-side" bounds={{ width, height: 1400 }}>
        <RailTodoPlan todos={todos} conversationId="c1" />
        <ChatSide active conversationId="c1" pulse onOpen={() => {}} />
        <NyxDock url="/nyx.jpg" mood="hanging-out" />
      </RailProvider>
    );
    const { container, rerender } = render(view(plan));
    await screen.findByRole("region", { name: "From Pulse" });
    await screen.findByRole("region", { name: "Objectives" });
    await screen.findByRole("region", { name: "PC rig" });
    const ordered = () =>
      Array.from(container.querySelectorAll<HTMLElement>("[data-rail-card]"))
        .sort((a, b) => Number(a.style.order) - Number(b.style.order))
        .map((el) => el.getAttribute("aria-label"));

    await act(async () => {});
    expect(ordered()).toEqual(["Nyx", "Agent plan", "Objectives", "PC rig", "From Pulse"]);

    rerender(view([]));
    await act(async () => {});
    expect(ordered()).toEqual(["Nyx", "Objectives", "PC rig", "From Pulse"]);
  });

  it("drops overflowing From Pulse cleanly under calibrated 900px wide and 700px narrow heights when NyxDock is present", async () => {
    const { rerender } = render(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 814 }}>
        <NyxDock url="/nyx.jpg" mood="hanging-out" />
        <ChatSide active conversationId="c1" pulse onOpen={() => {}} />
      </RailProvider>,
    );
    expect(await screen.findByRole("region", { name: "Objectives" })).toBeVisible();
    expect(await screen.findByRole("region", { name: "PC rig" })).toBeVisible();
    expect(screen.getByRole("complementary", { name: "Nyx" })).toBeVisible();
    expect(screen.queryByRole("region", { name: "From Pulse" })).toBeNull();

    rerender(
      <RailProvider className="chat-side" bounds={{ width: 180, height: 626 }}>
        <NyxDock url="/nyx.jpg" mood="hanging-out" />
        <ChatSide active conversationId="c1" pulse onOpen={() => {}} />
      </RailProvider>,
    );
    expect(await screen.findByRole("region", { name: "Objectives" })).toBeVisible();
    expect(await screen.findByRole("region", { name: "PC rig" })).toBeVisible();
    expect(screen.queryByRole("region", { name: "From Pulse" })).toBeNull();
  });
});

const chat = (id: string, title: string, updated: number, extra: Partial<ChatRow> = {}): ChatRow => ({
  id,
  title,
  created: 0,
  updated,
  ...extra,
});

describe("Objectives beside chat", () => {
  beforeEach(() => {
    for (const fn of Object.values(desk)) fn.mockClear();
    api.getMission.mockReset().mockResolvedValue(MISSION);
    api.getPcSnapshot.mockReset().mockResolvedValue(PC_SLOT.tile.view as TileView);
    api.getPulse.mockReset().mockResolvedValue(PULSE);
    api.listChats
      .mockReset()
      .mockResolvedValue([
        chat("main", "Main", 900, { main: true }),
        chat("c1", "Open", 800),
        chat("c2", "Fan curve tweak", 300),
        chat("c3", "Backlog sort", 700, { pinned: true }),
        chat("c4", "  ", 500),
      ]);
  });

  it("lists the objective's steps with the current one marked and done ones struck", async () => {
    render(<ChatLeft active conversationId="c1" onOpen={() => {}} onOpenChat={() => {}} />);
    const steps = await screen.findByRole("region", { name: "Steps" });
    const items = await within(steps).findAllByRole("listitem");
    expect(items.map((li) => li.textContent)).toEqual(["Aim routine 12/20", "Three ranked wins", "Review one replay"]);
    expect(items.map((li) => li.getAttribute("aria-current"))).toEqual([null, "step", null]);
    expect(items.map((li) => li.className)).toEqual(["done", "current", ""]);
    expect(within(steps).getByText("1 / 3")).toBeVisible();
    expect(within(steps).getByText("Diamond by Sunday")).toBeVisible();
    expect(api.getMission).toHaveBeenCalledWith("c1");
  });

  it("lists other chats newest first, without the open one or Main, and opens a pick", async () => {
    const onOpenChat = vi.fn();
    render(<ChatLeft active conversationId="c1" onOpen={() => {}} onOpenChat={onOpenChat} />);
    const recent = await screen.findByRole("region", { name: "Recent chats" });
    const rows = await within(recent).findAllByRole("button");
    expect(rows.map((b) => b.textContent)).toEqual(["Backlog sort", "Untitled chat", "Fan curve tweak"]);
    await userEvent.click(rows[0]);
    expect(onOpenChat).toHaveBeenCalledWith("c3");
  });

  it("keeps five recent chats at most", () => {
    const rows = Array.from({ length: 8 }, (_, i) => chat(`r${i}`, `Chat ${i}`, i));
    expect(recentChats(rows, "r7").map((r) => r.id)).toEqual(["r6", "r5", "r4", "r3", "r2"]);
  });

  it("lists a chat with a project attached beside Chat like any other", () => {
    const rows = [
      chat("c1", "Hangout", 300),
      chat("c2", "Fix the build", 200, { project: "grokhub" }),
      chat("c3", "Also hangout", 100),
    ];
    expect(recentChats(rows, undefined).map((r) => r.id)).toEqual(["c1", "c2", "c3"]);
  });

  it("says so when there is no objective or no other chat", async () => {
    api.getMission.mockResolvedValue({ xp: XP, mission: null });
    api.listChats.mockResolvedValue([chat("c1", "Open", 800)]);
    const onOpen = vi.fn();
    render(<ChatLeft active conversationId="c1" onOpen={onOpen} onOpenChat={() => {}} />);
    expect(await screen.findByText(NO_STEPS)).toBeVisible();
    expect(await screen.findByText(RECENT_EMPTY)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Open Objectives" }));
    expect(onOpen).toHaveBeenCalledWith("objectives");
  });

  it("shows no companion card while Labs → Desktop companion is off", async () => {
    render(<ChatLeft active conversationId="c1" onOpen={() => {}} onOpenChat={() => {}} />);
    await screen.findByRole("region", { name: "Steps" });
    await act(async () => {});
    expect(screen.queryByRole("region", { name: "Nyx" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Put her on the desktop" })).toBeNull();
  });

  it("shows the companion card with its controls when Labs → Desktop companion is on", async () => {
    desk.desktopNyxGet.mockResolvedValueOnce({ enabled: true, undocked: false, outfit: null, outfits: [] });
    render(<ChatLeft active conversationId="c1" onOpen={() => {}} onOpenChat={() => {}} />);
    const card = await screen.findByRole("region", { name: "Nyx" });
    expect(screen.getByRole("complementary", { name: "Objectives" })).toContainElement(card);
    await userEvent.click(within(card).getByRole("button", { name: "Put her on the desktop" }));
    expect(desk.desktopNyxUndock).toHaveBeenCalledTimes(1);
    expect(await within(card).findByRole("button", { name: "Bring her back" })).toBeVisible();
    expect(within(card).getByLabelText("Outfit")).toHaveValue("");
  });

  it("shows the companion card on the way back once the Lab is turned on", async () => {
    const left = (active: boolean) => (
      <ChatLeft active={active} conversationId="c1" onOpen={() => {}} onOpenChat={() => {}} />
    );
    const view = render(left(true));
    await screen.findByRole("region", { name: "Steps" });
    await act(async () => {});
    expect(screen.queryByRole("region", { name: "Nyx" })).toBeNull();

    // Off to Settings → Labs, where Desktop companion is turned on.
    view.rerender(left(false));
    desk.desktopNyxGet.mockResolvedValueOnce({ enabled: true, undocked: false, outfit: null, outfits: [] });
    view.rerender(left(true));
    const card = await screen.findByRole("region", { name: "Nyx" });
    expect(within(card).getByRole("button", { name: "Put her on the desktop" })).toBeVisible();
    expect(desk.desktopNyxGet).toHaveBeenCalledTimes(2);
  });

  it("reads nothing while Chat is hidden", async () => {
    render(<ChatLeft active={false} conversationId="c1" onOpen={() => {}} onOpenChat={() => {}} />);
    render(<ChatSnapshot active={false} onOpen={() => {}} />);
    await act(async () => {});
    expect(api.getMission).not.toHaveBeenCalled();
    expect(api.listChats).not.toHaveBeenCalled();
    expect(api.getPcSnapshot).not.toHaveBeenCalled();
  });

  it("shows three readings from this PC, the main one first", async () => {
    const onOpen = vi.fn();
    render(<ChatSnapshot active onOpen={onOpen} />);
    const snap = await screen.findByRole("complementary", { name: "Snapshot" });
    const tiles = within(snap).getAllByRole("listitem");
    expect(tiles.map((li) => li.textContent)).toEqual(["92%GPU 74° · driver latest", "74°GPU", "LatestDriver"]);
    expect(tiles[0]).toHaveClass("lead");
    expect(within(tiles[1]).getByText("74°")).toHaveClass("tone-warn");
    await userEvent.click(within(snap).getByRole("button", { name: "Open Home" }));
    expect(onOpen).toHaveBeenCalledWith("home");
  });

  it("shows no snapshot on a phone or when the read fails", async () => {
    api.getPcSnapshot.mockResolvedValue({ ...(PC_SLOT.tile.view as TileView), state: "unsupported" });
    const { unmount } = render(<ChatSnapshot active onOpen={() => {}} />);
    await act(async () => {});
    expect(screen.queryByRole("complementary", { name: "Snapshot" })).toBeNull();
    unmount();
    api.getPcSnapshot.mockRejectedValue(new Error("no"));
    render(<ChatSnapshot active onOpen={() => {}} />);
    await act(async () => {});
    expect(screen.queryByRole("complementary", { name: "Snapshot" })).toBeNull();
    expect(api.getPcSnapshot).toHaveBeenCalledTimes(2);
  });

  it("mounts ChatSide and ChatSnapshot together with 1 getPcSnapshot call, not 2", async () => {
    render(
      <>
        <ChatSide active conversationId="c1" pulse={false} onOpen={() => {}} />
        <ChatSnapshot active onOpen={() => {}} />
      </>,
    );
    await screen.findByRole("region", { name: "PC rig" });
    await screen.findByRole("complementary", { name: "Snapshot" });
    expect(api.getPcSnapshot).toHaveBeenCalledTimes(1);
  });

  it("mounts ChatLeft and ChatSide together with 1 getMission call, not 2", async () => {
    render(
      <>
        <ChatLeft active conversationId="c1" onOpen={() => {}} onOpenChat={() => {}} />
        <ChatSide active conversationId="c1" pulse={false} onOpen={() => {}} />
      </>,
    );
    expect(await screen.findAllByText("Diamond by Sunday")).toHaveLength(2);
    expect(api.getMission).toHaveBeenCalledTimes(1);
  });

  it("clears the previous chat's objectives immediately when conversationId changes", async () => {
    let resolveNext!: (page: MissionPage) => void;
    const { rerender } = render(<ChatSide active conversationId="c1" pulse={false} onOpen={() => {}} />);
    expect(await screen.findByText("Diamond by Sunday")).toBeVisible();

    api.getMission.mockImplementation(
      () =>
        new Promise<MissionPage>((resolve) => {
          resolveNext = resolve;
        }),
    );
    rerender(<ChatSide active conversationId="c2" pulse={false} onOpen={() => {}} />);
    expect(screen.queryByText("Diamond by Sunday")).toBeNull();
    expect(screen.queryByRole("region", { name: "Objectives" })).toBeNull();

    await act(async () => {
      resolveNext({
        xp: XP,
        mission: { ...MISSION.mission!, conversationId: "c2", title: "Finish raid", steps: [{ id: "1", text: "Clear wing", status: "pending" }] },
      } as unknown as MissionPage);
    });
    expect(await screen.findByText("Finish raid")).toBeVisible();
  });

  it("keeps showing loaded cards when a periodic poll fails transiently", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      render(<ChatSide active conversationId="c1" pulse onOpen={() => {}} />);
      expect(await screen.findByRole("region", { name: "Objectives" })).toBeVisible();
      expect(await screen.findByRole("region", { name: "From Pulse" })).toBeVisible();

      api.getMission.mockRejectedValue(new Error("temporary blip"));
      api.getPulse.mockRejectedValue(new Error("temporary blip"));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(30_000);
      });
      expect(screen.getByRole("region", { name: "Objectives" })).toBeVisible();
      expect(screen.getByRole("region", { name: "From Pulse" })).toBeVisible();
    } finally {
      vi.useRealTimers();
    }
  });

  it("syncs ChatSide Objectives and ChatLeft immediately on live plan updates without waiting for the 30s poll", async () => {
    const { dismissPlan, publishLiveTodos, resetPlanStore } = await import("./features/todos/planStore");
    resetPlanStore();
    try {
      vi.useFakeTimers({ shouldAdvanceTime: true });
      api.getMission.mockResolvedValue({
        xp: XP,
        mission: {
          ...MISSION.mission!,
          done: 0,
          total: 4,
          steps: [
            { id: "1", text: "Find card", status: "planned" },
            { id: "2", text: "Read card", status: "planned" },
            { id: "3", text: "Implement", status: "planned" },
            { id: "4", text: "Update card", status: "planned" },
          ],
        },
      } as unknown as MissionPage);
      render(
        <>
          <ChatLeft active conversationId="c1" onOpen={() => {}} onOpenChat={() => {}} />
          <ChatSide active conversationId="c1" pulse={false} onOpen={() => {}} />
        </>,
      );
      expect(await screen.findAllByText("0 / 4")).toHaveLength(2);
      const callsBefore = api.getMission.mock.calls.length;

      await act(async () => {
        publishLiveTodos("c1", [
          { id: "1", content: "Find card", status: "completed" },
          { id: "2", content: "Read card", status: "completed" },
          { id: "3", content: "Implement", status: "in_progress" },
          { id: "4", content: "Update card", status: "pending" },
        ]);
      });
      expect(screen.getAllByText("2 / 4")).toHaveLength(2);
      expect(api.getMission).toHaveBeenCalledTimes(callsBefore);

      // Completed 4/4 remains visible while owning plan is visible, then hides on dismiss.
      await act(async () => {
        publishLiveTodos("c1", [
          { id: "1", content: "Find card", status: "completed" },
          { id: "2", content: "Read card", status: "completed" },
          { id: "3", content: "Implement", status: "completed" },
          { id: "4", content: "Update card", status: "completed" },
        ]);
      });
      expect(screen.getAllByText("4 / 4")).toHaveLength(2);

      await act(async () => {
        dismissPlan("c1");
      });
      expect(screen.queryByRole("region", { name: "Objectives" })).toBeNull();
    } finally {
      resetPlanStore();
      vi.useRealTimers();
    }
  });

  it("suppresses Objectives completely and reclaims DOM space when matching the active Chat plan", async () => {
    const { ChatPlanContext } = await import("./features/todos/chatPlanContext");
    const { container } = render(
      <ChatPlanContext.Provider
        value={{
          conversationId: "c1",
          todos: [
            { id: "1", content: "Aim routine 12/20", status: "completed" },
            { id: "2", content: "Three ranked wins", status: "completed" },
            { id: "4", content: "Review one replay", status: "completed" },
          ],
          loading: false,
          planVisible: true,
          planDismissed: false,
          planInSummary: false,
          remote: false,
          running: false,
          linked: false,
          planMeta: {
            planId: "p1",
            conversationId: "c1",
            runId: "r1",
            activeRunId: "r1",
            origin: "user",
            state: "active",
            createdMs: 1,
            updatedMs: 2,
            revision: 1,
          },
        }}
      >
        <RailProvider className="chat-side" bounds={{ width: 320, height: 800 }}>
          <ChatSide active conversationId="c1" pulse onOpen={() => {}} />
        </RailProvider>
      </ChatPlanContext.Provider>,
    );
    await screen.findByRole("region", { name: "From Pulse" });
    // Even though the mission poll is stale (1/3 vs plan 3/3), the matching Objectives card is absent from DOM.
    expect(screen.queryByRole("region", { name: "Objectives" })).toBeNull();
    expect(container.querySelector('[aria-label="Objectives"]')).toBeNull();
  });

  it("waits while the same conversation's plan is loading, and shows only unmatched steps on partial overlap", async () => {
    const { ChatPlanContext } = await import("./features/todos/chatPlanContext");
    const basePlan = {
      conversationId: "c1",
      loading: true,
      todos: [],
      planVisible: false,
      planDismissed: false,
      planInSummary: false,
      remote: false,
      running: false,
      linked: false,
    };
    const { rerender } = render(
      <ChatPlanContext.Provider value={basePlan}>
        <ChatSide active conversationId="c1" pulse onOpen={() => {}} />
      </ChatPlanContext.Provider>,
    );
    await screen.findByRole("region", { name: "From Pulse" });
    expect(screen.queryByRole("region", { name: "Objectives" })).toBeNull();

    // Partial overlap: step 1 matches, steps 2 and 4 do not.
    rerender(
      <ChatPlanContext.Provider
        value={{
          ...basePlan,
          loading: false,
          planVisible: true,
          todos: [{ id: "1", content: "Aim routine 12/20", status: "in_progress" }],
        }}
      >
        <ChatSide active conversationId="c1" pulse onOpen={() => {}} />
      </ChatPlanContext.Provider>,
    );
    const objectives = await screen.findByRole("region", { name: "Objectives" });
    expect(within(objectives).queryByText("Aim routine 12/20")).toBeNull();
    expect(within(objectives).getByText("Three ranked wins")).toBeVisible();
    expect(within(objectives).getByText("Review one replay")).toBeVisible();

    // Remote mode keeps Objectives because the Plan widget is hidden in remote mode.
    rerender(
      <ChatPlanContext.Provider
        value={{
          ...basePlan,
          loading: false,
          planVisible: true,
          remote: true,
          todos: [
            { id: "1", content: "Aim routine 12/20", status: "completed" },
            { id: "2", content: "Three ranked wins", status: "completed" },
            { id: "4", content: "Review one replay", status: "completed" },
          ],
        }}
      >
        <ChatSide active conversationId="c1" pulse onOpen={() => {}} />
      </ChatPlanContext.Provider>,
    );
    const remoteObjectives = await screen.findByRole("region", { name: "Objectives" });
    expect(within(remoteObjectives).getByText("Aim routine 12/20")).toBeVisible();
  });

  it("keeps a dismissed plan's Objectives suppressed and keeps independent missions visible", async () => {
    const { ChatPlanContext } = await import("./features/todos/chatPlanContext");
    const dismissedTodos = [
      { id: "1", content: "Aim routine 12/20", status: "completed" },
      { id: "2", content: "Three ranked wins", status: "completed" },
      { id: "4", content: "Review one replay", status: "completed" },
    ];
    const { rerender } = render(
      <ChatPlanContext.Provider
        value={{
          conversationId: "c1",
          todos: [],
          dismissedTodos,
          loading: false,
          planVisible: false,
          planDismissed: true,
          planInSummary: false,
          remote: false,
          running: false,
          linked: false,
        }}
      >
        <ChatSide active conversationId="c1" pulse onOpen={() => {}} />
      </ChatPlanContext.Provider>,
    );
    await screen.findByRole("region", { name: "From Pulse" });
    expect(screen.queryByRole("region", { name: "Objectives" })).toBeNull();

    // Different conversation mission stays visible as an independent Objectives card.
    rerender(
      <ChatPlanContext.Provider
        value={{
          conversationId: "c2",
          todos: [{ id: "x", content: "Different chat step", status: "in_progress" }],
          loading: false,
          planVisible: true,
          planDismissed: false,
          planInSummary: false,
          remote: false,
          running: false,
          linked: false,
        }}
      >
        <ChatSide active conversationId="c2" pulse onOpen={() => {}} />
      </ChatPlanContext.Provider>,
    );
    // Re-mock mission as belonging to c1 while viewing c2.
    expect(screen.queryByRole("region", { name: "Objectives" })).toBeNull();
    api.getMission.mockResolvedValue({
      ...MISSION,
      mission: { ...MISSION.mission!, conversationId: "c1" },
    });
    rerender(
      <ChatPlanContext.Provider
        value={{
          conversationId: "c2",
          todos: [{ id: "x", content: "Different chat step", status: "in_progress" }],
          loading: false,
          planVisible: true,
          planDismissed: false,
          planInSummary: false,
          remote: false,
          running: false,
          linked: false,
        }}
      >
        <ChatSide active conversationId="c2" pulse onOpen={() => {}} />
      </ChatPlanContext.Provider>,
    );
    expect(await screen.findByRole("region", { name: "Objectives" })).toBeVisible();
  });

  it("replaces duplicate Objectives with TodoPlan inside ChatLeft while keeping Recent chats", async () => {
    const { ChatPlanContext } = await import("./features/todos/chatPlanContext");
    api.listChats.mockResolvedValue([chat("c-other", "Saved chat", NOW)]);
    const onOpen = vi.fn();
    render(
      <ChatPlanContext.Provider
        value={{
          conversationId: "c1",
          todos: [
            { id: "1", content: "Aim routine 12/20", status: "completed" },
            { id: "2", content: "Three ranked wins", status: "in_progress" },
            { id: "4", content: "Review one replay", status: "pending" },
          ],
          loading: false,
          planVisible: true,
          planDismissed: false,
          planInSummary: false,
          remote: false,
          running: true,
          linked: false,
          onOpenObjectives: () => onOpen("objectives"),
        }}
      >
        <ChatLeft active conversationId="c1" onOpen={onOpen} onOpenChat={() => {}} />
      </ChatPlanContext.Provider>,
    );
    expect(await screen.findByText("Saved chat")).toBeVisible();
    expect(screen.getByRole("region", { name: "Agent plan" })).toBeVisible();
    expect(screen.queryByRole("region", { name: "Objectives" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Open Objectives" }));
    expect(onOpen).toHaveBeenCalledWith("objectives");
  });
});
