import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardTidy, ChatArchive as ChatArchiveShape, MemoryRetention as MemoryRetentionShape } from "../../api";

const api = vi.hoisted(() => ({
  getMemoryRetention: vi.fn<() => Promise<MemoryRetentionShape>>(),
  setMemoryRetention: vi.fn(),
  getChatArchive: vi.fn<() => Promise<ChatArchiveShape>>(),
  setChatArchive: vi.fn(),
  getWorkboardTidy: vi.fn<() => Promise<BoardTidy>>(),
  setWorkboardTidy: vi.fn(),
}));

vi.mock("../../api", () => api);

import { KEEP_TIDY_LABEL, KEEP_TIDY_NOTE, KeepThingsTidy } from "./KeepThingsTidy";

describe("KeepThingsTidy", () => {
  beforeEach(() => {
    api.getMemoryRetention.mockReset().mockResolvedValue({
      days: 90,
      label: "90 days",
      choices: [{ days: 90, label: "90 days" }],
    });
    api.getChatArchive.mockReset().mockResolvedValue({
      days: 14,
      label: "14 days",
      choices: [{ days: 14, label: "14 days" }],
    });
    api.getWorkboardTidy.mockReset().mockResolvedValue({
      autoArchiveDays: 30,
      autoDeleteDays: 0,
    });
  });

  it("collapses the three day pickers into one Automatic row by default without changing defaults", async () => {
    render(<KeepThingsTidy />);
    const summary = screen.getByText(KEEP_TIDY_LABEL);
    expect(summary).toBeVisible();
    expect(screen.getByText(KEEP_TIDY_NOTE)).toBeVisible();
    expect(screen.queryByLabelText("Memory retention days")).toBeNull();
    expect(screen.queryByLabelText("Auto-archive idle chats days")).toBeNull();
    expect(screen.queryByLabelText("Auto-delete archived")).toBeNull();
    expect(api.getMemoryRetention).not.toHaveBeenCalled();

    await userEvent.click(summary);
    expect(await screen.findByLabelText("Memory retention days")).toHaveValue("90");
    expect(await screen.findByLabelText("Auto-archive idle chats days")).toHaveValue("14");
    expect(await screen.findByLabelText("Auto-delete archived")).toHaveValue("0");
  });
});
