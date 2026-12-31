import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "../../api";
import { DeferredAttachments } from "./DeferredAttachments";

vi.mock("../../api", () => ({
  listChatDeferredAttachments: vi.fn(),
  ensureChatAttachment: vi.fn(),
  onSyncApplied: vi.fn(() => Promise.resolve(() => {})),
}));

describe("DeferredAttachments", () => {
  beforeEach(() => {
    vi.mocked(api.listChatDeferredAttachments).mockReset();
    vi.mocked(api.ensureChatAttachment).mockReset();
    vi.mocked(api.listChatDeferredAttachments).mockResolvedValue([
      {
        sessionId: "shell-1",
        name: "big.bin",
        sha256: "a".repeat(64),
        size: 2 * 1024 * 1024,
      },
    ]);
  });

  it("shows offline hint and Retry without inventing a toast", async () => {
    vi.mocked(api.ensureChatAttachment).mockResolvedValue("unavailableOffline");
    render(<DeferredAttachments conversationId="shell-1" />);
    expect(await screen.findByRole("button", { name: "Retry" })).toBeInTheDocument();
    expect(screen.getAllByText("Available when another device is online").length).toBeGreaterThan(
      0,
    );
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(api.ensureChatAttachment).toHaveBeenCalledWith("shell-1", "big.bin");
    expect(await screen.findByTestId("deferred-status-note")).toHaveTextContent(
      "Available when another device is online",
    );
  });
});
