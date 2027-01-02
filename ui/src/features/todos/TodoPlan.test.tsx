import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { steerTask, stopTask, type TodoWire } from "../../api";
import { RailProvider } from "../rail/RailContext";
import { ChatPlanContext, type ChatPlanContextValue } from "./chatPlanContext";
import {
  ChatPlanSummary,
  latchRailCompact,
  RailTodoPlan,
  TodoPlan,
  workOrderPhase,
} from "./TodoPlan";

vi.mock("../../api", () => ({
  sessionToggleTodo: vi.fn(),
  stopTask: vi.fn(),
  steerTask: vi.fn(),
}));

function rail(todos: TodoWire[], conversationId = "c1") {
  return (
    <RailProvider className="chat-side" bounds={{ width: 320, height: 800 }}>
      <RailTodoPlan todos={todos} conversationId={conversationId} />
    </RailProvider>
  );
}

const TODOS: TodoWire[] = [
  { id: "t1", content: "Inspect codebase", status: "completed", how: "rg search" },
  { id: "t2", content: "Wire TodoPlan component", status: "in_progress", how: "ui/src/features/todos" },
  { id: "t3", content: "Run full Vitest suite", status: "pending" },
];

function orders(phase: "queued" | "working" | "checking" | "done"): TodoWire[] {
  const status =
    phase === "queued" ? "pending" : phase === "done" ? "completed" : "in_progress";
  const verdict = phase === "checking" ? "checking" : phase === "done" ? "pass" : "pending";
  return [1, 2, 3].map((n) => ({
    id: `wo-${n}`,
    content: `Work order ${n}`,
    status,
    order: `Goal for order ${n}`,
    worker: `s${n}`,
    model: "grok-code-fast",
    rung: 1,
    findings: phase === "done" ? [`Report for order ${n}`] : [],
    verification: {
      checks: [`check-${n}-command`, `check-${n}-file`],
      verdict,
    },
  }));
}

