// App-level Save / Discard / Cancel when any page has unsaved edits and the
// window is asked to close. Clean closes drop this listener and re-issue
// close so the Rust tray / quit path runs; the listener attaches again when
// the window is still alive. A beforeunload warn covers a browser refresh.
import { useEffect, useRef, useState } from "react";
import { currentWindow, inShell } from "../../transport";
import { errorText } from "../../errorText";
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
  const [saveError, setSaveError] = useState<string | null>(null);
  const [path, setPath] = useState<string | null>(editorDirtyPath());
  const unlistenRef = useRef<(() => void) | null>(null);
  const mountedRef = useRef(true);
  const savingRef = useRef(false);
  const attachRef = useRef<() => Promise<void>>(async () => {});
  const box = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);

  useEffect(
    () =>
      subscribeEditorDirty(() => {
        const next = editorDirtyPath();
        setPath(next);
        if (next === null) {
          setAsking(false);
          setSaveError(null);
        }
      }),
    [],
  );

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
    let live = true;
    mountedRef.current = true;

    async function passThrough(): Promise<void> {
      unlistenRef.current?.();
      unlistenRef.current = null;
      try {
        const win = await currentWindow();
        await win.close();
      } catch {
        /* web or denied */
      }
      if (live) await attachRef.current();
    }

    async function attach(): Promise<void> {
      if (!live) return;
      try {
        const win = await currentWindow();
        const unlisten = await win.onCloseRequested(async (event) => {
          // Never let the JS default destroy run: it would skip close-to-tray.
          event.preventDefault();
          const decision = closeDecision(isEditorDirty(), editorDirtyPath());
          if (decision.kind === "ask") {
            setPath(decision.path);
            setSaveError(null);
            setAsking(true);
            return;
          }
          await passThrough();
        });
        if (!live) {
          unlisten();
          return;
        }
        unlistenRef.current?.();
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
        setSaveError(null);
        setAsking(true);
      }
    };
    void attach();

    return () => {
      live = false;
      mountedRef.current = false;
      unlistenRef.current?.();
      unlistenRef.current = null;
      delete (window as Window & { __GROKHUB_CLOSE_DIRTY__?: () => void }).__GROKHUB_CLOSE_DIRTY__;
    };
  }, []);

  useModalFocus(box, asking, undefined, () => {
    if (!savingRef.current) setAsking(false);
  });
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
    if (mountedRef.current) await attachRef.current();
  }

  // A source whose page is gone has no way to save: offering Save would do nothing.
  const savable = canSaveAllDirty();

  async function onSave() {
    const acts = editorCloseHandlers();
    if (!acts || !savable || savingRef.current) return;
    savingRef.current = true;
    setSaving(true);
    setSaveError(null);
    try {
      await acts.save();
      if (isEditorDirty()) return;
      setAsking(false);
      await finishAfterClean();
    } catch (err) {
      setSaveError(errorText(err));
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  }

  function onDiscard() {
    if (savingRef.current) return;
    discardAllDirty();
    clearEditorDraft();
    setSaveError(null);
    setAsking(false);
    void finishAfterClean();
  }

  return (
    <div
      className="fix-backdrop"
      onClick={() => {
        if (!savingRef.current) setAsking(false);
      }}
    >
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
        {saveError && (
          <p className="note status status--error" role="alert">
            {saveError}
          </p>
        )}
        <div className="card-buttons">
          {savable && (
            <button type="button" onClick={() => void onSave()} disabled={saving}>
              {saving ? "Saving…" : EDITOR_CLOSE_SAVE}
            </button>
          )}
          <button type="button" className="danger" onClick={onDiscard} disabled={saving}>
            {EDITOR_CLOSE_DISCARD}
          </button>
          <button
            ref={cancel}
            type="button"
            className="quiet"
            onClick={() => {
              if (!savingRef.current) setAsking(false);
            }}
            disabled={saving}
          >
            {EDITOR_CLOSE_CANCEL}
          </button>
        </div>
      </div>
    </div>
  );
}
