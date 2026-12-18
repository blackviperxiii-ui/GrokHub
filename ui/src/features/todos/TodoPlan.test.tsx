import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TodoWire } from "../../api";
import { RailProvider } from "../rail/RailContext";
import { DONE_EXIT_MS, RailTodoPlan, TodoPlan, workOrderPhase } from "./TodoPlan";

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

  it("auto-exits the Chat rail 3 seconds after all non-cancelled steps complete", () => {
    const doneTodos = TODOS.map((t) => ({ ...t, status: "completed" }));
    const { rerender } = render(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 800 }}>
        <RailTodoPlan todos={TODOS} conversationId="c1" />
      </RailProvider>,
    );
    expect(screen.getByRole("region", { name: "Agent plan" })).toBeVisible();

    rerender(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 800 }}>
        <RailTodoPlan todos={doneTodos} conversationId="c1" />
      </RailProvider>,
    );
    expect(screen.getByRole("region", { name: "Agent plan" })).toBeVisible();

    act(() => {
      vi.advanceTimersByTime(DONE_EXIT_MS - 100);
    });
    expect(screen.getByRole("region", { name: "Agent plan" })).toBeVisible();

    act(() => {
      vi.advanceTimersByTime(150);
    });
    expect(screen.queryByRole("region", { name: "Agent plan" })).toBeNull();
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
});