describe("TodoPlan", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.clearAllMocks();
  });

  it("renders count, TodoProgress bar, muted how text, and toggles steps", () => {
    const onToggle = vi.fn();
    const onAddToBoard = vi.fn();
    render(
      <TodoPlan
        todos={TODOS}
        surface="pill"
        onToggle={onToggle}
        onAddToBoard={onAddToBoard}
      />,
    );

    expect(screen.getByText("1/3")).toBeVisible();
    expect(screen.getByRole("progressbar", { name: "Plan progress" })).toHaveAttribute("aria-valuenow", "33");
    expect(screen.getByText("ui/src/features/todos")).toBeVisible();

    fireEvent.click(screen.getByRole("checkbox", { name: "Wire TodoPlan component" }));
    expect(onToggle).toHaveBeenCalledWith(1, true);

    fireEvent.click(screen.getByRole("button", { name: "Add to board" }));
    expect(onAddToBoard).toHaveBeenCalledTimes(1);
  });

  it("names rows that wait or failed", () => {
    render(
      <TodoPlan
        todos={[
          { id: "a", content: "Pick a color", status: "waiting_user" },
          { id: "b", content: "Wait on CI", status: "waiting_external" },
          { id: "c", content: "Fix the parser", status: "failed" },
          { id: "d", content: "Ship docs", status: "pending" },
        ]}
        surface="pill"
      />,
    );

    expect(screen.getByText("0/4")).toBeVisible();
    expect(screen.getByText("Waiting on you")).toBeVisible();
    expect(screen.getByText("Waiting on others")).toBeVisible();
    expect(screen.getByText("Failed")).toBeVisible();
  });

  it("starts collapsed by default on non-Chat/non-Code inline surfaces", () => {
    render(<TodoPlan todos={TODOS} surface="inline" />);
    expect(screen.queryByRole("checkbox", { name: "Inspect codebase" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Show steps" }));
    expect(screen.getByRole("checkbox", { name: "Inspect codebase" })).toBeVisible();
  });

  it("renders a collapsed done summary with Mark done and expandable steps", () => {
    const doneTodos = TODOS.map((t) => ({ ...t, status: "completed" }));
    const onMarkDone = vi.fn();
    const { rerender } = render(
      <TodoPlan
        todos={doneTodos}
        surface="pill"
        planState="completed"
        summaryLabel="✓ Plan done · 3/3"
        onMarkDone={onMarkDone}
      />,
    );
    expect(screen.getByTestId("todo-plan-summary")).toBeVisible();
    expect(screen.queryByRole("checkbox", { name: "Inspect codebase" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Mark done" }));
    expect(onMarkDone).toHaveBeenCalledTimes(1);
    rerender(
      <TodoPlan
        todos={doneTodos}
        surface="pill"
        planState="completed"
        summaryLabel="✓ Plan done · 3/3"
        onMarkDone={onMarkDone}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "✓ Plan done · 3/3" }));
    expect(screen.getByRole("checkbox", { name: "Inspect codebase" })).toBeVisible();
  });

  it("keeps a completed plan on the Chat rail until Mark done", () => {
    const doneTodos = TODOS.map((t) => ({ ...t, status: "completed" }));
    const onCommentPlan = vi.fn();
    const { rerender } = render(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 800 }}>
        <RailTodoPlan todos={TODOS} conversationId="c1" />
      </RailProvider>,
    );
    expect(screen.getByRole("region", { name: "Agent plan" })).toBeVisible();

    rerender(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 800 }}>
        <RailTodoPlan todos={doneTodos} conversationId="c1" onCommentPlan={onCommentPlan} />
      </RailProvider>,
    );
    expect(screen.getByRole("region", { name: "Agent plan" })).toBeVisible();
    act(() => {
      vi.advanceTimersByTime(10_000);
    });
    expect(screen.getByRole("region", { name: "Agent plan" })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(onCommentPlan).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "Mark done" }));
    expect(screen.queryByRole("region", { name: "Agent plan" })).toBeNull();
  });

  it("opens a task detail window with Close and Comment", () => {
    const onComment = vi.fn();
    render(<TodoPlan todos={TODOS} surface="pill" onComment={onComment} />);
    fireEvent.click(screen.getByRole("button", { name: /Wire TodoPlan component/ }));
    const dialog = screen.getByRole("dialog", { name: "Details for Wire TodoPlan component" });
    expect(within(dialog).getByText("ui/src/features/todos")).toBeVisible();
    fireEvent.click(within(dialog).getByRole("button", { name: "Comment" }));
    expect(onComment).toHaveBeenCalledWith(TODOS[1]);
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog", { name: "Details for Wire TodoPlan component" })).toBeNull();
  });

  it("latches rail compact with hysteresis so small height changes do not flip the plan", () => {
    expect(latchRailCompact(false, 150, 120, 168)).toBe(false);
    expect(latchRailCompact(false, 110, 120, 168)).toBe(true);
    expect(latchRailCompact(true, 150, 120, 168)).toBe(true);
    expect(latchRailCompact(true, 180, 120, 168)).toBe(false);
  });

  it("keeps the rail plan up when the rail height changes", () => {
    const { rerender } = render(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 800 }}>
        <RailTodoPlan todos={TODOS} conversationId="c1" />
      </RailProvider>,
    );
    expect(screen.getByRole("region", { name: "Agent plan" })).toBeVisible();
    rerender(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 420 }}>
        <RailTodoPlan todos={TODOS} conversationId="c1" />
      </RailProvider>,
    );
    expect(screen.getByRole("region", { name: "Agent plan" })).toBeVisible();
    expect(screen.getByRole("checkbox", { name: "Wire TodoPlan component" })).toBeVisible();
  });

  it("AC-1: one Plan card shows three work-order rows through queued → working → checking → done", () => {
    const { rerender } = render(<TodoPlan todos={orders("queued")} surface="rail" conversationId="c1" />);
    const list = screen.getByRole("list", { name: "Work orders" });
    expect(within(list).getAllByTestId(/plan-row-/)).toHaveLength(3);
    expect(within(list).getAllByText("queued")).toHaveLength(3);

    rerender(<TodoPlan todos={orders("working")} surface="rail" conversationId="c1" />);
    expect(within(screen.getByRole("list", { name: "Work orders" })).getAllByText("working")).toHaveLength(3);

    rerender(<TodoPlan todos={orders("checking")} surface="rail" conversationId="c1" />);
    expect(within(screen.getByRole("list", { name: "Work orders" })).getAllByText("checking")).toHaveLength(3);

    rerender(<TodoPlan todos={orders("done")} surface="rail" conversationId="c1" />);
    expect(within(screen.getByRole("list", { name: "Work orders" })).getAllByText("done")).toHaveLength(3);
    expect(screen.getByText("3/3")).toBeVisible();
  });

  it("AC-2: expanding a work-order row shows the order, report and check results", () => {
    render(<TodoPlan todos={orders("done")} surface="rail" conversationId="c1" />);
    fireEvent.click(screen.getByRole("button", { name: "Show details for Work order 2" }));
    const detail = screen.getByTestId("plan-detail-wo-2");
    expect(within(detail).getByText(/Goal for order 2/)).toBeVisible();
    expect(within(detail).getByText("Report for order 2")).toBeVisible();
    expect(within(detail).getByText("check-2-command")).toBeVisible();
    expect(within(detail).getByText("check-2-file")).toBeVisible();
    expect(within(detail).getByText(/Checks \(pass\)/)).toBeVisible();
  });

  it("AC-3: stopped work-order rows show stopped after cancel", () => {
    const stopped = orders("working").map((t) => ({ ...t, status: "cancelled" }));
    render(<TodoPlan todos={stopped} surface="rail" conversationId="c1" />);
    expect(screen.getAllByText("Stopped")).toHaveLength(3);
  });

  it("AC-5: a stalled worker shows failed: stalled", () => {
    const stalled: TodoWire[] = [
      {
        id: "wo-1",
        content: "Stalled helper",
        status: "failed",
        worker: "s1",
        order: "Finish the parse",
        findings: ["failed: stalled", "got as far as the lexer"],
        verification: { checks: ["cargo test"], verdict: "fail" },
      },
    ];
    expect(workOrderPhase(stalled[0])).toBe("failed: stalled");
    render(<TodoPlan todos={stalled} surface="rail" conversationId="c1" />);
    expect(screen.getByText("failed: stalled")).toBeVisible();
  });

  it("keeps a plan with a failed or stopped helper in the rail", () => {
    for (const bad of ["failed", "cancelled"]) {
      const plan = orders("done").map((t, i) => (i === 1 ? { ...t, status: bad } : t));
      const { unmount } = render(rail(plan));
      act(() => {
        vi.advanceTimersByTime(10_000);
      });
      expect(screen.getByRole("region", { name: "Agent plan" })).toBeVisible();
      unmount();
    }
  });

  it("keeps a done plan up while a row is open", () => {
    render(rail(orders("done")));
    fireEvent.click(screen.getByRole("button", { name: "Show details for Work order 1" }));
    act(() => {
      vi.advanceTimersByTime(10_000);
    });
    expect(screen.getByTestId("plan-detail-wo-1")).toBeVisible();
    expect(screen.getByRole("dialog", { name: "Details for Work order 1" })).toBeVisible();
    expect(screen.getByRole("region", { name: "Agent plan" })).toBeVisible();
  });

  it("closes Steer when the helper finishes, and on Escape or Cancel", () => {
    const { rerender } = render(<TodoPlan todos={orders("working")} surface="rail" conversationId="c1" />);
    const openSteer = () => fireEvent.click(screen.getByRole("button", { name: "Steer Work order 1" }));
    const input = () => screen.queryByRole("textbox", { name: "What Work order 1 should do next" });

    openSteer();
    fireEvent.keyDown(input()!, { key: "Escape" });
    expect(input()).toBeNull();

    openSteer();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(input()).toBeNull();

    openSteer();
    fireEvent.change(input()!, { target: { value: "use the cache" } });
    rerender(<TodoPlan todos={orders("done")} surface="rail" conversationId="c1" />);
    expect(input()).toBeNull();
    expect(steerTask).not.toHaveBeenCalled();
  });

  it("drops the open row, Steer draft and error when the chat changes", async () => {
    vi.mocked(stopTask).mockRejectedValueOnce(new Error("helper is gone"));
    const { rerender } = render(<TodoPlan todos={orders("working")} surface="rail" conversationId="c1" />);
    fireEvent.click(screen.getByRole("button", { name: "Show details for Work order 2" }));
    fireEvent.click(screen.getByRole("button", { name: "Steer Work order 1" }));
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "half typed" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Stop Work order 3" }));
    });
    expect(screen.getByRole("alert")).toHaveTextContent("helper is gone");

    rerender(<TodoPlan todos={orders("working")} surface="rail" conversationId="c2" />);
    expect(screen.queryByTestId("plan-detail-wo-2")).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Steer Work order 1" }));
    expect(screen.getByRole("textbox")).toHaveValue("");
  });

  it("ignores repeat Stop and Steer clicks while a call is in flight", async () => {
    let finish!: () => void;
    vi.mocked(stopTask).mockReturnValueOnce(
      new Promise((resolve) => {
        finish = () => resolve({} as never);
      }),
    );
    render(<TodoPlan todos={orders("working")} surface="rail" conversationId="c1" />);
    const stop = screen.getByRole("button", { name: "Stop Work order 1" });
    fireEvent.click(stop);
    fireEvent.click(stop);
    expect(stopTask).toHaveBeenCalledTimes(1);
    expect(stop).toBeDisabled();
    expect(screen.getByRole("button", { name: "Steer Work order 1" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Stop Work order 2" })).toBeEnabled();

    await act(async () => {
      finish();
    });
    expect(stop).toBeEnabled();
  });

  it("shows the model without internal rung jargon", () => {
    render(<TodoPlan todos={orders("working")} surface="rail" conversationId="c1" />);
    expect(screen.getAllByText("grok-code-fast")).toHaveLength(3);
    expect(screen.queryByText(/rung/)).toBeNull();
  });

  it("renders each step title once per row, hides duplicate how text, and links checkbox via aria-labelledby", () => {
    const dupes: TodoWire[] = [
      {
        id: "s1",
        content: "Read the card",
        status: "in_progress",
        how: "  read   the CARD ",
      },
      {
        id: "s2",
        content: "Write the files",
        status: "pending",
        how: "Create index.ts",
      },
      {
        id: "s1",
        content: "Read the card",
        status: "completed",
        how: "  read   the CARD ",
      },
    ];
    render(<TodoPlan todos={dupes} surface="pill" conversationId="c1" />);
    const items = screen.getAllByRole("listitem");
    expect(items).toHaveLength(2);
    // Title appears only once in the row DOM (no duplicate hidden span or duplicate how).
    expect(within(items[0]).getAllByText("Read the card")).toHaveLength(1);
    const checkbox = within(items[0]).getByRole("checkbox", { name: "Read the card" });
    expect(checkbox).not.toHaveAttribute("aria-label");
    expect(checkbox).toHaveAttribute("aria-labelledby");
    expect(within(items[1]).getByText("Create index.ts")).toBeVisible();
  });

  it("renders Open Objectives and XpBar inside TodoPlan when provided and respects collapsed/omitFiller", async () => {
    const { ChatPlanSummary } = await import("./TodoPlan");
    const onOpenObjectives = vi.fn();
    const xp = {
      level: 7,
      title: "Builder",
      xp: 350,
      nextLevelXp: 500,
      frac: 0.7,
      today: 40,
      week: { days: [], streak: 2 },
    } as unknown as import("../../api").Xp;
    const { rerender } = render(
      <TodoPlan todos={TODOS} surface="rail" xp={xp} onOpenObjectives={onOpenObjectives} />,
    );
    expect(screen.getByRole("progressbar", { name: /Level 7/i })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Open Objectives" }));
    expect(onOpenObjectives).toHaveBeenCalledTimes(1);

    rerender(
      <TodoPlan todos={TODOS} surface="rail" xp={xp} omitFiller onOpenObjectives={onOpenObjectives} />,
    );
    expect(screen.queryByRole("progressbar", { name: /Level 7/i })).toBeNull();

    rerender(
      <ChatPlanSummary
        label="✓ Plan done · 3/3"
        expanded={false}
        onExpandedChange={() => {}}
        todos={TODOS.map((t) => ({ ...t, status: "completed" }))}
        surface="rail"
        xp={xp}
        onOpenObjectives={onOpenObjectives}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Open Objectives" }));
    expect(onOpenObjectives).toHaveBeenCalledTimes(2);
  });
});

const SAVE_ERROR = "Couldn't save. Try again.";
const UNSENT = "This helper stopped before your instructions were sent.";
const DONE: TodoWire[] = TODOS.map((t) => ({ ...t, status: "completed" }));

/** Working helpers, with the given 1-based helpers moved to `status`. */
function ended(status: string, ...helpers: number[]): TodoWire[] {
  return orders("working").map((t, i) => (helpers.includes(i + 1) ? { ...t, status } : t));
}

function typeSteer(helper: number, text: string) {
  fireEvent.click(screen.getByRole("button", { name: `Steer Work order ${helper}` }));
  fireEvent.change(screen.getByRole("textbox"), { target: { value: text } });
}

function plan(todos: TodoWire[], conversationId = "c1") {
  return <TodoPlan todos={todos} surface="rail" conversationId={conversationId} />;
}

function stubClipboard(writeText: (text: string) => Promise<void>) {
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
}

/** Mirrors how Chat hosts the rail plan: the live plan and its summary are separate components. */
function chatHost(todos: TodoWire[], over: Partial<ChatPlanContextValue> = {}) {
  const value: ChatPlanContextValue = {
    conversationId: "c1",
    todos,
    loading: false,
    planVisible: true,
    planDismissed: false,
    planInSummary: false,
    remote: false,
    running: true,
    linked: false,
    ...over,
  };
  return (
    <ChatPlanContext.Provider value={value}>
      <RailProvider className="chat-side" bounds={{ width: 320, height: 800 }}>
        {value.planVisible && value.planInSummary && (
          <section aria-label="Summary host">
            <ChatPlanSummary
              label="Plan stopped · 0/3"
              expanded={false}
              onExpandedChange={() => {}}
              todos={value.todos}
              conversationId={value.conversationId}
              surface="rail"
              markError={value.markDoneError}
            />
          </section>
        )}
        {value.planVisible && !value.planInSummary && (
          <RailTodoPlan todos={value.todos} conversationId={value.conversationId} onMarkDone={() => {}} />
        )}
      </RailProvider>
    </ChatPlanContext.Provider>
  );
}

describe("TodoPlan Mark done error", () => {
  it("shows the error under the header of a collapsed and an expanded plan until a retry", () => {
    const view = (error: string | null) => (
      <TodoPlan todos={DONE} surface="inline" onMarkDone={() => {}} markDoneError={error} />
    );
    const { rerender } = render(view(null));
    expect(screen.queryByRole("alert")).toBeNull();

    rerender(view(SAVE_ERROR));
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toBe("Couldn't save. Try again.");
    expect(alert.previousElementSibling).toContainElement(screen.getByRole("button", { name: "Show steps" }));

    fireEvent.click(screen.getByRole("button", { name: "Show steps" }));
    expect(screen.getByRole("checkbox", { name: "Inspect codebase" })).toBeVisible();
    expect(screen.getAllByRole("alert").map((a) => a.textContent)).toEqual(["Couldn't save. Try again."]);

    rerender(view(null));
    expect(screen.queryByRole("alert")).toBeNull();
    rerender(view(""));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("shows the error once in a summary, moving it into the full plan when expanded", () => {
    const view = (expanded: boolean) => (
      <ChatPlanSummary
        label="✓ Plan done · 3/3"
        expanded={expanded}
        onExpandedChange={() => {}}
        todos={DONE}
        surface="pill"
        markError={SAVE_ERROR}
      />
    );
    const { rerender } = render(view(false));
    expect(screen.getAllByRole("alert").map((a) => a.textContent)).toEqual(["Couldn't save. Try again."]);
    expect(screen.queryByTestId("todo-plan")).toBeNull();

    rerender(view(true));
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(within(screen.getByTestId("todo-plan")).getByRole("alert").textContent).toBe(
      "Couldn't save. Try again.",
    );
  });

  it("shows the error once through a plan that renders its own summary", () => {
    render(
      <TodoPlan
        todos={DONE}
        surface="rail"
        planState="completed"
        summaryLabel="✓ Plan done · 3/3"
        markDoneError={SAVE_ERROR}
      />,
    );
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "✓ Plan done · 3/3" }));
    expect(screen.getAllByRole("alert")).toHaveLength(1);
    expect(within(screen.getByTestId("todo-plan")).getByRole("alert").textContent).toBe(
      "Couldn't save. Try again.",
    );
  });

  it("shows Chat's error in the rail plan for the same chat only", () => {
    const { rerender } = render(chatHost(DONE, { markDoneError: SAVE_ERROR }));
    expect(within(screen.getByTestId("todo-plan")).getByRole("alert").textContent).toBe(
      "Couldn't save. Try again.",
    );
    rerender(
      <ChatPlanContext.Provider
        value={{
          conversationId: "c2",
          todos: DONE,
          loading: false,
          planVisible: true,
          planDismissed: false,
          planInSummary: false,
          remote: false,
          running: false,
          linked: false,
          markDoneError: SAVE_ERROR,
        }}
      >
        {rail(DONE)}
      </ChatPlanContext.Provider>,
    );
    expect(screen.getByTestId("todo-plan")).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("TodoPlan unsent Steer instructions", () => {
  afterEach(() => {
    vi.clearAllMocks();
    Reflect.deleteProperty(navigator, "clipboard");
  });

  it.each(["completed", "cancelled", "failed"])("keeps the exact draft when the helper is %s", (status) => {
    const { rerender } = render(plan(orders("working")));
    typeSteer(1, "  use the  cache ");
    rerender(plan(ended(status, 1)));
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.getByText(UNSENT)).toBeVisible();
    expect(screen.getByText("use the cache").textContent).toBe("  use the  cache ");
    expect(steerTask).not.toHaveBeenCalled();
  });

  it("copies the kept text and confirms on the button", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    stubClipboard(writeText);
    const { rerender } = render(plan(orders("working")));
    typeSteer(1, "use the cache");
    rerender(plan(ended("completed", 1)));
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Copy" }));
    });
    expect(writeText.mock.calls).toEqual([["use the cache"]]);
    expect(screen.getByRole("button", { name: "Copied" })).toBeVisible();
  });

  it("keeps the text and says so when copying fails", async () => {
    stubClipboard(() => Promise.reject(new Error("denied")));
    const { rerender } = render(plan(orders("working")));
    typeSteer(1, "use the cache");
    rerender(plan(ended("completed", 1)));
    fireEvent.click(screen.getByRole("button", { name: "Copy" }));
    expect(await screen.findByText("Couldn't copy. Select the text to copy it.")).toBeVisible();
    expect(screen.getByText("use the cache")).toBeVisible();
    expect(screen.getByRole("button", { name: "Copy" })).toBeVisible();
  });

  it("leaves focus alone and lets the keyboard reach Copy and Dismiss", async () => {
    const user = userEvent.setup();
    const { rerender } = render(plan(orders("working")));
    typeSteer(1, "use the cache");
    const other = screen.getByRole("button", { name: "Stop Work order 2" });
    other.focus();
    rerender(plan(ended("completed", 1)));
    expect(other).toHaveFocus();

    const copy = screen.getByRole("button", { name: "Copy" });
    for (let i = 0; i < 12 && document.activeElement !== copy; i += 1) await user.tab();
    expect(copy).toHaveFocus();
    await user.tab();
    expect(screen.getByRole("button", { name: "Dismiss" })).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(screen.queryByText(UNSENT)).toBeNull();
  });

  function twoKept() {
    const view = render(plan(orders("working")));
    typeSteer(1, "first draft");
    view.rerender(plan(ended("completed", 1)));
    typeSteer(2, "second draft");
    expect(screen.getByText("first draft")).toBeVisible();
    view.rerender(plan(ended("completed", 1, 2)));
    return view;
  }

  it("dismisses only the chosen message", () => {
    twoKept();
    const first = screen.getByRole("group", { name: /first draft/ });
    fireEvent.click(within(first).getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText("first draft")).toBeNull();
    expect(screen.getByText("second draft")).toBeVisible();
    expect(screen.getAllByText(UNSENT)).toHaveLength(1);
  });

  it("drops every kept message when the chat changes", () => {
    const { rerender } = twoKept();
    rerender(plan(ended("completed", 1, 2), "c2"));
    expect(screen.queryByText(UNSENT)).toBeNull();
    rerender(plan(ended("completed", 1, 2), "c1"));
    expect(screen.queryByText(UNSENT)).toBeNull();
  });

  it("drops an open draft when the chat changes, even if that helper is not running there", () => {
    const { rerender } = render(plan(orders("working")));
    typeSteer(1, "for the first chat");
    rerender(plan(orders("done"), "c2"));
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByText(UNSENT)).toBeNull();
    expect(screen.queryByText("for the first chat")).toBeNull();
  });

  it("shows nothing for a blank or cancelled draft", () => {
    const { rerender } = render(plan(orders("working")));
    typeSteer(1, "   ");
    rerender(plan(ended("completed", 1)));
    typeSteer(2, "cancelled draft");
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    typeSteer(3, "escaped draft");
    fireEvent.keyDown(screen.getByRole("textbox"), { key: "Escape" });
    rerender(plan(orders("done")));
    expect(screen.getByText("3/3")).toBeVisible();
    expect(screen.queryByText(UNSENT)).toBeNull();
  });

  it("shows nothing for instructions that were sent", async () => {
    vi.mocked(steerTask).mockResolvedValueOnce({} as never);
    const { rerender } = render(plan(orders("working")));
    typeSteer(1, "sent draft");
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send" }));
    });
    expect(steerTask).toHaveBeenCalledWith("c1", "s1", "sent draft");
    rerender(plan(orders("done")));
    expect(screen.queryByText(UNSENT)).toBeNull();
  });

  it.each([
    ["succeeds", 0],
    ["fails", 1],
  ])("waits for an in-flight send that %s after the helper ends", async (outcome, kept) => {
    let settle!: () => void;
    vi.mocked(steerTask).mockReturnValueOnce(
      new Promise((resolve, reject) => {
        settle = () => (outcome === "succeeds" ? resolve({} as never) : reject(new Error("gone")));
      }),
    );
    const { rerender } = render(plan(orders("working")));
    typeSteer(1, "late draft");
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    rerender(plan(ended("completed", 1)));
    expect(screen.queryByText(UNSENT)).toBeNull();
    typeSteer(2, "next draft");
    await act(async () => settle());
    expect(screen.queryAllByText("late draft")).toHaveLength(kept);
    expect(screen.getByRole("textbox")).toHaveValue("next draft");
  });

  it("keeps the draft visible when the plan turns into its own summary", () => {
    const view = (todos: TodoWire[], state: "active" | "completed") => (
      <TodoPlan
        todos={todos}
        surface="rail"
        conversationId="c1"
        planState={state}
        summaryLabel={state === "completed" ? "✓ Plan done · 3/3" : undefined}
      />
    );
    const { rerender } = render(view(orders("working"), "active"));
    typeSteer(1, "use the cache");
    rerender(view(orders("done"), "completed"));
    expect(within(screen.getByTestId("todo-plan-summary")).getByText("use the cache")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "✓ Plan done · 3/3" }));
    expect(screen.getAllByText("use the cache")).toHaveLength(1);
  });

  it("carries the draft across Chat's swap from the live plan to the summary", () => {
    const { rerender } = render(chatHost(orders("working")));
    typeSteer(1, "use the cache");
    rerender(chatHost(orders("working"), { planInSummary: true }));
    expect(within(screen.getByTestId("todo-plan-summary")).getByText("use the cache")).toBeVisible();

    // Mark done hides the plan while saving and restores it on failure.
    rerender(chatHost([], { planVisible: false, planDismissed: true }));
    rerender(chatHost(orders("working"), { planInSummary: true, markDoneError: SAVE_ERROR }));
    expect(screen.getByText("use the cache")).toBeVisible();
  });

  it("forgets kept text when Chat moves to a chat without a plan", () => {
    const { rerender } = render(chatHost(orders("working")));
    typeSteer(1, "use the cache");
    rerender(chatHost(ended("completed", 1)));
    expect(screen.getByText("use the cache")).toBeVisible();
    rerender(chatHost([], { conversationId: "c2", planVisible: false }));
    rerender(chatHost(ended("completed", 1)));
    expect(screen.queryByText(UNSENT)).toBeNull();
  });
});
