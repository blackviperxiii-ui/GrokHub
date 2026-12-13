// App-level Save / Discard / Cancel when the Code editor is dirty and the
// window is asked to close. Clean closes drop this listener and re-issue
// close so the Rust tray / quit path runs; the listener attaches again when
// the window is still alive. A beforeunload warn covers a browser refresh.
import { useEffect, useRef, useState } from "react";
import { currentWindow, inShell } from "../../transport";
import { useModalFocus } from "../../ui";
import {
  canSaveAllDirty,
  clearEditorDraft,
  closeDecision,
  discardAllDirty,
  EDITOR_CLOSE_ASK,
  EDITOR_CLOSE_CANCEL,
  EDITOR_CLOSE_DISCARD,
  EDITOR_CLOSE_SAVE,
  editorCloseHandlers,
  editorDirtyPath,
  isEditorDirty,
  subscribeEditorDirty,
} from "./editorDirty";

/** Listens for Tauri close requests and shows Save / Discard / Cancel only when dirty. */
export function CloseDirtyPrompt() {
  const [asking, setAsking] = useState(false);
  const [saving, setSaving] = useState(false);
  const [path, setPath] = useState<string | null>(editorDirtyPath());
  const unlistenRef = useRef<(() => void) | null>(null);
  const liveRef = useRef(true);
  const attachRef = useRef<() => Promise<void>>(async () => {});
  const box = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);

  useEffect(() => subscribeEditorDirty(() => setPath(editorDirtyPath())), []);

  useEffect(() => {
    function onBeforeUnload(event: BeforeUnloadEvent) {
      if (!isEditorDirty()) return;
      event.preventDefault();
      event.returnValue = "";
    }
    window.addEventListener("beforeunload", onBeforeUnload);
    return () => window.removeEventListener("beforeunload", onBeforeUnload);
  }, []);

  useEffect(() => {
    if (!inShell()) return;
    liveRef.current = true;

    async function passThrough(): Promise<void> {
      unlistenRef.current?.();
      unlistenRef.current = null;
      try {
        const win = await currentWindow();
        await win.close();
      } catch {
        /* web or denied */
      }
      if (liveRef.current) await attachRef.current();
    }

    async function attach(): Promise<void> {
      if (!liveRef.current) return;
      try {
        const win = await currentWindow();
        const unlisten = await win.onCloseRequested(async (event) => {
          // Never let the JS default destroy run: it would skip close-to-tray.
          event.preventDefault();
          const decision = closeDecision(isEditorDirty(), editorDirtyPath());
          if (decision.kind === "ask") {
            setPath(decision.path);
            setAsking(true);
            return;
          }
          await passThrough();
        });
        if (!liveRef.current) {
          unlisten();
          return;
        }
        unlistenRef.current = unlisten;
      } catch {
        /* window gone or API missing */
      }
    }

    attachRef.current = attach;
    // Expose a harness hook so Playwright can raise the prompt without a real
    // window close event from the mock shell.
    (window as Window & { __GROKHUB_CLOSE_DIRTY__?: () => void }).__GROKHUB_CLOSE_DIRTY__ = () => {
      const decision = closeDecision(isEditorDirty(), editorDirtyPath());
      if (decision.kind === "ask") {
        setPath(decision.path);
        setAsking(true);
      }
    };
    void attach();

    return () => {
      liveRef.current = false;
      unlistenRef.current?.();
      unlistenRef.current = null;
      delete (window as Window & { __GROKHUB_CLOSE_DIRTY__?: () => void }).__GROKHUB_CLOSE_DIRTY__;
    };
  }, []);

  useModalFocus(box, asking, undefined, () => setAsking(false));
  useEffect(() => {
    if (asking) cancel.current?.focus();
  }, [asking]);

  if (!asking || path === null) return null;

  async function finishAfterClean(): Promise<void> {
    unlistenRef.current?.();
    unlistenRef.current = null;
    try {
      const win = await currentWindow();
      await win.close();
    } catch {
      /* web or denied */
    }
    if (liveRef.current) await attachRef.current();
  }

  // A source whose page is gone has no way to save: offering Save would do nothing.
  const savable = canSaveAllDirty();

  async function onSave() {
    const acts = editorCloseHandlers();
    if (!acts || !savable || saving) return;
    setSaving(true);
    try {
      await acts.save();
      if (isEditorDirty()) return;
      setAsking(false);
      await finishAfterClean();
    } finally {
      setSaving(false);
    }
  }

  function onDiscard() {
    discardAllDirty();
    clearEditorDraft();
    setAsking(false);
    void finishAfterClean();
  }

  return (
    <div className="fix-backdrop" onClick={() => setAsking(false)}>
      <div
        ref={box}
        className="card fix-window confirm-window"
        role="alertdialog"
        aria-modal="true"
        aria-label={EDITOR_CLOSE_ASK}
        onClick={(e) => e.stopPropagation()}
      >
        <h2>{EDITOR_CLOSE_ASK}</h2>
        <p>
          {savable
            ? `${path} has edits that aren't saved. Save them, discard them, or cancel and keep the window open.`
            : `${path} has edits that can't be saved from here. Discard them, or cancel and keep the window open.`}
        </p>
        <div className="card-buttons">
          {savable && (
            <button type="button" onClick={() => void onSave()} disabled={saving}>
              {saving ? "Saving…" : EDITOR_CLOSE_SAVE}
            </button>
          )}
          <button type="button" className="danger" onClick={onDiscard} disabled={saving}>
            {EDITOR_CLOSE_DISCARD}
          </button>
          <button ref={cancel} type="button" className="quiet" onClick={() => setAsking(false)} disabled={saving}>
            {EDITOR_CLOSE_CANCEL}
          </button>
        </div>
      </div>
    </div>
  );
}
