import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatArchive as Shape } from "./api";

const api = vi.hoisted(() => ({
  getChatArchive: vi.fn<() => Promise<Shape>>(),
  setChatArchive: vi.fn<(days: number) => Promise<Shape>>(),
}));

vi.mock("./api", () => api);

import { ARCHIVE_NOTE, ChatArchive } from "./ChatArchive";

function row(days = 14): Shape {
  return {
    days,
    label: days === 0 ? "Off" : `${days} days`,
    choices: [
      { days: 0, label: "Off" },
      { days: 7, label: "7 days" },
      { days: 14, label: "14 days" },
      { days: 30, label: "30 days" },
      { days: 90, label: "90 days" },
    ],
  };
}

describe("ChatArchive", () => {
  beforeEach(() => {
    api.getChatArchive.mockReset().mockResolvedValue(row());
    api.setChatArchive.mockReset();
  });

  it("shows 14 days by default and saves Off", async () => {
    api.setChatArchive.mockResolvedValue(row(0));
    render(<ChatArchive />);
    expect(await screen.findByLabelText("Auto-archive idle chats days")).toHaveValue("14");
    expect(screen.getByText(ARCHIVE_NOTE)).toBeVisible();
    await userEvent.selectOptions(screen.getByLabelText("Auto-archive idle chats days"), "0");
    expect(api.setChatArchive).toHaveBeenCalledWith(0);
    expect(await screen.findByText("Auto-archive off")).toBeVisible();
  });

  it("says why it couldn't load, and Try again loads it", async () => {
    api.getChatArchive.mockReset().mockRejectedValueOnce(new Error("invoke failed: disk full\n    at save (src/api.ts:42:9)")).mockResolvedValueOnce(row());
    render(<ChatArchive />);
    expect(await screen.findByRole("alert")).toHaveTextContent(/^disk full$/);
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByLabelText("Auto-archive idle chats days")).toHaveValue("14");
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
  });

  it("a refused change says why and keeps the saved days", async () => {
    api.setChatArchive.mockRejectedValue(new Error("invoke failed: disk full\n    at save (src/api.ts:42:9)"));
    render(<ChatArchive />);
    await userEvent.selectOptions(await screen.findByLabelText("Auto-archive idle chats days"), "7");
    expect(await screen.findByRole("alert")).toHaveTextContent(/^disk full$/);
    expect(screen.getByLabelText("Auto-archive idle chats days")).toHaveValue("14");
  });
});
