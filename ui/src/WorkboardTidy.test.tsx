import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardTidy } from "./api";

const api = vi.hoisted(() => ({
  getWorkboardTidy: vi.fn<() => Promise<BoardTidy>>(),
  setWorkboardTidy: vi.fn<(days: number) => Promise<BoardTidy>>(),
}));

vi.mock("./api", () => api);

import { TIDY_NOTE, WorkboardTidy } from "./WorkboardTidy";

describe("WorkboardTidy", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
  });

  it("shows auto-archive after 30 days and auto-delete Off by default, and saves a choice", async () => {
    api.getWorkboardTidy.mockResolvedValue({ autoArchiveDays: 30, autoDeleteDays: 0 });
    api.setWorkboardTidy.mockResolvedValue({ autoArchiveDays: 30, autoDeleteDays: 90 });
    render(<WorkboardTidy />);
    const pick = await screen.findByLabelText("Auto-delete archived");
    expect(screen.getByText(TIDY_NOTE)).toBeVisible();
    expect(screen.queryByText("Auto-archive after 30 days")).toBeNull();
    expect(pick).toHaveValue("0");
    expect(screen.getByRole("option", { name: "Off" })).toBeVisible();

    await userEvent.selectOptions(pick, "90");
    expect(api.setWorkboardTidy).toHaveBeenCalledWith(90);
    expect(pick).toHaveValue("90");
    expect(await screen.findByText("Saved.")).toBeVisible();
  });

  it("shows why it could not read the setting and retries cleanly", async () => {
    api.getWorkboardTidy
      .mockRejectedValueOnce("locked")
      .mockResolvedValueOnce({ autoArchiveDays: 30, autoDeleteDays: 0 });
    render(<WorkboardTidy />);
    expect(await screen.findByText("locked")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByLabelText("Auto-delete archived")).toHaveValue("0");
  });

  it("disables the selector while saving a choice", async () => {
    let finish!: (value: BoardTidy) => void;
    api.getWorkboardTidy.mockResolvedValue({ autoArchiveDays: 30, autoDeleteDays: 0 });
    api.setWorkboardTidy.mockImplementation(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    render(<WorkboardTidy />);
    const pick = await screen.findByLabelText("Auto-delete archived");
    const selecting = userEvent.selectOptions(pick, "30");
    await waitFor(() => expect(screen.getByLabelText("Auto-delete archived")).toBeDisabled());
    finish({ autoArchiveDays: 30, autoDeleteDays: 30 });
    await selecting;
    expect(screen.getByLabelText("Auto-delete archived")).toBeEnabled();
  });
});
