import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentRun } from "./api";

const transport = vi.hoisted(() => ({
  call: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
}));
vi.mock("../../transport", () => ({ call: transport.call }));

import { AgentInbox } from "./AgentInbox";

function run(id: number, title: string, status: AgentRun["status"], extra: Partial<AgentRun> = {}): AgentRun {
  return {
    id,
    title,
    conversationId: `shell-chat-${id}`,
    status,
    result: "",
    progress: [],
    delivered: false,
    chatDeleted: false,
    reviewed: false,
    resumes: 0,
    updatedAt: id,
    ...extra,
  };
}

let data: AgentRun[];

describe("AgentInbox", () => {
  beforeEach(() => {
    data = [];
    transport.call.mockReset().mockImplementation(async (command, args) => {
      if (command === "agent_inbox") return data;
      if (command === "agent_inbox_action") {
        const id = args?.id;
        if (args?.action === "review") {
          data = data.map((r) => (r.id === id ? { ...r, reviewed: true } : r));
        } else if (args?.action === "resume") {
          data = data.map((r) => (r.id === id ? { ...r, status: "running", result: "" } : r));
        } else if (args?.action === "stop") {
          data = data.map((r) => (r.id === id ? { ...r, status: "stopped" } : r));
        } else if (args?.action === "remove") {
          data = data.filter((r) => r.id !== id);
        }
        return data;
      }
      throw new Error(`unexpected command ${command}`);
    });
  });

  it("stays hidden when there are no background tasks", async () => {
    const { container } = render(<AgentInbox onOpenChat={() => {}} />);
    await waitFor(() => expect(transport.call).toHaveBeenCalledWith("agent_inbox"));
    expect(container.firstChild).toBeNull();
  });

  it("orders tasks by human need and opens the originating chat", async () => {
    data = [
      run(1, "Index the repo", "running", { progress: ["read_file: notes"] }),
      run(2, "Check the logs", "failed", { result: "Model unavailable" }),
      run(3, "Read the schedule", "done", { result: "The ferry leaves at seven.", delivered: true }),
      run(4, "Summarize changes", "paused", { result: "Check the interrupted step." }),
    ];
    const onOpenChat = vi.fn();
    render(<AgentInbox onOpenChat={onOpenChat} />);
    await userEvent.click(await screen.findByRole("button", { name: /Agent Inbox · 4/ }));
    expect(screen.getAllByRole("heading").map((h) => h.textContent)).toEqual([
      "Waiting on you (1)",
      "Ready to review (1)",
      "Failed (1)",
      "Still working (1)",
    ]);
    const ready = screen.getByRole("region", { name: "Ready to review" });
    expect(within(ready).getByText("The ferry leaves at seven.")).toBeVisible();
    await userEvent.click(within(ready).getByRole("button", { name: "Open chat" }));
    expect(onOpenChat).toHaveBeenCalledWith("shell-chat-3");
  });

  it("resumes, stops, reviews and removes tasks", async () => {
    data = [run(1, "Summarize changes", "paused", { result: "Interrupted." })];
    render(<AgentInbox onOpenChat={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /Agent Inbox/ }));

    await userEvent.click(screen.getByRole("button", { name: "Resume" }));
    expect(await screen.findByRole("region", { name: "Still working" })).toBeVisible();
    await waitFor(() => expect(screen.getByRole("button", { name: "Stop" })).toBeEnabled());

    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(await screen.findByRole("region", { name: "Stopped" })).toBeVisible();
    await waitFor(() => expect(screen.getByRole("button", { name: "Mark reviewed" })).toBeEnabled());

    await userEvent.click(screen.getByRole("button", { name: "Mark reviewed" }));
    await userEvent.click(await screen.findByText("Reviewed (1)"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Remove" })).toBeEnabled());

    await userEvent.click(screen.getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Agent Inbox" })).toBeNull());
    expect(transport.call).toHaveBeenCalledWith("agent_inbox_action", { id: 1, action: "remove" });
  });

  it("shows an action error and keeps the task", async () => {
    data = [run(1, "Read the schedule", "done", { result: "Seven." })];
    render(<AgentInbox onOpenChat={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /Agent Inbox/ }));
    expect(screen.getByText("Waiting to post to the original chat.")).toBeVisible();
    transport.call.mockImplementation(async (command) => {
      if (command === "agent_inbox_action") throw new Error("This result has not reached its chat yet.");
      return data;
    });
    await userEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/^This result has not reached its chat yet\.$/);
    expect(screen.getByRole("button", { name: "Remove" })).toBeEnabled();
    expect(screen.getByText("Read the schedule")).toBeVisible();
  });

  it("announces an error that arrives as the last task disappears", async () => {
    data = [run(1, "Read the schedule", "done", { result: "Seven.", delivered: true })];
    render(<AgentInbox onOpenChat={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /Agent Inbox/ }));
    transport.call.mockImplementation(async (command) => {
      if (command === "agent_inbox_action") {
        data = [];
        throw new Error("Could not save the background task list.");
      }
      return data;
    });
    await userEvent.click(screen.getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(screen.queryByText("Read the schedule")).toBeNull());
    expect(screen.getByRole("alert")).toHaveTextContent(/^Could not save the background task list\.$/);
    expect(screen.queryByRole("button")).toBeNull();
  });
});
