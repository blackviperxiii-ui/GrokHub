// Ephemeral toasts: the on-screen echo of a notice. The bell (notices.ts)
// stays the record; a toast only says "this just happened" for a few seconds.

import { channelOf, type Notice, type Notices } from "../../notices";

/** At most this many toasts are on screen; the oldest drop first. */
export const MAX_TOASTS = 3;

/** How long a plain toast stays (ms). */
export const TOAST_MS = 4_000;
/** A toast carrying a button gets longer to be reached. */
export const TOAST_ACTION_MS = 10_000;
/** A critical toast (a failing print) stays until it has surely been seen. */
export const TOAST_CRITICAL_MS = 30_000;

/** Which notice last raised a toast, and how many times it had folded. */
export interface ToastSeen {
  id: number;
  count: number;
}

export interface ToastState {
  /** Notice ids showing, oldest first. */
  ids: number[];
  seen: ToastSeen | null;
}

export const NO_TOASTS: ToastState = { ids: [], seen: null };

export function toastDuration(notice: Notice): number {
  if (notice.durationMs !== undefined) return notice.durationMs;
  if (notice.priority === "critical") return TOAST_CRITICAL_MS;
  return notice.action ? TOAST_ACTION_MS : TOAST_MS;
}

/** Raises a toast when the newest notice is one not yet shown, or folded
    another repeat into the one on screen (its count went up). A notice on
    the bell channel (a Yes / No question) waits in the bell instead, so it
    never pops up over the page. */
export function syncToasts(state: ToastState, notices: Notices): ToastState {
  const top = notices.items.find((n) => channelOf(n) !== "bell");
  if (!top || (state.seen?.id === top.id && state.seen.count === top.count)) return state;
  const ids = [...state.ids.filter((id) => id !== top.id), top.id].slice(-MAX_TOASTS);
  return { ids, seen: { id: top.id, count: top.count } };
}

export function dismissToast(state: ToastState, id: number): ToastState {
  return state.ids.includes(id) ? { ...state, ids: state.ids.filter((n) => n !== id) } : state;
}

/** The notices to draw, oldest first. A notice the bell cleared is gone from
    the screen too; a pressed Undo shows without its button. */
export function visibleToasts(state: ToastState, notices: Notices): Notice[] {
  return state.ids.flatMap((id) => notices.items.find((n) => n.id === id) ?? []);
}
