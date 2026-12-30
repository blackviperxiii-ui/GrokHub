// The Notifications menu's model: the record of things that happened while
// you weren't looking. Work that is running or lined up lives in Activity
// (activity.ts); this keeps what finished, failed or needs a look later.
// The bell's entries are kept in localStorage, so a reload keeps what is unread.

import { compareReleases } from "./features/shell-update/releaseOrder";

export type NoticeKind = "info" | "success" | "error";

/** The one thing a notification's button does. */
export type NoticeAction =
  /** Opens the chat with this text in the box, ready to send. */
  | { kind: "draft"; label: string; text: string }
  /** Opens a screen: a chat (that conversation when `id` is set), Automations,
   * or a Settings section. */
  | { kind: "chat"; label: string; id?: string }
  | { kind: "automations"; label: string }
  /** Opens Print Lab on its printers, at `printer` when it is named. */
  | { kind: "printLab"; label: string; printer?: string }
  | { kind: "workboard"; label: string }
  | { kind: "pulse"; label: string }
  | { kind: "settings"; label: string; section: "about" | "localAi" }
  /** Puts the cards the Workboard tidy archived back in Todo. */
  | { kind: "undoSweep"; label: string }
  /** Undoes a soft-deleted Personal memory card within the Undo toast window. */
  | { kind: "undoForget"; label: string; id: string }
  /** Undoes a reversible Home Command Center triage action within the toast window. */
  | { kind: "undoHomeTriage"; label: string; id: string }
  /** The plan nudge's Details: opens Settings → Account. */
  | { kind: "planDetails"; label: string }
  /** The plan nudge's Not now. */
  | { kind: "planMute"; label: string }
  /** The free cloud question's Yes and No. */
  | { kind: "freeCloudYes"; label: string }
  | { kind: "freeCloudNo"; label: string };

/** How much a notice matters. An error is "high" unless it says otherwise;
 * everything else is "normal". Only "critical" stays on screen until dismissed. */
export type NoticePriority = "critical" | "high" | "normal" | "low";

/** Where a notice shows: the bell only, a toast and the bell, or a toast alone. */
export type NoticeDelivery = "bell" | "toast+bell" | "toastOnly";

export interface Notice {
  id: number;
  kind: NoticeKind;
  text: string;
  /** When it last happened (ms). */
  at: number;
  /** Repeats fold into one entry, shown "(x2)". */
  count: number;
  action?: NoticeAction;
  /** The No beside a Yes / No notice's `action`. Such a notice raises no toast. */
  decline?: NoticeAction;
  /** A second way on, beside `action`: "Open Automations" next to "Find the cause". */
  secondary?: NoticeAction;
  /** Where it came from, shown under the words: "Chat: Trip plans", "Workboard". */
  from?: string;
  /** Optional custom toast lifetime (ms). */
  durationMs?: number;
  /** Echoes the user's own click (with its Undo): a toast, never kept in the menu. */
  toastOnly?: boolean;
  /** Clicked, or marked by Mark all read. Until then the entry is styled unread. */
  read: boolean;
  /** The bell was opened with this entry listed, so it is off the badge. */
  seen: boolean;
  /** Notices with the same key are one entry, updated in place. */
  dedupKey?: string;
  priority: NoticePriority;
  delivery: NoticeDelivery;
}

/** What a caller may say about a notice beyond its kind and words. */
export interface NoticeOptions {
  action?: NoticeAction;
  decline?: NoticeAction;
  secondary?: NoticeAction;
  from?: string;
  durationMs?: number;
  dedupKey?: string;
  /** The key names one event, not a kind of event: seeing it again changes nothing. */
  once?: boolean;
  priority?: NoticePriority;
  delivery?: NoticeDelivery;
}

export interface Notices {
  items: Notice[];
  /** The next id. Ids only go up, so a toast can tell new from already shown. */
  next: number;
  /** The newest update version the user has seen or cleared: it and anything
   * older never notify again. */
  skippedUpdate?: string;
}

/** The bell keeps this many; the oldest drop. */
export const NOTICE_CAP = 50;
/** As many toast-only entries as can be on screen at once. */
const TOAST_ONLY_CAP = 3;
/** The same unkeyed words within this long fold into one entry. */
export const FOLD_WINDOW_MS = 5 * 60_000;
/** Repeats this close together update the entry in place: no new toast, no new badge. */
export const COALESCE_MS = 30_000;
/** Where the bell's entries are kept between reloads. */
export const NOTICES_STORAGE_KEY = "shell.notices.v1";

