import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ActionBackupRow, ActionBackupsAnswer } from "./backupsApi";

const api = vi.hoisted(() => ({
  listActionBackups: vi.fn<() => Promise<ActionBackupRow[]>>(),
  undoActionBackup: vi.fn<(actionId: string) => Promise<ActionBackupsAnswer>>(),
}));

vi.mock("./backupsApi", () => api);

import {
  BackupsPanel,
  formatBackupBytes,
  formatBackupCount,
  formatBackupTime,
} from "./BackupsPanel";

function sampleRow(over: Partial<ActionBackupRow> = {}): ActionBackupRow {
  return {
    actionId: "bak-1",
    createdMs: 1700000000000,
    class: "delete",
    strategy: "file_snapshot",
    strategyLabel: "File snapshot",
    tool: "run_terminal_command",
    summary: "Delete notes.txt",
    totalBytes: 24,
    verified: true,
    restoredMs: null,
    targetCount: 1,
    ...over,
  };
}

describe("BackupsPanel", () => {
  beforeEach(() => {
    api.listActionBackups.mockReset();
    api.undoActionBackup.mockReset();
  });

  it("shows empty note when no automatic backups exist", async () => {
    api.listActionBackups.mockResolvedValueOnce([]);
    render(<BackupsPanel />);
    expect(await screen.findByText(/No automatic action backups yet/i)).toBeInTheDocument();
  });

  it("shows an error card instead of a false empty state when backups fail to load", async () => {
    api.listActionBackups.mockRejectedValueOnce("backups unavailable");
    api.listActionBackups.mockResolvedValueOnce([]);
    render(<BackupsPanel />);
    const alert = await screen.findByRole("alert", { name: "Action backups error" });
    expect(alert).toHaveTextContent("backups unavailable");
    expect(screen.queryByText(/No automatic action backups yet/i)).not.toBeInTheDocument();

    fireEvent.click(alert.querySelector("button")!);
    expect(await screen.findByText(/No automatic action backups yet/i)).toBeInTheDocument();
    expect(api.listActionBackups).toHaveBeenCalledTimes(2);
  });

  it("displays localized timestamp, formatted size, item count, and restored time", async () => {
    const active = sampleRow({
      actionId: "bak-active",
      summary: "Delete build cache",
      createdMs: 1700000000000,
      totalBytes: 1536,
      targetCount: 3,
      restoredMs: null,
    });
    const restored = sampleRow({
      actionId: "bak-restored",
      summary: "Delete notes.txt",
      createdMs: 1700000000000,
      totalBytes: 2_621_440,
      targetCount: 1,
      restoredMs: 1700003600000,
    });
    api.listActionBackups.mockResolvedValueOnce([active, restored]);

    render(<BackupsPanel />);
    const activeRow = await screen.findByRole("listitem", { name: "Delete build cache" });
    expect(within(activeRow).getByText("Delete build cache (File snapshot)")).toBeInTheDocument();
    expect(activeRow).toHaveTextContent(
      `${formatBackupTime(active.createdMs)} · 1.5 KB · 3 items`,
    );

    const restoredRow = screen.getByRole("listitem", { name: "Delete notes.txt" });
    expect(restoredRow).toHaveTextContent(
      `${formatBackupTime(restored.createdMs)} · 2.5 MB · 1 item`,
    );
    expect(restoredRow).toHaveTextContent(`Restored ${formatBackupTime(restored.restoredMs!)}`);
  });

  it("labels a backup with nothing to restore and offers no Undo for it", async () => {
    api.listActionBackups.mockResolvedValueOnce([
      sampleRow({
        actionId: "bak-os",
        summary: "Reboot",
        strategy: "restore_point",
        strategyLabel: "System restore point",
        restorable: false,
        restorePoint: "Before reboot",
      }),
      sampleRow({ actionId: "bak-part", summary: "Delete logs", restorable: true, partial: true }),
    ]);
    render(<BackupsPanel />);
    const empty = await screen.findByRole("listitem", { name: "Reboot" });
    expect(empty).toHaveTextContent('Nothing to restore here. Windows restore point: "Before reboot"');
    expect(within(empty).queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();

    const part = screen.getByRole("listitem", { name: "Delete logs" });
    expect(part).toHaveTextContent("Partial backup");
    expect(within(part).getByRole("button", { name: "Undo" })).toBeInTheDocument();
  });

  it("formats byte sizes and counts cleanly", () => {
    expect(formatBackupBytes(0)).toBe("0 B");
    expect(formatBackupBytes(24)).toBe("24 B");
    expect(formatBackupBytes(1536)).toBe("1.5 KB");
    expect(formatBackupBytes(15 * 1024)).toBe("15 KB");
    expect(formatBackupBytes(1024 * 1024)).toBe("1.0 MB");
    expect(formatBackupBytes(1024 * 1024 * 1024)).toBe("1.0 GB");
    expect(formatBackupCount(1)).toBe("1 item");
    expect(formatBackupCount(0)).toBe("0 items");
    expect(formatBackupCount(4)).toBe("4 items");
  });

  it("refreshes the backup list and disables Refresh while loading or restoring", async () => {
    let finishInitial!: (rows: ActionBackupRow[]) => void;
    let finishRefresh!: (rows: ActionBackupRow[]) => void;
    let finishUndo!: (answer: ActionBackupsAnswer) => void;
    api.listActionBackups
      .mockReturnValueOnce(
        new Promise((res) => {
          finishInitial = res;
        }),
      )
      .mockReturnValueOnce(
        new Promise((res) => {
          finishRefresh = res;
        }),
      );
    api.undoActionBackup.mockReturnValueOnce(
      new Promise((res) => {
        finishUndo = res;
      }),
    );

    render(<BackupsPanel />);
    const refreshBtn = screen.getByRole("button", { name: "Refresh" });
    expect(refreshBtn).toBeDisabled();

    finishInitial([sampleRow()]);
    await screen.findByRole("listitem", { name: "Delete notes.txt" });
    expect(refreshBtn).toBeEnabled();

    fireEvent.click(refreshBtn);
    expect(refreshBtn).toBeDisabled();
    expect(api.listActionBackups).toHaveBeenCalledTimes(2);

    const refreshed = sampleRow({ actionId: "bak-2", summary: "Clean temp dir", totalBytes: 512, targetCount: 2 });
    finishRefresh([refreshed]);
    await screen.findByRole("listitem", { name: "Clean temp dir" });
    expect(refreshBtn).toBeEnabled();

    const undoBtn = screen.getByRole("button", { name: "Undo" });
    fireEvent.click(undoBtn, { detail: 1 });
    expect(refreshBtn).toBeDisabled();
    expect(screen.getByRole("button", { name: "Restoring…" })).toBeDisabled();

    finishUndo({
      rows: [{ ...refreshed, restoredMs: 1700001000000 }],
      status: "Restored Clean temp dir (2 files, 0 removed).",
    });
    await waitFor(() => expect(refreshBtn).toBeEnabled());
    expect(screen.getByRole("status")).toHaveTextContent("Restored Clean temp dir (2 files, 0 removed).");
  });

  it("requires a pointer click to run one-click Undo and updates row to Restored with timestamp", async () => {
    const initial = sampleRow();
    const restored = sampleRow({ restoredMs: 1700000001000 });
    api.listActionBackups.mockResolvedValueOnce([initial]);
    api.undoActionBackup.mockResolvedValueOnce({
      rows: [restored],
      status: "Restored Delete notes.txt (1 file, 0 removed).",
    });

    render(<BackupsPanel />);
    const undoBtn = await screen.findByRole("button", { name: "Undo" });

    // Keyboard activation (detail === 0) must not trigger Undo.
    fireEvent.click(undoBtn, { detail: 0 });
    expect(api.undoActionBackup).not.toHaveBeenCalled();

    // Pointer click triggers one-click Undo immediately.
    fireEvent.click(undoBtn, { detail: 1 });
    await waitFor(() => expect(api.undoActionBackup).toHaveBeenCalledWith("bak-1"));
    expect(
      await screen.findByText(`Restored ${formatBackupTime(restored.restoredMs!)}`),
    ).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Restored Delete notes.txt (1 file, 0 removed).");
  });
});
