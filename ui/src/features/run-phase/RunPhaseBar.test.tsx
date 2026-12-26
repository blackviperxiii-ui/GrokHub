import { act, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Queue, QueueTask } from "../../api";
import { publishRunEvent } from "./runBus";

const api = vi.hoisted(() => ({
  tasks: null as ((conversationId: string) => void) | null,
  getQueue: vi.fn<(conversationId: string) => Promise<Queue>>(),
}));

vi.mock("../../api", () => ({
  getQueue: api.getQueue,
  onTasksChanged: (handler: (conversationId: string) => void) => {
    api.tasks = handler;
    return Promise.resolve(() => {});
  },
}));

import { RunPhaseBar } from "./RunPhaseBar";

const helper = (id: string, live: boolean, tokens: number): QueueTask => ({
  id,
  title: id,
  status: live ? "running" : "done",
  live,
  model: "grok-4",
  progress: { steps: 2, lastStep: "read", tokens, seconds: 3 },
});

describe("RunPhaseBar", () => {
  beforeEach(() => {
    api.tasks = null;
    api.getQueue.mockReset();
    api.getQueue.mockResolvedValue({ todos: [], tasks: [] });
  });

  it("shows each phase and the finished footer for a helper turn", async () => {
    const view = render(<RunPhaseBar conversationId="chat-1" runSeq={0} />);
    await waitFor(() => expect(api.getQueue).toHaveBeenCalled());
    expect(screen.queryByRole("status")).toBeNull();

    view.rerender(<RunPhaseBar conversationId="chat-1" runSeq={1} />);
    act(() => publishRunEvent({ conversationId: "chat-1", event: { kind: "plan", text: "split" } }));

    api.getQueue.mockResolvedValue({
      todos: [],
      tasks: [helper("a", true, 10), helper("b", true, 10), helper("c", true, 10)],
    });
    act(() => api.tasks?.("chat-1"));
    expect(await screen.findByRole("status")).toHaveTextContent("3 working");

    api.getQueue.mockResolvedValue({
      todos: [],
      tasks: [helper("a", false, 10), helper("b", false, 20), helper("c", false, 30)],
    });
    act(() => api.tasks?.("chat-1"));
    act(() =>
      publishRunEvent({
        conversationId: "chat-1",
        event: { kind: "text", text: "Done.\n\nSources:\n- https://a.example/x" },
      }),
    );
    expect(await screen.findByRole("status")).toHaveTextContent("Writing");

    act(() =>
      publishRunEvent({
        conversationId: "chat-1",
        event: { kind: "usage", inputTokens: 5, outputTokens: 5, totalTokens: 80 },
      }),
    );
    act(() => publishRunEvent({ conversationId: "chat-1", event: { kind: "done", stop: "end_turn" } }));
    expect(await screen.findByRole("status")).toHaveTextContent("Done");
    expect(screen.getByText("1 source")).toBeInTheDocument();
    expect(screen.getByText("60 tokens")).toBeInTheDocument();
    expect(screen.getByText(/^\d+s$/)).toBeInTheDocument();
  });

  it("shows nothing for a turn with no helpers", async () => {
    const view = render(<RunPhaseBar conversationId="chat-1" runSeq={0} />);
    view.rerender(<RunPhaseBar conversationId="chat-1" runSeq={1} />);
    act(() => publishRunEvent({ conversationId: "chat-1", event: { kind: "text", text: "Hello." } }));
    act(() => publishRunEvent({ conversationId: "chat-1", event: { kind: "done", stop: "end_turn" } }));
    await waitFor(() => expect(api.getQueue).toHaveBeenCalled());
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.queryByText(/tokens/)).toBeNull();
  });

  it("starts clean in another chat, and follows the first turn sent there", async () => {
    api.getQueue.mockResolvedValue({ todos: [], tasks: [] });
    const view = render(<RunPhaseBar conversationId="chat-1" runSeq={0} />);
    await waitFor(() => expect(api.getQueue).toHaveBeenCalledWith("chat-1"));
    view.rerender(<RunPhaseBar conversationId="chat-1" runSeq={1} />);
    api.getQueue.mockResolvedValue({ todos: [], tasks: [helper("a", true, 10)] });
    act(() => api.tasks?.("chat-1"));
    expect(await screen.findByRole("status")).toHaveTextContent("1 working");

    // Chat still passes the last chat's number on the render that switches, then 0.
    view.rerender(<RunPhaseBar conversationId="chat-2" runSeq={1} />);
    view.rerender(<RunPhaseBar conversationId="chat-2" runSeq={0} />);
    await waitFor(() => expect(api.getQueue).toHaveBeenCalledWith("chat-2"));
    await act(async () => {});
    expect(screen.queryByRole("status")).toBeNull();

    view.rerender(<RunPhaseBar conversationId="chat-2" runSeq={1} />);
    api.getQueue.mockResolvedValue({ todos: [], tasks: [helper("a", true, 10), helper("b", true, 10)] });
    act(() => api.tasks?.("chat-2"));
    expect(await screen.findByRole("status")).toHaveTextContent("1 working");
  });
});
