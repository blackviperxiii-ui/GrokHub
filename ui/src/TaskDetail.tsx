import { useEffect, useRef, useState } from "react";
import { getTaskDetail, type TaskDetail } from "./api";
import { errorText } from "./errorText";
import { useModalFocus } from "./ui";

export const NO_STEPS = "No steps yet.";
export const NO_RESULT = "No result yet.";
export const LOADING_DETAIL = "Loading…";

/** How often a running task's window reads its steps and result again. */
export const DETAIL_POLL_MS = 2000;
/** Maximum backoff between failed detail polls while open. */
export const DETAIL_POLL_MAX_MS = 30000;

/** A task's steps and result, read when the window opens and, while the task
 * still runs, every {@link DETAIL_POLL_MS}. Both are the task's own output,
 * so they show as plain text, never as Markdown. */
export function TaskDetailWindow({
  conversationId,
  taskId,
  label = `Helper ${taskId}`,
  live = false,
  onClose,
}: {
  conversationId: string;
  taskId: string;
  /** The window's name; a helper by default. */
  label?: string;
  /** The task still runs, so what it wrote so far is read again. */
  live?: boolean;
  onClose: () => void;
}) {
  const [detail, setDetail] = useState<TaskDetail | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const close = useRef<HTMLButtonElement>(null);
  const box = useRef<HTMLDivElement>(null);
  useModalFocus(box);

  useEffect(() => {
    let gone = false;
    let timer: number | undefined;
    let failures = 0;
    let pausedByHide = false;
    let inFlight = false;
    let seq = 0;

    function clearTimer() {
      if (timer !== undefined) {
        window.clearTimeout(timer);
        timer = undefined;
      }
    }

    function scheduleNext() {
      clearTimer();
      if (gone || !live) return;
      if (typeof document !== "undefined" && document.visibilityState === "hidden") {
        pausedByHide = true;
        return;
      }
      const delay = Math.min(DETAIL_POLL_MS * 2 ** failures, DETAIL_POLL_MAX_MS);
      timer = window.setTimeout(() => {
        if (gone) return;
        if (typeof document !== "undefined" && document.visibilityState === "hidden") {
          pausedByHide = true;
          return;
        }
        void read();
      }, delay);
    }

    function read() {
      if (inFlight || gone) return Promise.resolve();
      inFlight = true;
      const mySeq = ++seq;
      return getTaskDetail(conversationId, taskId).then(
        (next) => {
          inFlight = false;
          if (gone || mySeq !== seq) return;
          failures = 0;
          setDetail(next);
          setNote(null);
          scheduleNext();
        },
        (err) => {
          inFlight = false;
          if (gone || mySeq !== seq) return;
          failures += 1;
          const message = errorText(err);
          setNote((prev) => (prev === message ? prev : message));
          scheduleNext();
        },
      );
    }

    function onVisibility() {
      if (typeof document === "undefined" || !live) return;
      if (document.visibilityState === "hidden") {
        pausedByHide = true;
        clearTimer();
      } else if (pausedByHide) {
        pausedByHide = false;
        void read();
      }
    }

    void read();
    if (live && typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibility);
    }
    return () => {
      gone = true;
      clearTimer();
      if (live && typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibility);
      }
    };
  }, [conversationId, taskId, live]);

  useEffect(() => {
    close.current?.focus();
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  return (
    <div className="fix-backdrop" onClick={onClose}>
      <div
        ref={box}
        className="card fix-window"
        role="dialog"
        aria-modal="true"
        aria-label={label}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="fix-head">
          <h2>{label}</h2>
          <button ref={close} type="button" className="quiet" onClick={onClose}>
            Close
          </button>
        </div>
        {!detail && !note && (
          <p className="status" role="status">
            {LOADING_DETAIL}
          </p>
        )}
        {note && (
          <p className="error" role={detail ? "status" : "alert"}>
            {note}
          </p>
        )}
        {detail && (
          <>
            {detail.steps.length > 0 ? (
              <ol className="task-steps" aria-label="Steps">
                {detail.steps.map((step, i) => (
                  <li key={i}>{step}</li>
                ))}
              </ol>
            ) : (
              <p className="empty">{NO_STEPS}</p>
            )}
            <pre className="task-result" tabIndex={0} role="region" aria-label="Result">
              {detail.result || NO_RESULT}
            </pre>
          </>
        )}
      </div>
    </div>
  );
}
