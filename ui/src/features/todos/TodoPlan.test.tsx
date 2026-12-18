import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TodoWire } from "../../api";
import { RailProvider } from "../rail/RailContext";
import { DONE_EXIT_MS, RailTodoPlan, TodoPlan } from "./TodoPlan";

const TODOS: TodoWire[] = [
  { id: "t1", content: "Inspect codebase", status: "completed", how: "rg search" },
  { id: "t2", content: "Wire TodoPlan component", status: "in_progress", how: "ui/src/features/todos" },
  { id: "t3", content: "Run full Vitest suite", status: "pending" },
];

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
          { id: "c", content: "Fix the parser", status: "failed", worker: "t1" },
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
});
