// Settings -> Behavior -> autonomous hard-class action backups (src-tauri/src/backups.rs).
import { call } from "../../transport";

export interface ActionBackupRow {
  actionId: string;
  createdMs: number;
  class: string;
  strategy: string;
  strategyLabel: string;
  tool: string;
  summary: string;
  totalBytes: number;
  verified: boolean;
  restoredMs: number | null;
  targetCount: number;
}

export interface ActionBackupsAnswer {
  rows: ActionBackupRow[];
  status: string;
}

export const listActionBackups = () => call<ActionBackupRow[]>("list_action_backups");
export const undoActionBackup = (actionId: string) =>
  call<ActionBackupsAnswer>("undo_action_backup", { actionId });
