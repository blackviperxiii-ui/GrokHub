import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ActionBackupRow, ActionBackupsAnswer } from "./backupsApi";

const api = vi.hoisted(() => ({
  listActionBackups: vi.fn<() => Promise<ActionBackupRow[]>>(),
  undoActionBackup: vi.fn<(actionId: string) => Promise<ActionBackupsAnswer>>(),
}));

vi.mock("./backupsApi", () => api);

import { BackupsPanel } from "./BackupsPanel";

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

  it("requires a pointer click to run one-click Undo and updates row to Restored", async () => {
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
    expect(await screen.findByText("Restored")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Restored Delete notes.txt (1 file, 0 removed).");
  });
});
