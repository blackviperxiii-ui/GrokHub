/** Shared dirty flag for the Code editor, plus an optional localStorage draft
 * so a restart can bring unsaved text back. Close handlers let the app-level
 * Save / Discard / Cancel prompt save or drop the open file. */

export const EDITOR_DRAFT_KEY = "code.editor.draft";
export const EDITOR_CLOSE_ASK = "Save unsaved edits before closing?";
export const EDITOR_CLOSE_SAVE = "Save";
export const EDITOR_CLOSE_DISCARD = "Discard";
export const EDITOR_CLOSE_CANCEL = "Cancel";

export type EditorDraft = {
  path: string;
  text: string;
  saved: string;
  root: string;
};

export type EditorCloseHandlers = {
  save: () => Promise<void>;
  discard: () => void;
};

export type CloseDecision = { kind: "allow" } | { kind: "ask"; path: string };

let dirty = false;
let path: string | null = null;
let handlers: EditorCloseHandlers | null = null;
const listeners = new Set<() => void>();

function notify(): void {
  for (const fn of listeners) fn();
}

/** True when the open Code editor file has unsaved edits. */
export function isEditorDirty(): boolean {
  return dirty;
}

/** Path of the dirty file, or null when clean. */
export function editorDirtyPath(): string | null {
  return path;
}

/** Update the shared dirty flag. Cleared dirty also clears the remembered path. */
export function setEditorDirty(next: boolean, file: string | null): void {
  const nextPath = next ? file : null;
  if (dirty === next && path === nextPath) return;
  dirty = next;
  path = nextPath;
  notify();
}

export function registerEditorCloseHandlers(next: EditorCloseHandlers | null): void {
  handlers = next;
}

export function editorCloseHandlers(): EditorCloseHandlers | null {
  return handlers;
}

export function subscribeEditorDirty(fn: () => void): () => void {
  listeners.add(fn);
  return () => {
    listeners.delete(fn);
  };
}

/** Whether a window close should ask first. Dirty with a path asks; clean allows. */
export function closeDecision(isDirty: boolean, file: string | null): CloseDecision {
  if (isDirty && file) return { kind: "ask", path: file };
  return { kind: "allow" };
}

export function readEditorDraft(): EditorDraft | null {
  try {
    const raw = localStorage.getItem(EDITOR_DRAFT_KEY);
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object") return null;
    const row = parsed as Record<string, unknown>;
    if (
      typeof row.path !== "string" ||
      typeof row.text !== "string" ||
      typeof row.saved !== "string" ||
      typeof row.root !== "string"
    ) {
      return null;
    }
    return { path: row.path, text: row.text, saved: row.saved, root: row.root };
  } catch {
    return null;
  }
}

export function writeEditorDraft(draft: EditorDraft): void {
  try {
    localStorage.setItem(EDITOR_DRAFT_KEY, JSON.stringify(draft));
  } catch {
    /* private mode */
  }
}

export function clearEditorDraft(): void {
  try {
    localStorage.removeItem(EDITOR_DRAFT_KEY);
  } catch {
    /* private mode */
  }
}

/** Test helper: reset module state between cases. */
export function resetEditorDirtyForTests(): void {
  dirty = false;
  path = null;
  handlers = null;
  listeners.clear();
}
