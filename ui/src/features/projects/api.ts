import { call } from "../../transport";

/** The project attached to a Chat: what the header and the chip show. */
export interface ChatProject {
  path: string;
  name: string;
  /** The checked-out branch, when the folder is a git repo on a branch. */
  branch?: string | null;
  /** Files changed and not yet committed. */
  dirty: number;
  isRepo: boolean;
  /** Still attached, but the folder isn't on disk (unplugged, renamed, moved). */
  missing: boolean;
}

/** The project attached to this chat (marked missing when its folder is gone),
 * or null when it has none. Rejects when the chat's project can't be read. */
export function chatProjectGet(conversationId: string): Promise<ChatProject | null> {
  return call<ChatProject | null>("chat_project_get", { conversationId });
}

/** Attach a folder (a project from the list, or any path) to this chat. */
export function chatProjectAttach(conversationId: string, path: string): Promise<ChatProject> {
  return call<ChatProject>("chat_project_attach", { conversationId, path });
}

/** The system folder picker, then that folder is attached; null when closed. */
export function chatProjectPick(conversationId: string): Promise<ChatProject | null> {
  return call<ChatProject | null>("chat_project_pick", { conversationId });
}

/** Take the project off this chat. */
export function chatProjectDetach(conversationId: string): Promise<void> {
  return call<void>("chat_project_detach", { conversationId });
}

/** Relative file paths in the chat's attached project, filtered by optional query. */
export function chatProjectFiles(conversationId: string, query?: string): Promise<string[]> {
  return call<string[]>("chat_project_files", {
    conversationId,
    ...(query !== undefined ? { query } : {}),
  });
}

/** Saved checkpoint for where a project chat left off (`code_keep::LeftOff`). */
export interface ChatSessionLeft {
  ask?: string;
  goal: string;
  next: string;
  blocker: string;
}

/** Where this project chat left off, or null when no session checkpoint exists. */
export function chatSessionLeft(conversationId: string): Promise<ChatSessionLeft | null> {
  return call<ChatSessionLeft | null>("code_session_left", { conversationId });
}

/** Builds the resume prompt from the saved project chat checkpoint (noting it as untyped). */
export function chatSessionResume(conversationId: string): Promise<string> {
  return call<string>("code_session_resume", { conversationId });
}

