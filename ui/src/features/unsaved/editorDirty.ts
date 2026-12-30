/** Shared dirty registry for the window-close prompt. Pages register their
 * unsaved edits via `setDirtySource`. */

export const CODE_DIRTY_SOURCE = "code";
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

export type DirtySource = {
  id: string;
  label: string;
  handlers: EditorCloseHandlers | null;
};

export type CloseDecision = { kind: "allow" } | { kind: "ask"; path: string };

const labels = new Map<string, string>();
const handlersById = new Map<string, EditorCloseHandlers>();
const listeners = new Set<() => void>();

function notify(): void {
  for (const fn of listeners) fn();
}

/** True when any registered source has unsaved edits. */
export function isEditorDirty(): boolean {
  return labels.size > 0;
}

/** Joined labels of dirty sources, or null when clean. */
export function editorDirtyPath(): string | null {
  if (labels.size === 0) return null;
  return Array.from(labels.values()).join(", ");
}

/** Active dirty sources in registration order with their close handlers. */
export function dirtySources(): DirtySource[] {
  return Array.from(labels.entries(), ([id, label]) => ({
    id,
    label,
    handlers: handlersById.get(id) ?? null,
  }));
}

/** Register or clear a dirty source by id.
 * Passing `label: null` clears `id`; `handlers` omitted leaves existing handlers,
 * `null` removes them. */
export function setDirtySource(
  id: string,
  label: string | null,
  handlers?: EditorCloseHandlers | null,
): void {
  const prevLabel = labels.get(id) ?? null;
  const prevHandlers = handlersById.get(id) ?? null;
  const labelChanged = prevLabel !== label;

  if (handlers === null) {
    handlersById.delete(id);
  } else if (handlers !== undefined) {
    handlersById.set(id, handlers);
  }

  const nextHandlers = handlersById.get(id) ?? null;
  const handlersChanged = prevHandlers !== nextHandlers;

  if (!labelChanged && !handlersChanged) return;
  if (label === null) {
    labels.delete(id);
  } else {
    labels.set(id, label);
  }
  notify();
}

/** Update the shared dirty flag for the Code editor. Cleared dirty also clears the remembered path. */
export function setEditorDirty(next: boolean, file: string | null): void {
  setDirtySource(CODE_DIRTY_SOURCE, next ? file : null);
}

export function registerEditorCloseHandlers(next: EditorCloseHandlers | null): void {
  if (next === null) {
    handlersById.delete(CODE_DIRTY_SOURCE);
  } else {
    handlersById.set(CODE_DIRTY_SOURCE, next);
  }
}

/** The Code editor's dirty entry, or null when the editor has no unsaved edits. */
export function codeEditorDirty(): DirtySource | null {
  return dirtySources().find((entry) => entry.id === CODE_DIRTY_SOURCE) ?? null;
}

/** True when every dirty source can save itself, so a Save button would work. */
export function canSaveAllDirty(): boolean {
  const dirty = dirtySources();
  return dirty.length > 0 && dirty.every((entry) => entry.handlers !== null);
}

/** Drop every dirty source's edits, also those with no handlers left. */
export function discardAllDirty(): void {
  for (const entry of dirtySources()) {
    entry.handlers?.discard();
    setDirtySource(entry.id, null);
  }
}

/** The editor that registered `handlers` is gone for good: its handlers and
 * its unsaved mark go with it. A newer editor's registration is left alone. */
export function releaseEditorSource(handlers: EditorCloseHandlers): void {
  releaseDirtySource(CODE_DIRTY_SOURCE, handlers);
}

/** The same for any source. */
export function releaseDirtySource(id: string, handlers: EditorCloseHandlers): void {
  if (handlersById.get(id) !== handlers) return;
  setDirtySource(id, null, null);
}

export function editorCloseHandlers(): EditorCloseHandlers | null {
  const dirty = dirtySources();
  if (dirty.length === 0) return handlersById.get(CODE_DIRTY_SOURCE) ?? null;
  const withHandlers = dirty.filter((entry) => entry.handlers !== null);
  if (withHandlers.length === 0) return null;
  return {
    save: async () => {
      for (const entry of withHandlers) {
        await entry.handlers?.save();
      }
    },
    discard: () => {
      for (const entry of dirty) {
        entry.handlers?.discard();
        setDirtySource(entry.id, null);
      }
    },
  };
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
  labels.clear();
  handlersById.clear();
  listeners.clear();
}
