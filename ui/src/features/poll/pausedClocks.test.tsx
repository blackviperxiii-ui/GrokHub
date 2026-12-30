import { act, fireEvent, render, screen } from "@testing-library/react";
import type { ReactElement } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ActivityItem } from "../../activity";
import type { BoardPage, Queue, QueueTask } from "../../api";
import type { HomeCenterSnapshot } from "../home-center/api";
import type { TraceItem } from "../trace-tree/trace";

const api = vi.hoisted(() => ({
  getQueue: vi.fn(),
  getTaskDetail: vi.fn(),
  onTasksChanged: vi.fn(),
  getWorkboard: vi.fn(),
  workboardStamp: vi.fn(),
  pulseSaved: vi.fn(),
  claudePlanStatus: vi.fn(),
  claudePlanChats: vi.fn(),
}));
vi.mock("../../api", async (importOriginal) => ({ ...(await importOriginal<object>()), ...api }));

import { ActivityDock } from "../../ActivityDock";
import { ClaudePlanCard } from "../../ClaudePlan";
import { HelperStrip } from "../../HelperStrip";
import { SavedPage } from "../../SavedPage";
import { Workboard } from "../../Workboard";
import { HomeCommandCenter } from "../home-center/HomeCommandCenter";
import { TraceTree } from "../trace-tree/TraceTree";

const START = 1_800_000_000_000;
const MINUTE = 60_000;

function setVisibility(state: DocumentVisibilityState) {
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => state });
  Object.defineProperty(document, "hidden", { configurable: true, get: () => state === "hidden" });
  document.dispatchEvent(new Event("visibilitychange"));
}

const show = (state: DocumentVisibilityState) => act(async () => setVisibility(state));
const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

const THOUGHT: TraceItem[] = [{ kind: "thought", text: "Weigh it up.", startedAt: START }];
const trace = (live: boolean) => (
  <TraceTree items={THOUGHT} fold="minimized" live={live} active={live} onFold={() => {}} />
);

const helpers = (live: boolean): Queue => {
  const task: QueueTask = {
    id: "s1",
    title: "Helper s1",
    status: live ? "running" : "done",
    live,
    model: "grok-4",
    progress: { steps: 3, lastStep: "read", tokens: 900, seconds: 0 },
  };
  return { todos: [], tasks: [task] };
};

const FINISHED: ActivityItem = {
  key: "chat:shell-1",
  kind: "chat",
  title: "Build summary",
  status: "done",
  detail: "Reply finished",
  steps: 2,
  at: START,
};

