/** Shared dirty flags for editors (Code, Memory, Meetings), plus an optional
 * localStorage draft so a restart can bring Code's unsaved text back. Close
 * handlers let the app-level Save / Discard / Cancel prompt save or drop
 * whichever editors currently have unsaved changes. */

export const EDITOR_DRAFT_KEY = "code.editor.draft";
export const EDITOR_CLOSE_ASK = "Save unsaved edits before closing?";
export const EDITOR_CLOSE_SAVE = "Save";
export const EDITOR_CLOSE_DISCARD = "Discard";
export const EDITOR_CLOSE_CANCEL = "Cancel";

const CODE_SOURCE_ID = "code";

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

const dirtySources = new Map<string, string>();
const sourceHandlers = new Map<string, EditorCloseHandlers>();
const listeners = new Set<() => void>();

function notify(): void {
  for (const fn of listeners) fn();
}

/** True when any registered editor has unsaved edits. */
export function isEditorDirty(): boolean {
  return dirtySources.size > 0;
}

/** Labels/paths of dirty editors joined by ", ", or null when clean. */
export function editorDirtyPath(): string | null {
  if (dirtySources.size === 0) return null;
  return Array.from(dirtySources.values()).join(", ");
}

/** Update a keyed dirty source and optionally register or clear its close handlers. */
export function setDirtySource(
  id: string,
  label: string | null,
  handlers?: EditorCloseHandlers | null,
): void {
  const prevDirty = isEditorDirty();
  const prevPath = editorDirtyPath();
  if (label) dirtySources.set(id, label);
  else dirtySources.delete(id);
  if (handlers !== undefined) {
    if (handlers) sourceHandlers.set(id, handlers);
    else sourceHandlers.delete(id);
  }
  if (prevDirty !== isEditorDirty() || prevPath !== editorDirtyPath()) notify();
}

/** Update the shared dirty flag for the Code editor. Cleared dirty clears its path. */
export function setEditorDirty(next: boolean, file: string | null): void {
  setDirtySource(CODE_SOURCE_ID, next && file ? file : null);
}

export function registerEditorCloseHandlers(next: EditorCloseHandlers | null): void {
  if (next) sourceHandlers.set(CODE_SOURCE_ID, next);
  else sourceHandlers.delete(CODE_SOURCE_ID);
}

export function editorCloseHandlers(): EditorCloseHandlers | null {
  if (sourceHandlers.size === 0) return null;
  return {
    async save() {
      for (const id of Array.from(dirtySources.keys())) {
        const h = sourceHandlers.get(id);
        if (h) await h.save();
      }
    },
    discard() {
      discardDirtySources();
    },
  };
}

/** Discard all currently-dirty sources, running each source's discard handler. */
export function discardDirtySources(): void {
  const prevDirty = isEditorDirty();
  const prevPath = editorDirtyPath();
  for (const id of Array.from(dirtySources.keys())) {
    if (id === CODE_SOURCE_ID) clearEditorDraft();
    const h = sourceHandlers.get(id);
    h?.discard();
    dirtySources.delete(id);
  }
  if (prevDirty !== isEditorDirty() || prevPath !== editorDirtyPath()) notify();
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
  dirtySources.clear();
  sourceHandlers.clear();
  listeners.clear();
}
