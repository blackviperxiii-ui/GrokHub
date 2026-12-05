import { useEffect, useRef, useState } from "react";
import { getTaskDetail, type TaskDetail } from "./api";
import { startPoll } from "./features/poll/startPoll";
import { useModalFocus } from "./ui";

export const NO_STEPS = "No steps yet.";
export const NO_RESULT = "No result yet.";
export const LOADING_DETAIL = "Loading…";

/** How often a running task's window reads its steps and result again. */
export const DETAIL_POLL_MS = 2000;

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
    function read() {
      getTaskDetail(conversationId, taskId).then(
        (next) => {
          if (gone) return;
          setDetail(next);
          setNote(null);
        },
        (err) => {
          if (!gone) setNote(String(err));
        },
      );
    }
    read();
    const stop = live ? startPoll(read, { intervalMs: DETAIL_POLL_MS }) : undefined;
    return () => {
      gone = true;
      stop?.();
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
          <p className="error" role="alert">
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
