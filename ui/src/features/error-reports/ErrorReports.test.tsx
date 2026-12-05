import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ErrorReport, ErrorReportsPage } from "../../api";

const api = vi.hoisted(() => ({
  getErrorReports: vi.fn<() => Promise<ErrorReportsPage>>(),
  getErrorReport: vi.fn<(id: string) => Promise<ErrorReport>>(),
  exportErrorReports: vi.fn<(save: boolean) => Promise<{
    json: string;
    markdown: string;
    path: string | null;
    status: string;
  }>>(),
  clearErrorReports: vi.fn<() => Promise<ErrorReportsPage>>(),
}));

vi.mock("../../api", () => api);

import { ERROR_REPORTS_NOTE, ErrorReports } from "./ErrorReports";

function report(over: Partial<ErrorReport> = {}): ErrorReport {
  return {
    id: "er-1",
    fingerprint: "deadbeef",
    category: "ui",
    message: "pane died",
    stack: "at [path]",
    occurredAtMs: 1_700_000_000_000,
    appVersion: "3.8.0-beta.1",
    commit: "abc1234",
    os: "linux",
    arch: "x86_64",
    hardware: "8 logical CPUs",
    healAttempts: [
      {
        atMs: 1_700_000_000_000,
        action: "Reload UI pane",
        outcome: "healed",
        detail: "ok",
      },
    ],
    outcome: "healed",
    count: 2,
    ...over,
  };
}

function page(over: Partial<ErrorReportsPage> = {}): ErrorReportsPage {
  return {
    reports: [report()],
    note: ERROR_REPORTS_NOTE,
    ...over,
  };
}

describe("ErrorReports", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.getErrorReports.mockResolvedValue(page());
    api.getErrorReport.mockResolvedValue(report());
    api.exportErrorReports.mockResolvedValue({
      json: "{}",
      markdown: "# Error reports",
      path: "/home/user/Documents/Loadout/Diagnostics/error-reports.zip",
      status: "Saved",
    });
    api.clearErrorReports.mockResolvedValue(page({ reports: [] }));
    Object.assign(navigator, {
      clipboard: { writeText: vi.fn().mockResolvedValue(undefined) },
    });
  });

  it("lists reports and opens detail without a chat toggle", async () => {
    render(<ErrorReports />);
    expect(await screen.findByText(ERROR_REPORTS_NOTE)).toBeInTheDocument();
    expect(screen.queryByLabelText(/chat to include/i)).toBeNull();
    expect(screen.queryByRole("combobox")).toBeNull();
    expect(screen.getByText(/Interface · Healed · ×2/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: /Interface · Healed/ }));
    const detail = await screen.findByLabelText("Error report detail");
    expect(detail).toHaveTextContent("pane died");
    expect(detail).toHaveTextContent("Reload UI pane");
  });

  it("exports zip and clears", async () => {
    render(<ErrorReports />);
    await screen.findByText(ERROR_REPORTS_NOTE);
    await userEvent.click(screen.getByRole("button", { name: "Export zip" }));
    await waitFor(() => expect(api.exportErrorReports).toHaveBeenCalledWith(true));
    await userEvent.click(screen.getByRole("button", { name: "Clear" }));
    await waitFor(() => expect(api.clearErrorReports).toHaveBeenCalled());
    expect(await screen.findByText("No error reports yet.")).toBeInTheDocument();
  });

  it("shows a loading skeleton while fetching and Try again on load failure", async () => {
    let rejectFirst!: (err: unknown) => void;
    api.getErrorReports
      .mockReturnValueOnce(new Promise((_res, rej) => { rejectFirst = rej; }))
      .mockResolvedValueOnce(page());
    const { container } = render(<ErrorReports />);

    expect(screen.getByText("Loading error reports…")).toBeInTheDocument();
    expect(container.querySelectorAll(".skeleton")).toHaveLength(2);

    rejectFirst("Error store unreadable");
    expect(await screen.findByRole("status")).toHaveTextContent("Error store unreadable");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText(ERROR_REPORTS_NOTE)).toBeInTheDocument();
    expect(api.getErrorReports).toHaveBeenCalledTimes(2);
  });
});
