import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { X } from "lucide-react";
import { shownText, type Notice, type NoticeAction, type Notices } from "../../notices";
import { dismissToast, NO_TOASTS, syncToasts, toastDuration, visibleToasts } from "./toasts";
import "./Toasts.css";

function ToastItem({
  notice,
  onDismiss,
  onAction,
}: {
  notice: Notice;
  onDismiss: (id: number, advanceFocus?: boolean) => void;
  onAction: (notice: Notice, action: NoticeAction) => void;
}) {
  const ms = toastDuration(notice);
  const itemRef = useRef<HTMLLIElement>(null);
  const hoveredRef = useRef(false);
  const [paused, setPaused] = useState(false);
  const timerStateRef = useRef<{ key: string; remaining: number; startedAt: number | null }>({
    key: "",
    remaining: ms,
    startedAt: null,
  });
  const timerKey = `${notice.id}:${notice.count}:${ms}`;

  // A repeat folds into this toast and starts its time again; hover/focus pauses it.
  useEffect(() => {
    const state = timerStateRef.current;
    if (state.key !== timerKey) {
      state.key = timerKey;
      state.remaining = ms;
      state.startedAt = null;
    }
    if (paused) return;
    state.startedAt = Date.now();
    const id = window.setTimeout(() => onDismiss(notice.id, false), state.remaining);
    return () => {
      window.clearTimeout(id);
      if (state.startedAt !== null) {
        state.remaining = Math.max(0, state.remaining - (Date.now() - state.startedAt));
        state.startedAt = null;
      }
    };
  }, [timerKey, ms, paused, notice.id, onDismiss]);

  // Live-region role stays on an inner node so the <li> keeps its listitem
  // role (axe "list" rule). The stack itself stays a real <ul>.
  const critical = notice.priority === "critical";
  const liveRole = notice.kind === "error" || critical ? "alert" : "status";

  return (
    <li
      ref={itemRef}
      data-toast-id={notice.id}
      className={`toast ${notice.kind}${critical ? " critical" : ""}${notice.secondary ? " two-actions" : ""}`}
      onMouseEnter={() => {
        hoveredRef.current = true;
        setPaused(true);
      }}
      onMouseLeave={() => {
        hoveredRef.current = false;
        if (!itemRef.current?.contains(document.activeElement)) setPaused(false);
      }}
      onFocusCapture={() => setPaused(true)}
      onBlurCapture={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget) && !hoveredRef.current) setPaused(false);
      }}
    >
      <div role={liveRole} className="toast-body">
        <span className="toast-text">{shownText(notice)}</span>
        {[notice.action, notice.secondary].map(
          (action) =>
            action && (
              <button
                key={action.kind}
                type="button"
                className="toast-action"
                onClick={() => {
                  onDismiss(notice.id, false);
                  onAction(notice, action);
                }}
              >
                {action.label}
              </button>
            ),
        )}
        <button
          type="button"
          className="toast-close"
          aria-label="Dismiss"
          onClick={() => onDismiss(notice.id, true)}
        >
          <X size={12} strokeWidth={1.8} aria-hidden focusable={false} />
        </button>
      </div>
    </li>
  );
}

/** The toasts in the corner: each new or repeated notice shows for a few
 * seconds without opening the bell, which keeps the full history. Pressing a
 * toast's button runs the same action as the bell's and dismisses the toast. */
export function ToastStack({
  notices,
  onAction,
  suppressed = false,
}: {
  notices: Notices;
  /** `action` is the button pressed: the notice's `action` or its `secondary`. */
  onAction: (notice: Notice, action: NoticeAction) => void;
  suppressed?: boolean;
}) {
  const [state, setState] = useState(NO_TOASTS);
  const next = syncToasts(state, notices);
  if (next !== state) setState(next);
  const shown = visibleToasts(next, notices);
  const stackRef = useRef<HTMLUListElement>(null);
  const prevFocusRef = useRef<HTMLElement | null>(null);
  const pendingFocusRef = useRef<number | null>(null);

  const dismiss = useCallback((id: number, advanceFocus = false) => {
    if (advanceFocus && stackRef.current) {
      const items = [...stackRef.current.querySelectorAll<HTMLElement>("[data-toast-id]")];
      const idx = items.findIndex((el) => el.dataset.toastId === String(id));
      if (idx >= 0 && items[idx]?.contains(document.activeElement)) {
        pendingFocusRef.current = idx;
      }
    }
    setState((now) => dismissToast(now, id));
  }, []);

  useLayoutEffect(() => {
    const idx = pendingFocusRef.current;
    if (idx === null) return;
    pendingFocusRef.current = null;
    if (shown.length > 0 && stackRef.current) {
      const targetId = shown[Math.min(idx, shown.length - 1)]?.id;
      const targetItem =
        targetId !== undefined
          ? stackRef.current.querySelector<HTMLElement>(`[data-toast-id="${targetId}"]`)
          : null;
      const focusable = targetItem?.querySelector<HTMLButtonElement>(".toast-close, .toast-action, button");
      focusable?.focus({ preventScroll: true });
    } else if (prevFocusRef.current && prevFocusRef.current.isConnected) {
      prevFocusRef.current.focus({ preventScroll: true });
      prevFocusRef.current = null;
    }
  }, [shown]);

  if (suppressed || shown.length === 0) return null;
  return (
    <ul
      ref={stackRef}
      className="toast-stack"
      aria-label="Recent notifications"
      onFocusCapture={(e) => {
        if (e.relatedTarget instanceof HTMLElement && !e.currentTarget.contains(e.relatedTarget)) {
          prevFocusRef.current = e.relatedTarget;
        }
      }}
    >
      {shown.map((n) => (
        <ToastItem key={n.id} notice={n} onDismiss={dismiss} onAction={onAction} />
      ))}
    </ul>
  );
}
