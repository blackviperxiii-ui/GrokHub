import { useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { X } from "lucide-react";
import { shownText, type Notice, type NoticeAction, type Notices } from "../../notices";
import { dismissToast, isSticky, NO_TOASTS, syncToasts, toastDuration, visibleToasts } from "./toasts";
import { usePoll } from "../poll/usePoll";
import { measureComposerClearance } from "./composerClearance";
import "./Toasts.css";

/** How often a visible stack checks that it still clears the message box (ms). */
const CLEARANCE_CHECK_MS = 250;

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
    remaining: ms ?? 0,
    startedAt: null,
  });
  const timerKey = `${notice.id}:${notice.count}:${ms}`;

  // A repeat folds into this toast and starts its time again; hover/focus pauses it.
  useEffect(() => {
    if (ms === null) return;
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
  // Only a critical failure interrupts a screen reader; the rest wait their turn.
  const critical = isSticky(notice);
  const liveRole = critical ? "alert" : "status";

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
        <span
          className="toast-text"
          role={notice.action?.kind === "channelPair" ? "button" : undefined}
          tabIndex={notice.action?.kind === "channelPair" ? 0 : undefined}
          onClick={() => {
            if (notice.action?.kind === "channelPair" || notice.secondary?.kind === "channelIgnore") {
              onDismiss(notice.id, false);
              onAction(notice, { kind: "channels", label: "Open" });
            }
          }}
          onKeyDown={(event) => {
            if (event.key !== "Enter" && event.key !== " ") return;
            if (notice.action?.kind !== "channelPair" && notice.secondary?.kind !== "channelIgnore") return;
            event.preventDefault();
            onDismiss(notice.id, false);
            onAction(notice, { kind: "channels", label: "Open" });
          }}
        >
          {shownText(notice)}
        </span>
        {[notice.action, notice.secondary].map(
          (action) =>
            action && (
              <button
                key={action.kind}
                type="button"
                className="toast-action"
                onClick={(event) => {
                  event.stopPropagation();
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

/** The toasts in the corner: a notice that asks for one shows for a few
 * seconds without opening the bell, which keeps the full history. Pressing a
 * toast's button runs the same action as the bell's and dismisses the toast. */
export function ToastStack({
  notices,
  onAction,
  onDismiss,
  suppressed = false,
  bellOpen = false,
  allowToast,
  ready = true,
}: {
  notices: Notices;
  /** `action` is the button pressed: the notice's `action` or its `secondary`. */
  onAction: (notice: Notice, action: NoticeAction) => void;
  /** A toast left the stack: closed, timed out, pressed, pushed out or dropped. */
  onDismiss?: (notice: Notice) => void;
  /** Hidden for now (a dialog or the Activity list is open); they return after. */
  suppressed?: boolean;
  /** The bell is open: it shows everything, so the toasts go for good. */
  bellOpen?: boolean;
  /** Extra interruption gate (DND, Quiet Hours, category). Skipped notices are
   * not replayed when the gate opens again. */
  allowToast?: (notice: Notice) => boolean;
  /** False while startup notification/hush state is still loading. */
  ready?: boolean;
}) {
  const [state, setState] = useState(NO_TOASTS);
  const next = syncToasts(state, notices, bellOpen, allowToast, ready);
  if (next !== state) setState(next);
  const shown = visibleToasts(next, notices);
  const lastShownRef = useRef<Notice[]>([]);
  useEffect(() => {
    const still = new Set(shown.map((n) => n.id));
    const gone = lastShownRef.current.filter((n) => !still.has(n.id));
    lastShownRef.current = shown;
    for (const notice of gone) onDismiss?.(notice);
  }, [shown, onDismiss]);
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

  const drawn = !suppressed && shown.length > 0;
  // The stack rises above a message box in its corner, and follows it as the
  // box grows or the page changes.
  const [clearance, setClearance] = useState(0);
  const checkClearance = useCallback(() => {
    const width = stackRef.current?.getBoundingClientRect().width;
    if (width) setClearance(measureComposerClearance(width));
  }, []);
  useLayoutEffect(() => {
    if (drawn) checkClearance();
  }, [drawn, checkClearance]);
  usePoll(checkClearance, { intervalMs: CLEARANCE_CHECK_MS, enabled: drawn });

  if (!drawn) return null;
  return (
    <ul
      ref={stackRef}
      className="toast-stack"
      style={{ "--toast-clearance": `${clearance}px` } as CSSProperties}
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
