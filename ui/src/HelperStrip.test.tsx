import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Queue, QueueTask, TaskDetail } from "./api";

const api = vi.hoisted(() => ({
  getQueue: vi.fn<(conversationId: string) => Promise<Queue>>(),
  getTaskDetail: vi.fn<(conversationId: string, taskId: string) => Promise<TaskDetail>>(),
  stopTask: vi.fn<(conversationId: string, taskId?: string) => Promise<Queue>>(),
  steerTask: vi.fn<(conversationId: string, taskId: string, text: string) => Promise<Queue>>(),
  onTasksChanged: vi.fn<(handler: (conversationId: string) => void) => Promise<() => void>>(),
}));
vi.mock("./api", () => api);

import { HelperStrip } from "./HelperStrip";

const helper = (id: string, live = true, status?: QueueTask["status"]): QueueTask => ({
  id,
  title: `Helper ${id}`,
  status: status ?? (live ? "running" : "done"),
  live,
  model: "grok-4",
  progress: { steps: 3, lastStep: "read", tokens: 900, seconds: 12 },
});

const queue = (tasks: QueueTask[]): Queue => ({ todos: [], tasks });

let changed: ((conversationId: string) => void) | undefined;

describe("HelperStrip", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    changed = undefined;
    api.onTasksChanged.mockImplementation((handler) => {
      changed = handler;
      return Promise.resolve(() => {});
    });
    api.getTaskDetail.mockResolvedValue({ steps: ["read"], result: "files written" });
  });

  it("shows nothing while no helper is listed, and ignores commands", async () => {
    const command: QueueTask = { id: "b1", title: "npm test", status: "running", live: true };
    api.getQueue.mockResolvedValue(queue([command]));
    const { container } = render(<HelperStrip conversationId="c1" />);
    await waitFor(() => expect(api.getQueue).toHaveBeenCalledWith("c1"));
    expect(container).toBeEmptyDOMElement();
  });

  it("shows nothing, and throws nothing, when the queue comes back empty-handed", async () => {
    api.getQueue.mockResolvedValue(null as unknown as Queue);
    const { container } = render(<HelperStrip conversationId="c1" />);
    await waitFor(() => expect(api.getQueue).toHaveBeenCalledWith("c1"));
    await act(async () => {});
    expect(container).toBeEmptyDOMElement();
  });

  it("lists three running helpers with last step, branch timers and a total", async () => {
    api.getQueue.mockResolvedValue(queue([helper("s1"), helper("s2"), helper("s3")]));
    render(<HelperStrip conversationId="c1" />);
    expect(await screen.findByText("Helper s1")).toBeInTheDocument();
    expect(screen.getByText("Helper s2")).toBeInTheDocument();
    expect(screen.getByText("Helper s3")).toBeInTheDocument();
    expect(screen.getAllByText("grok-4")).toHaveLength(3);
    expect(screen.getAllByText("3 steps, last read")).toHaveLength(3);
    expect(screen.getAllByText("12s")).toHaveLength(3);
    expect(screen.getByText("Total 12s")).toBeInTheDocument();
  });

  it("keeps a finished helper as a check with a one-line result", async () => {
    api.getQueue.mockResolvedValue(queue([helper("s1", false)]));
    render(<HelperStrip conversationId="c1" />);
    expect(await screen.findByText("Helper s1")).toBeInTheDocument();
    expect(screen.getByText("✓")).toBeInTheDocument();
    expect(await screen.findByText("files written")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Steer Helper s1" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Stop Helper s1" })).not.toBeInTheDocument();
  });

  it("expands and collapses a helper's steps and result", async () => {
    const user = userEvent.setup();
    api.getQueue.mockResolvedValue(queue([helper("s1", false)]));
    api.getTaskDetail.mockResolvedValue({ steps: ["read", "write"], result: "files written\nmore" });
    render(<HelperStrip conversationId="c1" />);
    await user.click(await screen.findByRole("button", { name: "Show details for Helper s1" }));
    expect(await screen.findByText("write")).toBeInTheDocument();
    expect(screen.getByText(/files written\s+more/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Hide details for Helper s1" }));
    expect(screen.queryByText("write")).not.toBeInTheDocument();
  });

  it("shows stopped and failed end states instead of a check", async () => {
    api.getQueue.mockResolvedValue(
      queue([helper("s1", false, "stopped"), helper("s2", false, "failed")]),
    );
    render(<HelperStrip conversationId="c1" />);
    expect(await screen.findByText("Stopped")).toBeInTheDocument();
    expect(screen.getByText("Failed")).toBeInTheDocument();
    expect(screen.queryByText("✓")).not.toBeInTheDocument();
  });

  it("steers on Enter, clears the box and closes it", async () => {
    const user = userEvent.setup();
    api.getQueue.mockResolvedValue(queue([helper("s1")]));
    api.steerTask.mockResolvedValue(queue([helper("s1")]));
    render(<HelperStrip conversationId="c1" />);
    await user.click(await screen.findByRole("button", { name: "Steer Helper s1" }));
    const box = screen.getByRole("textbox", { name: "What Helper s1 should do next" });
    expect(box).toHaveFocus();
    await user.type(box, "  check the tests first {Enter}");
    expect(api.steerTask).toHaveBeenCalledWith("c1", "s1", "check the tests first");
    await waitFor(() => expect(screen.queryByRole("textbox")).not.toBeInTheDocument());
  });

  it("sends nothing for an empty steer and says why a steer failed", async () => {
    const user = userEvent.setup();
    api.getQueue.mockResolvedValue(queue([helper("s1")]));
    api.steerTask.mockRejectedValue("helper s1 is not running");
    render(<HelperStrip conversationId="c1" />);
    await user.click(await screen.findByRole("button", { name: "Steer Helper s1" }));
    const box = screen.getByRole("textbox", { name: "What Helper s1 should do next" });
    await user.type(box, "   {Enter}");
    expect(api.steerTask).not.toHaveBeenCalled();
    await user.type(box, "go{Enter}");
    expect(await screen.findByRole("status")).toHaveTextContent("helper s1 is not running");
  });

  it("stops a helper, and keeps it once the queue says it finished", async () => {
    const user = userEvent.setup();
    api.getQueue.mockResolvedValue(queue([helper("s1"), helper("s2")]));
    api.stopTask.mockResolvedValue(queue([helper("s1", false, "stopped"), helper("s2")]));
    render(<HelperStrip conversationId="c1" />);
    await user.click(await screen.findByRole("button", { name: "Stop Helper s1" }));
    expect(api.stopTask).toHaveBeenCalledWith("c1", "s1");
    expect(await screen.findByText("Stopped")).toBeInTheDocument();
    expect(screen.getByText("Helper s1")).toBeInTheDocument();
    api.getQueue.mockResolvedValue(queue([helper("s1", false, "stopped"), helper("s2", false)]));
    await act(async () => changed?.("c1"));
    expect(await screen.findByText("files written")).toBeInTheDocument();
    expect(screen.getByText("Helper s2")).toBeInTheDocument();
  });

  it("reads again only when this chat's tasks change", async () => {
    api.getQueue.mockResolvedValue(queue([helper("s1")]));
    render(<HelperStrip conversationId="c1" />);
    await screen.findByText("Helper s1");
    await act(async () => changed?.("other"));
    expect(api.getQueue).toHaveBeenCalledTimes(1);
    await act(async () => changed?.("c1"));
    expect(api.getQueue).toHaveBeenCalledTimes(2);
  });

  it("shows a rate-limit retry on the helper row, then the recovered line", async () => {
    api.getQueue.mockResolvedValue(
      queue([{ ...helper("s1"), retry: "retrying" }]),
    );
    render(<HelperStrip conversationId="c1" />);
    expect(await screen.findByText("Rate limited, retrying")).toBeInTheDocument();
    api.getQueue.mockResolvedValue(
      queue([{ ...helper("s1"), retry: "recovered" }]),
    );
    await act(async () => changed?.("c1"));
    expect(await screen.findByText("Retried after rate limit")).toBeInTheDocument();
    expect(screen.queryByText("Rate limited, retrying")).not.toBeInTheDocument();
  });

  it("does not show another chat's helpers after a switch", async () => {
    api.getQueue.mockImplementation((id) =>
      Promise.resolve(queue(id === "c1" ? [helper("s1")] : [helper("s9")])),
    );
    const view = render(<HelperStrip conversationId="c1" />);
    expect(await screen.findByText("Helper s1")).toBeInTheDocument();
    view.rerender(<HelperStrip conversationId="c2" />);
    expect(screen.queryByText("Helper s1")).not.toBeInTheDocument();
    expect(await screen.findByText("Helper s9")).toBeInTheDocument();
  });
});