const UPDATE_KEY = "update:";
const RANK: Record<NoticePriority, number> = { low: 0, normal: 1, high: 2, critical: 3 };

export const NO_NOTICES: Notices = { items: [], next: 1 };

function sameAction(a?: NoticeAction, b?: NoticeAction): boolean {
  return JSON.stringify(a ?? null) === JSON.stringify(b ?? null);
}

/** Caps history and toast-only entries apart, so clicks never push history out. */
function capped(items: Notice[]): Notice[] {
  let toasts = 0;
  let kept = 0;
  return items.filter((n) => (n.toastOnly ? ++toasts <= TOAST_ONLY_CAP : ++kept <= NOTICE_CAP));
}

function isOneTime(action?: NoticeAction): boolean {
  return action?.kind === "undoSweep" || action?.kind === "undoForget" || action?.kind === "undoHomeTriage";
}

/** Remembers the newest update version among entries the user has now dealt with. */
function skipping(notices: Notices, handled: Notice[]): Notices {
  let skipped = notices.skippedUpdate;
  for (const n of handled) {
    if (!n.dedupKey?.startsWith(UPDATE_KEY)) continue;
    const version = n.dedupKey.slice(UPDATE_KEY.length);
    if (!skipped || compareReleases(version, skipped) > 0) skipped = version;
  }
  return skipped === notices.skippedUpdate ? notices : { ...notices, skippedUpdate: skipped };
}

/** Adds a notification, newest first.
 *
 * A repeat updates its entry instead of stacking: the same `dedupKey`, or with
 * no key the same kind, words, place and buttons within FOLD_WINDOW_MS. The
 * update is silent (same id, same place, count + 1) when it follows within
 * COALESCE_MS, or when a keyed entry was already seen at this priority or a
 * higher one. Otherwise the entry alerts again: it takes a new id, moves to
 * the top and is unread. */
export function pushNotice(
  notices: Notices,
  kind: NoticeKind,
  text: string,
  now: number,
  opts: NoticeOptions = {},
): Notices {
  if (opts.delivery === "toastOnly") return pushToastOnly(notices, kind, text, now, opts);
  const priority = opts.priority ?? (kind === "error" ? "high" : "normal");
  const delivery: NoticeDelivery = opts.decline
    ? "bell"
    : (opts.delivery ?? (RANK[priority] >= RANK.high ? "toast+bell" : "bell"));
  const fresh: Notice = {
    id: notices.next,
    kind,
    text,
    at: now,
    count: 1,
    ...(opts.action ? { action: opts.action } : {}),
    ...(opts.decline ? { decline: opts.decline } : {}),
    ...(opts.secondary ? { secondary: opts.secondary } : {}),
    ...(opts.from !== undefined ? { from: opts.from } : {}),
    ...(opts.durationMs !== undefined ? { durationMs: opts.durationMs } : {}),
    ...(opts.dedupKey !== undefined ? { dedupKey: opts.dedupKey } : {}),
    read: false,
    seen: false,
    priority,
    delivery,
  };
  const old = notices.items.find((n) =>
    n.toastOnly
      ? false
      : fresh.dedupKey !== undefined
        ? n.dedupKey === fresh.dedupKey
        : n.dedupKey === undefined &&
          now - n.at <= FOLD_WINDOW_MS &&
          n.kind === kind &&
          n.text === text &&
          n.from === fresh.from &&
          sameAction(n.action, fresh.action) &&
          sameAction(n.decline, fresh.decline) &&
          sameAction(n.secondary, fresh.secondary),
  );
  if (!old) return { ...notices, items: capped([fresh, ...notices.items]), next: notices.next + 1 };
  if (opts.once) return notices;
  const escalated = RANK[priority] > RANK[old.priority];
  const repeat: Notice = { ...fresh, count: old.count + 1, priority: escalated ? priority : old.priority };
  if (!escalated && (now - old.at <= COALESCE_MS || (old.dedupKey !== undefined && old.seen))) {
    const kept: Notice = { ...repeat, id: old.id, read: old.read, seen: old.seen };
    return { ...notices, items: notices.items.map((n) => (n === old ? kept : n)) };
  }
  return { ...notices, items: [repeat, ...notices.items.filter((n) => n !== old)], next: notices.next + 1 };
}

