import { render, screen, waitFor, within } from "@testing-library/react";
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
    token?: string | null;
    status: string;
  }>>(),
  clearErrorReports: vi.fn<() => Promise<ErrorReportsPage>>(),
  revealSaved: vi.fn<(token: string) => Promise<void>>(),
}));

vi.mock("../../api", () => api);

import { ERROR_REPORTS_NOTE, ErrorReports, formatReportMarkdown } from "./ErrorReports";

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
      token: "saved-1",
      status: "Saved",
    });
    api.clearErrorReports.mockResolvedValue(page({ reports: [] }));
    api.revealSaved.mockResolvedValue(undefined);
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

  it("exports zip and clears after confirmation", async () => {
    render(<ErrorReports />);
    await screen.findByText(ERROR_REPORTS_NOTE);
    await userEvent.click(screen.getByRole("button", { name: "Export zip" }));
    await waitFor(() => expect(api.exportErrorReports).toHaveBeenCalledWith(true));
    await userEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(api.clearErrorReports).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Clear reports" }));
    await waitFor(() => expect(api.clearErrorReports).toHaveBeenCalled());
    expect(await screen.findByText("No error reports yet.")).toBeInTheDocument();
  });

  it("formats list and detail timestamps in the user's local timezone without CT", async () => {
    const ts = 1_700_000_000_000;
    const RealDateTimeFormat = Intl.DateTimeFormat;
    const spy = vi.spyOn(Intl, "DateTimeFormat").mockImplementation(function (locales, options) {
      return new RealDateTimeFormat(locales, options);
    });
    const expected = new RealDateTimeFormat(undefined, {
      month: "short",
      day: "numeric",
      year: "numeric",
      hour: "numeric",
      minute: "2-digit",
      timeZoneName: "short",
    }).format(new Date(ts));

    try {
      api.getErrorReports.mockResolvedValue(page({ reports: [report({ occurredAtMs: ts })] }));
      api.getErrorReport.mockResolvedValue(report({ occurredAtMs: ts }));
      render(<ErrorReports />);

      const row = await screen.findByRole("button", { name: /Interface · Healed/ });
      expect(row).toHaveTextContent(expected);
      expect(row.textContent).not.toMatch(/ CT\b/);

      expect(spy).toHaveBeenCalled();
      for (const [, opts] of spy.mock.calls) {
        expect(opts?.timeZone).not.toBe("America/Chicago");
        expect(opts?.timeZoneName).toBe("short");
      }

      await userEvent.click(row);
      const detail = await screen.findByLabelText("Error report detail");
      expect(detail).toHaveTextContent(expected);
      expect(detail.textContent).not.toMatch(/ CT\b/);
    } finally {
      spy.mockRestore();
    }
  });

  it("requires confirmation before clearing and Keep cancels without deleting", async () => {
    render(<ErrorReports />);
    await screen.findByText(ERROR_REPORTS_NOTE);

    const clearBtn = screen.getByRole("button", { name: "Clear" });
    await userEvent.click(clearBtn);
    expect(clearBtn).toBeDisabled();
    expect(screen.getByRole("group", { name: "Clear all local error reports?" })).toBeInTheDocument();
    expect(api.clearErrorReports).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: "Keep" }));
    expect(screen.queryByRole("group", { name: "Clear all local error reports?" })).toBeNull();
    expect(api.clearErrorReports).not.toHaveBeenCalled();
    expect(clearBtn).not.toBeDisabled();

    await userEvent.click(clearBtn);
    await userEvent.click(screen.getByRole("button", { name: "Clear reports" }));
    await waitFor(() => expect(api.clearErrorReports).toHaveBeenCalledTimes(1));
  });

  it("ignores stale open responses and tracks active row with aria-current", async () => {
    const r1 = report({ id: "er-1", message: "first error", fingerprint: "fp-1" });
    const r2 = report({ id: "er-2", message: "second error", fingerprint: "fp-2" });
    let resolveFirst!: (val: ErrorReport) => void;
    let resolveSecond!: (val: ErrorReport) => void;
    api.getErrorReports.mockResolvedValue(page({ reports: [r1, r2] }));
    api.getErrorReport
      .mockReturnValueOnce(new Promise((res) => { resolveFirst = res; }))
      .mockReturnValueOnce(new Promise((res) => { resolveSecond = res; }));

    render(<ErrorReports />);
    const row1 = await screen.findByRole("button", { name: /first error/ });
    const row2 = screen.getByRole("button", { name: /second error/ });

    await userEvent.click(row1);
    expect(row1).toHaveAttribute("aria-current", "true");
    expect(row2).not.toHaveAttribute("aria-current");

    await userEvent.click(row2);
    expect(row2).toHaveAttribute("aria-current", "true");
    expect(row1).not.toHaveAttribute("aria-current");

    resolveSecond(r2);
    const detail = await screen.findByLabelText("Error report detail");
    expect(detail).toHaveTextContent("fp-2");
    expect(detail).toHaveTextContent("second error");

    // Stale first response must not overwrite newer selection
    resolveFirst(r1);
    await Promise.resolve();
    await waitFor(() => {
      expect(screen.getByLabelText("Error report detail")).toHaveTextContent("fp-2");
    });
    expect(screen.getByLabelText("Error report detail")).not.toHaveTextContent("fp-1");

    await userEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByLabelText("Error report detail")).toBeNull();
    expect(row1).not.toHaveAttribute("aria-current");
    expect(row2).not.toHaveAttribute("aria-current");
  });

  it("disables Copy Markdown, Export zip, and Clear when there are no reports", async () => {
    api.getErrorReports.mockResolvedValue(page({ reports: [] }));
    render(<ErrorReports />);
    expect(await screen.findByText("No error reports yet.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Copy Markdown" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Export zip" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Clear" })).toBeDisabled();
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

  it("filters reports by outcome and shows a plain empty message when none match", async () => {
    const healed = report({ id: "er-1", outcome: "healed", message: "healed pane" });
    const needsDev = report({
      id: "er-2",
      category: "tauri",
      outcome: "needsDev",
      message: "command crashed",
      fingerprint: "cafebabe",
    });
    api.getErrorReports.mockResolvedValue(page({ reports: [healed, needsDev] }));
    api.getErrorReport.mockResolvedValue(needsDev);

    render(<ErrorReports />);
    await screen.findByText("healed pane");
    expect(screen.getByText("command crashed")).toBeInTheDocument();

    const filters = within(screen.getByRole("group", { name: "Filter by outcome" }));
    expect(filters.getByRole("button", { name: "All" })).toHaveAttribute("aria-pressed", "true");

    // Open Needs a dev detail, then filter to Needs a dev (detail stays open).
    await userEvent.click(screen.getByRole("button", { name: /command crashed/ }));
    expect(await screen.findByLabelText("Error report detail")).toHaveTextContent("cafebabe");

    await userEvent.click(filters.getByRole("button", { name: "Needs a dev" }));
    expect(filters.getByRole("button", { name: "Needs a dev" })).toHaveAttribute("aria-pressed", "true");
    const filteredList = within(screen.getByRole("list", { name: "Error report list" }));
    expect(filteredList.getByText("command crashed")).toBeInTheDocument();
    expect(filteredList.queryByText("healed pane")).toBeNull();
    expect(screen.getByLabelText("Error report detail")).toHaveTextContent("cafebabe");

    // Switching to Healed hides the Needs a dev row and clears its detail panel.
    await userEvent.click(filters.getByRole("button", { name: "Healed" }));
    expect(screen.getByText("healed pane")).toBeInTheDocument();
    expect(screen.queryByText("command crashed")).toBeNull();
    expect(screen.queryByLabelText("Error report detail")).toBeNull();

    // When no reports match the chosen filter, show a plain empty message.
    api.getErrorReports.mockResolvedValueOnce(page({ reports: [healed] }));
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(api.getErrorReports).toHaveBeenCalledTimes(2));
    await userEvent.click(filters.getByRole("button", { name: "Needs a dev" }));
    expect(screen.getByText("No reports match this filter.")).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Error report list" })).toBeNull();

    // Back to All shows the existing report again.
    await userEvent.click(filters.getByRole("button", { name: "All" }));
    expect(screen.getByText("healed pane")).toBeInTheDocument();
  });

  it("refreshes reports in place from the toolbar and keeps existing rows on refresh failure", async () => {
    const first = report({ id: "er-1", message: "first error" });
    const second = report({ id: "er-2", outcome: "needsDev", message: "newly logged error" });
    api.getErrorReports
      .mockResolvedValueOnce(page({ reports: [] }))
      .mockResolvedValueOnce(page({ reports: [first, second] }))
      .mockRejectedValueOnce(new Error("disk busy"));

    render(<ErrorReports />);
    expect(await screen.findByText("No error reports yet.")).toBeInTheDocument();
    const refreshBtn = screen.getByRole("button", { name: "Refresh" });
    expect(refreshBtn).toBeEnabled();

    await userEvent.click(refreshBtn);
    expect(await screen.findByText("newly logged error")).toBeInTheDocument();
    expect(screen.getByText("first error")).toBeInTheDocument();

    await userEvent.click(refreshBtn);
    expect(await screen.findByRole("status")).toHaveTextContent("disk busy");
    expect(screen.getByText("newly logged error")).toBeInTheDocument();
  });

  it("copies redacted Markdown for just the selected report from the detail view", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    const r1 = report({
      id: "er-1",
      fingerprint: "fp-one",
      category: "ui",
      outcome: "needsDev",
      message: "boom at [path]",
      stack: "at [path]:42",
      count: 3,
    });
    const r2 = report({ id: "er-2", fingerprint: "fp-two", message: "other error" });
    api.getErrorReports.mockResolvedValue(page({ reports: [r1, r2] }));
    api.getErrorReport.mockResolvedValue(r1);

    render(<ErrorReports />);
    await userEvent.click(await screen.findByRole("button", { name: /boom at \[path\]/ }));
    const detail = within(await screen.findByLabelText("Error report detail"));
    await userEvent.click(detail.getByRole("button", { name: "Copy Markdown" }));

    expect(api.exportErrorReports).not.toHaveBeenCalled();
    expect(writeText).toHaveBeenCalledTimes(1);
    const copied = writeText.mock.calls[0][0] as string;
    expect(copied).toBe(formatReportMarkdown(r1));
    expect(copied).toContain("## Interface · fp-one");
    expect(copied).toContain("- **Outcome:** Needs a dev");
    expect(copied).toContain("- **Error:** boom at [path]");
    expect(copied).toContain("at [path]:42");
    expect(copied).toContain("Reload UI pane · Healed — ok");
    expect(copied).not.toContain("fp-two");
    expect(copied).not.toContain("other error");
    expect(await screen.findByRole("status")).toHaveTextContent("Report Markdown copied");
  });

  it("shows Show in folder after exporting a zip, calls revealSaved with its token, and surfaces errors", async () => {
    render(<ErrorReports />);
    await screen.findByText(ERROR_REPORTS_NOTE);
    expect(screen.queryByRole("button", { name: "Show in folder" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Export zip" }));
    const revealBtn = await screen.findByRole("button", { name: "Show in folder" });
    await userEvent.click(revealBtn);
    expect(api.revealSaved).toHaveBeenCalledWith("saved-1");

    api.revealSaved.mockRejectedValueOnce(new Error("File manager unavailable"));
    await userEvent.click(revealBtn);
    expect(await screen.findByRole("status")).toHaveTextContent("File manager unavailable");

    // Clearing reports clears the stale Show in folder button.
    await userEvent.click(screen.getByRole("button", { name: "Clear" }));
    await userEvent.click(screen.getByRole("button", { name: "Clear reports" }));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Show in folder" })).toBeNull());
  });

  it("offers Open Diagnostics on Needs a dev detail cards and hides it on Healed reports", async () => {
    const onOpenDiagnostics = vi.fn();
    const healed = report({ id: "er-1", outcome: "healed", message: "healed pane" });
    const needsDev = report({
      id: "er-2",
      outcome: "needsDev",
      message: "needs a dev crash",
      fingerprint: "feedface",
    });
    api.getErrorReports.mockResolvedValue(page({ reports: [healed, needsDev] }));
    api.getErrorReport.mockImplementation(async (id) => (id === "er-2" ? needsDev : healed));

    render(<ErrorReports onOpenDiagnostics={onOpenDiagnostics} />);
    await userEvent.click(await screen.findByRole("button", { name: /healed pane/ }));
    const healedDetail = within(await screen.findByLabelText("Error report detail"));
    expect(healedDetail.queryByRole("button", { name: "Open Diagnostics" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: /needs a dev crash/ }));
    const devDetail = within(await screen.findByLabelText("Error report detail"));
    await userEvent.click(devDetail.getByRole("button", { name: "Open Diagnostics" }));
    expect(onOpenDiagnostics).toHaveBeenCalledTimes(1);
  });
});
