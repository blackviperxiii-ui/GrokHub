// Code tab session archive and delete. The commands live beside the chat-tab
// ones in src-tauri/src/lib.rs and reuse that store.
import { call as invoke } from "./transport";

export interface ProjectSession {
  id: string;
  title: string;
  updated: number;
  archivedAt?: number;
}

export function sessionActionsLabel(title: string): string {
  return `Session actions for ${title || "Untitled chat"}`;
}

export function deleteSessionQuestion(title: string): string {
  return `Delete ${title || "Untitled chat"}?`;
}

export function listProjectSessions(project: string): Promise<ProjectSession[]> {
  return invoke<ProjectSession[]>("list_project_sessions", { project });
}

export function listArchivedProjectSessions(project: string): Promise<ProjectSession[]> {
  return invoke<ProjectSession[]>("list_archived_project_sessions", { project });
}

export function archiveProjectSession(id: string): Promise<ProjectSession> {
  return invoke<ProjectSession>("archive_project_session", { id });
}

export function restoreProjectSession(id: string): Promise<ProjectSession> {
  return invoke<ProjectSession>("restore_project_session", { id });
}

export function deleteProjectSession(id: string): Promise<void> {
  return invoke<void>("delete_project_session", { id });
}
