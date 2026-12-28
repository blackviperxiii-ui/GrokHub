import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatSessionLeft } from "./api";

const api = vi.hoisted(() => ({
  chatSessionLeft: vi.fn<(conversationId: string) => Promise<ChatSessionLeft | null>>(),
  chatSessionResume: vi.fn<(conversationId: string) => Promise<string>>(),
}));

vi.mock("./api", () => ({
  chatSessionLeft: api.chatSessionLeft,
  chatSessionResume: api.chatSessionResume,
}));

import { ProjectResumeChip } from "./ProjectResumeChip";

describe("ProjectResumeChip", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("renders nothing when the project chat has no saved session checkpoint", async () => {
    api.chatSessionLeft.mockResolvedValue(null);
    const { container } = render(
      <ProjectResumeChip conversationId="chat-1" enabled busy={false} onResume={vi.fn()} />,
    );
    await vi.waitFor(() => expect(api.chatSessionLeft).toHaveBeenCalledWith("chat-1"));
    await Promise.resolve();
    expect(container).toBeEmptyDOMElement();
  });

  it("shows where the session left off and sends the resume prompt on one click", async () => {
    api.chatSessionLeft.mockResolvedValue({
      ask: "Fix the parser",
      goal: "Fix the parser",
      next: "Add edge-case tests",
      blocker: "",
    });
    api.chatSessionResume.mockResolvedValue(
      "Continue this project chat where it left off.\nGoal: Fix the parser\nNext: Add edge-case tests",
    );
    const onResume = vi.fn();
    render(<ProjectResumeChip conversationId="chat-1" enabled busy={false} onResume={onResume} />);

    expect(await screen.findByText(/Add edge-case tests/)).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Resume session" }));
    expect(api.chatSessionResume).toHaveBeenCalledWith("chat-1");
    expect(onResume).toHaveBeenCalledWith(
      "Continue this project chat where it left off.\nGoal: Fix the parser\nNext: Add edge-case tests",
    );
  });

  it("dismisses cleanly without sending anything", async () => {
    api.chatSessionLeft.mockResolvedValue({
      goal: "Ship feature",
      next: "Run tests",
      blocker: "",
    });
    const onResume = vi.fn();
    render(<ProjectResumeChip conversationId="chat-1" enabled busy={false} onResume={onResume} />);

    await screen.findByRole("button", { name: "Resume session" });
    await userEvent.click(screen.getByRole("button", { name: "Dismiss session resume" }));
    expect(screen.queryByRole("button", { name: "Resume session" })).not.toBeInTheDocument();
    expect(onResume).not.toHaveBeenCalled();
  });
});
