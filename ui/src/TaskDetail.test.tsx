import "@testing-library/jest-dom/vitest";
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TaskDetail } from "./api";

const api = vi.hoisted(() => ({
  getTaskDetail: vi.fn<(conversationId: string, taskId: string) => Promise<TaskDetail>>(),
}));

vi.mock("./api", () => api);

import { DETAIL_POLL_MS, TaskDetailWindow } from "./TaskDetail";

describe("TaskDetailWindow", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("keeps last known steps visible and reports poll failures politely via status", async () => {
    vi.useFakeTimers();
    api.getTaskDetail
      .mockResolvedValueOnce({ steps: ["Scanned repo"], result: "Partial output" })
      .mockRejectedValueOnce(new Error("Gateway timed out"))
      .mockRejectedValueOnce(new Error("Gateway timed out"))
      .mockResolvedValueOnce({ steps: ["Scanned repo", "Finished check"], result: "All green" });

    render(
      <TaskDetailWindow conversationId="conv-1" taskId="task-1" label="Worker" live onClose={() => {}} />,
    );

    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByText("Scanned repo")).toBeVisible();
    expect(screen.getByText("Partial output")).toBeVisible();
    expect(api.getTaskDetail).toHaveBeenCalledTimes(1);

    // Next poll runs at DETAIL_POLL_MS (2000ms) and fails.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(DETAIL_POLL_MS);
    });
    expect(api.getTaskDetail).toHaveBeenCalledTimes(2);
    const status = screen.getByText("Gateway timed out");
    expect(status).toHaveAttribute("role", "status");
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByText("Scanned repo")).toBeVisible();

    // After first failure, polling backs off to 4000ms: no poll after another 2000ms.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(DETAIL_POLL_MS);
    });
    expect(api.getTaskDetail).toHaveBeenCalledTimes(2);

    // Poll runs at 4000ms and repeats the same error without replacing the status element.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(DETAIL_POLL_MS);
    });
    expect(api.getTaskDetail).toHaveBeenCalledTimes(3);
    expect(screen.getByText("Gateway timed out")).toBe(status);

    // After second failure, polling backs off to 8000ms: none at 4000ms, recovers at 8000ms.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(DETAIL_POLL_MS * 2);
    });
    expect(api.getTaskDetail).toHaveBeenCalledTimes(3);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(DETAIL_POLL_MS * 2);
    });
    expect(api.getTaskDetail).toHaveBeenCalledTimes(4);
    expect(screen.getByText("Finished check")).toBeVisible();
    expect(screen.getByText("All green")).toBeVisible();
    expect(screen.queryByText("Gateway timed out")).toBeNull();
  });

  it("does not overlap in-flight polls on rapid visibilitychange and clears timers on unmount", async () => {
    vi.useFakeTimers();
    let resolvePending!: (d: TaskDetail) => void;
    api.getTaskDetail.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolvePending = resolve;
        }),
    );

    const view = render(
      <TaskDetailWindow conversationId="conv-1" taskId="task-2" label="Worker" live onClose={() => {}} />,
    );
    expect(api.getTaskDetail).toHaveBeenCalledTimes(1);

    Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true });
    document.dispatchEvent(new Event("visibilitychange"));
    Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true });
    document.dispatchEvent(new Event("visibilitychange"));
    expect(api.getTaskDetail).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolvePending({ steps: ["Done"], result: "ok" });
    });
    view.unmount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(DETAIL_POLL_MS * 2);
    });
    expect(api.getTaskDetail).toHaveBeenCalledTimes(1);
  });
});
