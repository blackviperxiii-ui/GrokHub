import { useCallback, useEffect, useState } from "react";
import { shownText, type Notice, type Notices } from "../../notices";
import { dismissToast, NO_TOASTS, syncToasts, toastDuration, visibleToasts } from "./toasts";
import "./Toasts.css";

function ToastItem({
  notice,
  onDismiss,
  onAction,
}: {
  notice: Notice;
  onDismiss: (id: number) => void;
  onAction: (notice: Notice) => void;
}) {
  const ms = toastDuration(notice);
  // A repeat folds into this toast and starts its time again.
  useEffect(() => {
    const timer = window.setTimeout(() => onDismiss(notice.id), ms);
    return () => window.clearTimeout(timer);
  }, [notice.id, notice.count, ms, onDismiss]);
  return (
    <li className={`toast ${notice.kind}`} role={notice.kind === "error" ? "alert" : "status"}>
      <span className="toast-text">{shownText(notice)}</span>
      {notice.action && (
        <button
          type="button"
          className="toast-action"
          onClick={() => {
            onDismiss(notice.id);
            onAction(notice);
          }}
        >
          {notice.action.label}
        </button>
      )}
      <button type="button" className="toast-close" aria-label="Dismiss" onClick={() => onDismiss(notice.id)}>
        <svg viewBox="0 0 24 24" width="12" height="12" aria-hidden="true" focusable="false">
          <path d="M6 6l12 12M18 6 6 18" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
        </svg>
      </button>
    </li>
  );
}

/** The toasts in the corner: each new or repeated notice shows for a few
 * seconds without opening the bell, which keeps the full history. Pressing a
 * toast's button runs the same action as the bell's and dismisses the toast. */
export function ToastStack({ notices, onAction }: { notices: Notices; onAction: (notice: Notice) => void }) {
  const [state, setState] = useState(NO_TOASTS);
  const next = syncToasts(state, notices);
  if (next !== state) setState(next);
  const dismiss = useCallback((id: number) => setState((now) => dismissToast(now, id)), []);
  const shown = visibleToasts(next, notices);
  if (shown.length === 0) return null;
  return (
    <ul className="toast-stack" aria-label="Recent notifications">
      {shown.map((n) => (
        <ToastItem
          key={n.id}
          notice={n}
          onDismiss={dismiss}
          onAction={onAction}
        />
      ))}
    </ul>
  );
}