/** Shows a toast for something the user just clicked: not unread, not in the menu. */
export function pushToastOnly(
  notices: Notices,
  kind: NoticeKind,
  text: string,
  now: number,
  opts: Pick<NoticeOptions, "action" | "from" | "durationMs" | "priority"> = {},
): Notices {
  const notice: Notice = {
    id: notices.next,
    kind,
    text,
    at: now,
    count: 1,
    ...(opts.action ? { action: opts.action } : {}),
    ...(opts.from !== undefined ? { from: opts.from } : {}),
    ...(opts.durationMs !== undefined ? { durationMs: opts.durationMs } : {}),
    toastOnly: true,
    read: true,
    seen: true,
    priority: opts.priority ?? (kind === "error" ? "high" : "normal"),
    delivery: "toastOnly",
  };
  return { ...notices, items: capped([notice, ...notices.items]), next: notices.next + 1 };
}

/** A new version is ready. One entry per version, quiet in the bell; a newer
 * version replaces an older one's entry. A version the user has already seen
 * or cleared, and anything older, is not announced again. */
export function pushUpdateNotice(notices: Notices, version: string, now: number): Notices {
  if (notices.skippedUpdate && compareReleases(version, notices.skippedUpdate) <= 0) return notices;
  const dedupKey = UPDATE_KEY + version;
  if (notices.items.some((n) => n.dedupKey === dedupKey)) return notices;
  const items = notices.items.filter((n) => !n.dedupKey?.startsWith(UPDATE_KEY));
  return pushNotice({ ...notices, items }, "info", `Version ${version} is ready to install.`, now, {
    action: { kind: "settings", label: "Open About", section: "about" },
    from: "Settings › About",
    dedupKey,
    priority: "low",
  });
}

/** How many entries the bell's number counts: unread and not yet seen in the open menu. */
export function unreadCount(notices: Notices): number {
  return notices.items.filter((n) => !n.toastOnly && !n.read && !n.seen).length;
}

/** Opening the menu clears the number. Each entry stays styled unread until
 * it is clicked or Mark all read is pressed. */
export function markSeen(notices: Notices): Notices {
  const fresh = notices.items.filter((n) => !n.seen);
  if (fresh.length === 0) return notices;
  return skipping({ ...notices, items: notices.items.map((n) => (n.seen ? n : { ...n, seen: true })) }, fresh);
}

/** Clicking an entry reads it. */
export function markNoticeRead(notices: Notices, id: number): Notices {
  const picked = notices.items.find((n) => n.id === id);
  if (!picked || picked.read) return notices;
  const items = notices.items.map((n) => (n === picked ? { ...n, read: true, seen: true } : n));
  return skipping({ ...notices, items }, [picked]);
}

export function markAllRead(notices: Notices): Notices {
  const unread = notices.items.filter((n) => !n.read);
  if (unread.length === 0) return notices;
  const items = notices.items.map((n) => (n.read ? n : { ...n, read: true, seen: true }));
  return skipping({ ...notices, items }, unread);
}

export function clearNotices(notices: Notices): Notices {
  return { ...skipping(notices, notices.items), items: [] };
}

/** A pressed one-time button (Undo) is spent: the entry stays as the record,
 * without it. Buttons that open something stay, since opening twice is fine. */
export function spendAction(notices: Notices, id: number): Notices {
  if (!isOneTime(notices.items.find((n) => n.id === id)?.action)) return notices;
  return {
    ...notices,
    items: notices.items.map((n) => (n.id === id ? { ...n, action: undefined } : n)),
  };
}

/** An answered Yes / No notice leaves the menu, and the unread count with it. */
export function removeNotice(notices: Notices, id: number): Notices {
  const gone = notices.items.find((n) => n.id === id && !n.toastOnly);
  if (!gone) return notices;
  return skipping({ ...notices, items: notices.items.filter((n) => n !== gone) }, [gone]);
}

function isRecord(raw: unknown): raw is Record<string, unknown> {
  return typeof raw === "object" && raw !== null;
}

/** A saved button. A one-time Undo does not outlive the session that offered it. */
function parseAction(raw: unknown): NoticeAction | undefined {
  if (!isRecord(raw) || typeof raw.label !== "string") return undefined;
  const { kind, label } = raw;
  switch (kind) {
    case "draft":
      return typeof raw.text === "string" ? { kind, label, text: raw.text } : undefined;
    case "chat":
      return typeof raw.id === "string" ? { kind, label, id: raw.id } : { kind, label };
    case "settings":
      return raw.section === "about" || raw.section === "localAi" ? { kind, label, section: raw.section } : undefined;
    case "printLab":
      return typeof raw.printer === "string" ? { kind, label, printer: raw.printer } : { kind, label };
    case "automations":
    case "workboard":
    case "pulse":
    case "planDetails":
    case "planMute":
    case "freeCloudYes":
    case "freeCloudNo":
      return { kind, label };
    default:
      return undefined;
  }
}