const HOME: HomeCenterSnapshot = {
  version: 1,
  updatedAtMs: START,
  stale: false,
  payload: {
    needsAttention: {
      total: 0,
      counts: { decisions: 0, workboard: 0, openLoops: 0, helperQuestions: 0, printerAlerts: 0 },
      items: [],
    },
    live: { activeCount: 0, printers: [], bgRuns: { liveCount: 0, jobs: [] }, routines: [] },
    whatsNew: {
      items: [],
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
};

const BOARD: BoardPage = {
  columns: [],
  archived: [
    {
      id: "w-1",
      title: "Write release notes",
      detail: "",
      notes: "",
      priority: "",
      fresh: false,
      report: "",
      result: "",
      owner: "You",
      kind: null,
      leftOff: null,
      steps: [],
      checkpoint: null,
      progress: [0, 0],
      canResume: false,
      running: false,
      chat: null,
      updatedMs: START,
      archivedMs: START,
      queued: null,
      flow: null,
      userSteps: false,
      stepsText: "",
      dueAt: null,
    },
  ],
  stamp: 1,
  swept: null,
  queueNote: null,
};

type Clock = {
  name: string;
  ui: ReactElement;
  /** Runs after the first render, to reach the text the clock drives. */
  open?: () => void;
  /** One tick of this component's clock. */
  every: number;
  /** What the clock shows at `START`, and after 20 minutes. */
  before: string | RegExp;
  /** `null` when the text leaves the page by then. */
  after: string | RegExp | null;
};

const CLOCKS: Clock[] = [
  { name: "TraceTree", ui: trace(true), every: 1000, before: "Weigh it up.", after: "20m 0s" },
  { name: "HelperStrip", ui: <HelperStrip conversationId="c1" />, every: 1000, before: "Total 0s", after: "Total 20m 0s" },
  {
    name: "ActivityDock",
    ui: <ActivityDock items={[FINISHED]} onOpenChat={() => {}} onOpenAutomations={() => {}} />,
    every: 30_000,
    before: "1 done",
    after: null,
  },
  {
    name: "HomeCommandCenter",
    ui: (
      <HomeCommandCenter
        snapshot={HOME}
        refreshing={false}
        activity={[FINISHED]}
        remote={false}
        printLab
        onDeepLink={() => {}}
        onAsk={() => {}}
        onAskNow={() => {}}
        onResumeRun={() => {}}
        onReload={() => {}}
      />
    ),
    every: 30_000,
    before: /^done · /,
    after: null,
  },
  {
    name: "Workboard",
    ui: <Workboard onWork={() => {}} />,
    open: () => fireEvent.click(screen.getByRole("button", { name: "Archived (1)" })),
    every: MINUTE,
    before: "Archived just now",
    after: "Archived 20m ago",
  },
  {
    name: "SavedPage",
    ui: <SavedPage onError={() => {}} onDiscuss={() => {}} />,
    every: MINUTE,
    before: "Saved just now",
    after: "Saved 20 min ago",
  },
  {
    name: "ClaudePlanCard",
    ui: <ClaudePlanCard />,
    every: MINUTE,
    before: /5-hour limit reached/,
    after: null,
  },
];

function expectAfter({ before, after }: Clock) {
  if (after === null) expect(screen.queryByText(before)).not.toBeInTheDocument();
  else expect(screen.getByText(after)).toBeInTheDocument();
}

describe("clocks pause while the window is hidden", () => {
  let tasksChanged: ((conversationId: string) => void) | undefined;

  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(START);
    window.localStorage.clear();
    setVisibility("visible");
    api.getQueue.mockResolvedValue(helpers(true));
    api.getTaskDetail.mockResolvedValue({ steps: [], result: "" });
    api.onTasksChanged.mockImplementation((handler: (conversationId: string) => void) => {
      tasksChanged = handler;
      return Promise.resolve(() => {});
    });
    api.getWorkboard.mockResolvedValue(BOARD);
    api.workboardStamp.mockResolvedValue(1);
    api.pulseSaved.mockResolvedValue([
      { title: "Saved find", url: "https://example.com/a", sourceName: "Example", summary: "", because: null, savedMs: START },
    ]);
    api.claudePlanStatus.mockResolvedValue({ state: "plan", version: "2.1.300" });
    api.claudePlanChats.mockResolvedValue({
      allowed: true,
      chats: [],
      headroom: { window: "five_hour", usedPct: 100, resetsAt: START / 1000 + 600, limited: true, seenAt: START / 1000 },
    });
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.clearAllMocks();
    setVisibility("visible");
  });

  it.each(CLOCKS)("$name holds its time while hidden, then catches up at once", async (clock) => {
    const view = render(clock.ui);
    await pass(0);
    clock.open?.();
    expect(screen.getByText(clock.before)).toBeInTheDocument();

    await show("hidden");
    expect(vi.getTimerCount()).toBe(0);
    const held = view.container.textContent;
    await pass(20 * MINUTE);
    expect(view.container.textContent).toBe(held);

    await show("visible");
    expectAfter(clock);
    view.unmount();
    expect(vi.getTimerCount()).toBe(0);
  });

  it.each(CLOCKS)("$name catches up when it opened while hidden", async (clock) => {
    setVisibility("hidden");
    render(clock.ui);
    await pass(0);
    clock.open?.();
    expect(vi.getTimerCount()).toBe(0);
    await pass(20 * MINUTE);
    expect(screen.getByText(clock.before)).toBeInTheDocument();

    await show("visible");
    expectAfter(clock);
  });

  it.each(CLOCKS)("$name still ticks while the window is visible", async (clock) => {
    render(clock.ui);
    await pass(0);
    clock.open?.();
    await pass(20 * MINUTE + clock.every - 1);
    expectAfter(clock);
  });

  it("TraceTree stops its 1-second clock when the turn moves on", async () => {
    const view = render(trace(true));
    expect(vi.getTimerCount()).toBe(1);
    view.rerender(trace(false));
    expect(vi.getTimerCount()).toBe(0);
  });

  it("HelperStrip runs its 1-second clock only while a helper is live", async () => {
    render(<HelperStrip conversationId="c1" />);
    await pass(0);
    expect(vi.getTimerCount()).toBe(1);

    api.getQueue.mockResolvedValue(helpers(false));
    await act(async () => tasksChanged?.("c1"));
    expect(screen.getByText("✓")).toBeInTheDocument();
    expect(vi.getTimerCount()).toBe(0);

    api.getQueue.mockResolvedValue(helpers(true));
    await act(async () => tasksChanged?.("c1"));
    await pass(3000);
    expect(screen.getByText("Total 3s")).toBeInTheDocument();
  });
});
