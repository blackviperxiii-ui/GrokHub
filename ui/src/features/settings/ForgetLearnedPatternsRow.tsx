import { useEffect, useRef, useState } from "react";
import { forgetLearnedPatterns, type LearnedView } from "../../api";
import "./ForgetLearnedPatternsRow.css";

export const FORGET_TITLE = "Forget learned patterns";
export const FORGET_DESCRIPTION =
  "Clears learned activity patterns, habits, chip rankings, routing memory, reactions, daily rhythm, Auto-Tune history, and Print Lab learned offsets. Keeps chat history, projects, Workboards, your pins, settings, quiet hours, mutes and dismissals, printer setup, and physical print history.";
export const FORGET_CONFIRM_SCOPE =
  "This permanently deletes all learned patterns on this device. Your chats, projects, Workboards, pins, settings, quiet hours, mutes, dismissals, printer setup, and physical print history stay untouched. It can't be undone.";
export const FORGET_CLEARED_NOTE =
  "Learned patterns forgotten. Learners are back on default rules.";
export const FORGET_ERROR_NOTE =
  "Could not forget every learned pattern right now. Nothing else was removed. Try again.";

type Phase = "idle" | "confirming" | "clearing" | "cleared" | "error";

interface ForgetLearnedPatternsRowProps {
  busy?: boolean;
  onCleared?: (view: LearnedView) => void;
}

/**
 * Unified "Forget learned patterns" control in Settings → Privacy & data.
 * Uses a single inline confirmation naming exact scope because deletion is
 * permanent. Never shows toasts, Bell items, or OS notifications.
 */
export function ForgetLearnedPatternsRow({
  busy = false,
  onCleared,
}: ForgetLearnedPatternsRowProps) {
  const [phase, setPhase] = useState<Phase>("idle");
  const cancelBtnRef = useRef<HTMLButtonElement | null>(null);
  const triggerBtnRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    if (phase === "confirming") {
      cancelBtnRef.current?.focus();
    }
  }, [phase]);

  async function runForget() {
    setPhase("clearing");
    try {
      const next = await forgetLearnedPatterns();
      setPhase("cleared");
      onCleared?.(next);
    } catch {
      setPhase("error");
    }
  }

  function handleCancel() {
    setPhase("idle");
    queueMicrotask(() => triggerBtnRef.current?.focus());
  }

  return (
    <div
      className="forget-patterns-row"
      role="group"
      aria-label={FORGET_TITLE}
      onKeyDown={(e) => {
        if (e.key === "Escape" && phase === "confirming") {
          e.preventDefault();
          handleCancel();
        }
      }}
    >
      <div className="forget-patterns-main">
        <div className="forget-patterns-copy">
          <h3 className="forget-patterns-title">{FORGET_TITLE}</h3>
          <p className="note forget-patterns-desc">{FORGET_DESCRIPTION}</p>
        </div>

        {(phase === "idle" || phase === "cleared" || phase === "error") && (
          <div className="forget-patterns-actions">
            <button
              ref={triggerBtnRef}
              type="button"
              className="quiet"
              disabled={busy}
              onClick={() => setPhase("confirming")}
            >
              {FORGET_TITLE}
            </button>
          </div>
        )}

        {phase === "clearing" && (
          <div className="forget-patterns-actions">
            <button type="button" className="quiet" disabled>
              Clearing…
            </button>
          </div>
        )}
      </div>

      {phase === "confirming" && (
        <div className="confirm forget-patterns-confirm" role="alertdialog" aria-labelledby="forget-patterns-confirm-title">
          <p id="forget-patterns-confirm-title" className="note warn">
            {FORGET_CONFIRM_SCOPE}
          </p>
          <div className="forget-patterns-confirm-actions">
            <button
              type="button"
              className="danger"
              onClick={() => void runForget()}
            >
              Forget
            </button>
            <button
              ref={cancelBtnRef}
              type="button"
              className="quiet"
              onClick={handleCancel}
            >
              Cancel
            </button>
          </div>
        </div>
      )}

      {phase === "clearing" && (
        <p className="note forget-patterns-status" role="status">
          Clearing…
        </p>
      )}

      {phase === "cleared" && (
        <p className="note forget-patterns-status" role="status">
          {FORGET_CLEARED_NOTE}
        </p>
      )}

      {phase === "error" && (
        <div className="forget-patterns-error" role="alert">
          <p className="note warn">{FORGET_ERROR_NOTE}</p>
          <button
            type="button"
            className="quiet"
            disabled={busy}
            onClick={() => void runForget()}
          >
            Retry
          </button>
        </div>
      )}
    </div>
  );
}