function parseNotice(raw: unknown): Notice | null {
  if (!isRecord(raw)) return null;
  const { id, kind, text, at, count, priority } = raw;
  if (typeof id !== "number" || !Number.isSafeInteger(id) || id < 1 || id >= MAX_SAVED_ID) return null;
  if (kind !== "info" && kind !== "success" && kind !== "error") return null;
  if (typeof text !== "string" || typeof at !== "number" || !Number.isFinite(at)) return null;
  if (priority !== "critical" && priority !== "high" && priority !== "normal" && priority !== "low") return null;
  const action = parseAction(raw.action);
  const decline = parseAction(raw.decline);
  const secondary = parseAction(raw.secondary);
  // A Yes / No notice that lost a button can no longer be answered.
  if (raw.decline !== undefined && (!action || !decline)) return null;
  return {
    id,
    kind,
    text,
    at,
    count: typeof count === "number" && Number.isSafeInteger(count) && count > 0 ? count : 1,
    ...(action ? { action } : {}),
    ...(decline ? { decline } : {}),
    ...(secondary ? { secondary } : {}),
    ...(typeof raw.from === "string" ? { from: raw.from } : {}),
    ...(typeof raw.dedupKey === "string" ? { dedupKey: raw.dedupKey } : {}),
    read: raw.read === true,
    seen: raw.seen === true || raw.read === true,
    priority,
    // A restored entry is history: its toast moment has passed.
    delivery: "bell",
  };
}

type NoticeStore = Pick<Storage, "getItem" | "setItem">;

/** Ids only count up, so a saved one near the number limit would stall them. */
const MAX_SAVED_ID = 2 ** 31;

function browserStore(): NoticeStore | undefined {
  try {
    return typeof localStorage === "undefined" ? undefined : localStorage;
  } catch {
    return undefined;
  }
}

/** The bell as it was saved. Anything missing or malformed is left out. */
export function loadNotices(store: NoticeStore | undefined = browserStore()): Notices {
  let saved: unknown;
  try {
    saved = JSON.parse(store?.getItem(NOTICES_STORAGE_KEY) ?? "null");
  } catch {
    return NO_NOTICES;
  }
  if (!isRecord(saved)) return NO_NOTICES;
  const seenIds = new Set<number>();
  const items = (Array.isArray(saved.items) ? saved.items : [])
    .flatMap((raw) => parseNotice(raw) ?? [])
    .filter((n) => !seenIds.has(n.id) && seenIds.add(n.id))
    .slice(0, NOTICE_CAP);
  const next = Math.max(
    1,
    typeof saved.next === "number" && Number.isSafeInteger(saved.next) && saved.next <= MAX_SAVED_ID ? saved.next : 1,
    ...items.map((n) => n.id + 1),
  );
  return {
    items,
    next,
    ...(typeof saved.skippedUpdate === "string" ? { skippedUpdate: saved.skippedUpdate } : {}),
  };
}

/** Saves the bell's entries. Toast-only echoes are never kept, and neither is
 * an update entry: after a restart the shell says again whether one is still
 * waiting, so an installed version can't linger as "ready to install". A full
 * or blocked store loses nothing but the reload. */
export function saveNotices(notices: Notices, store: NoticeStore | undefined = browserStore()): void {
  const items = notices.items.filter((n) => !n.toastOnly && !n.dedupKey?.startsWith(UPDATE_KEY)).slice(0, NOTICE_CAP);
  const kept: Notices = { ...notices, items };
  try {
    store?.setItem(NOTICES_STORAGE_KEY, JSON.stringify(kept));
  } catch {
    // Private mode or a full disk: the bell still works for this session.
  }
}

/** The number on the bell: hidden at 0, "99+" past 99. */
export function unreadBadge(unread: number): string {
  if (unread <= 0) return "";
  return unread > 99 ? "99+" : String(unread);
}

/** The entry's words, with how many times it happened. */
export function shownText(notice: Notice): string {
  return notice.count > 1 ? `${notice.text} (x${notice.count})` : notice.text;
}

/** "Chat: Trip plans", or "Chat" when the chat has no name yet. */
export function chatFrom(title?: string): string {
  const name = title?.trim();
  return name ? `Chat: ${name}` : "Chat";
}

/** "just now", "5 min ago", "2 h ago", then the clock time. */
export function noticeAge(at: number, now: number): string {
  const mins = Math.floor(Math.max(0, now - at) / 60_000);
  if (mins < 1) return "just now";
  if (mins < 60) return `${mins} min ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours} h ago`;
  return new Date(at).toLocaleString();
}
