// Ephemeral toasts: the on-screen echo of a notice. The bell (notices.ts)
// stays the record; a toast only says "this just happened" for a few seconds.

import type { Notice, Notices } from "../../notices";

/** At most this many toasts are on screen; the oldest drop first. */
export const MAX_TOASTS = 3;
/** A burst: once MAX_TOASTS have been raised within this long, the rest of
    the burst goes to the bell without a toast. */
export const TOAST_BURST_MS = 800;

/** How long a plain toast stays (ms). */
export const TOAST_MS = 4_000;
/** A toast carrying a button gets longer to be reached. */
export const TOAST_ACTION_MS = 10_000;

export interface ToastState {
  /** Notice ids showing, oldest first. */
  ids: number[];
  /** Every notice up to this id has had its chance to raise a toast. */
  lastSeenId: number;
  /** When the newest toasts were raised (ms), for the burst guard. */
  raisedAt: number[];
}

export const NO_TOASTS: ToastState = { ids: [], lastSeenId: 0, raisedAt: [] };

/** A critical failure stays until it is dismissed. */
export function isSticky(notice: Notice): boolean {
  return notice.priority === "critical";
}

/** How long the toast stays (ms), or null when it waits to be dismissed. */
export function toastDuration(notice: Notice): number | null {
  if (isSticky(notice)) return null;
  return notice.durationMs ?? (notice.action ? TOAST_ACTION_MS : TOAST_MS);
}

/** Raises a toast for every notice added since the last look whose delivery
    asks for one, so several landing in one render all show. A bell-only
    notice (low or normal news, a Yes / No question) never pops up over the
    page. While the bell is open nothing shows, and what arrived meanwhile
    stays in the bell: toasts resume with the next new notice after it closes.
    `allow` skips interruptions (DND, Quiet Hours, category off) without
    replaying them later: lastSeenId still advances. While `ready` is false
    (startup hush state still loading), nothing is raised or marked seen. */
export function syncToasts(
  state: ToastState,
  notices: Notices,
  bellOpen = false,
  allow?: (notice: Notice) => boolean,
  ready = true,
): ToastState {
  if (!ready) return state;
  const lastSeenId = notices.next - 1;
  if (bellOpen) {
    return state.ids.length === 0 && state.lastSeenId === lastSeenId ? state : { ...state, ids: [], lastSeenId };
  }
  if (lastSeenId <= state.lastSeenId) return state;
  const fresh = notices.items
    .filter((n) => n.id > state.lastSeenId && n.delivery !== "bell" && (allow?.(n) ?? true))
    .sort((a, b) => a.id - b.id);
  let { ids, raisedAt } = state;
  for (const notice of fresh) {
    // The echo of a click is nowhere but its toast, so the burst guard never drops it.
    if (!notice.toastOnly) {
      const recent = raisedAt.filter((at) => notice.at - at < TOAST_BURST_MS);
      if (recent.length >= MAX_TOASTS) continue;
      raisedAt = [...recent, notice.at];
    }
    ids = [...ids, notice.id];
  }
  const byId = new Map(notices.items.map((n) => [n.id, n]));
  ids = ids.filter((id) => byId.has(id));
  // Over the limit the oldest goes first, but a toast that waits to be dismissed
  // outlasts the rest, and the echo of a click is never dropped before it has
  // shown: it is nowhere else, while a waiting toast is still in the bell.
  const unshown = (n: Notice) => n.toastOnly === true && n.id > state.lastSeenId;
  while (ids.length > MAX_TOASTS) {
    const gone =
      ids.find((id) => !isSticky(byId.get(id)!) && !unshown(byId.get(id)!)) ??
      ids.find((id) => !byId.get(id)!.toastOnly) ??
      ids[0];
    ids = ids.filter((id) => id !== gone);
  }
  return { ids, lastSeenId, raisedAt };
}

export function dismissToast(state: ToastState, id: number): ToastState {
  return state.ids.includes(id) ? { ...state, ids: state.ids.filter((n) => n !== id) } : state;
}

/** The notices to draw, oldest first. A notice the bell cleared is gone from
    the screen too; a pressed Undo shows without its button. */
export function visibleToasts(state: ToastState, notices: Notices): Notice[] {
  return state.ids.flatMap((id) => notices.items.find((n) => n.id === id) ?? []);
}
