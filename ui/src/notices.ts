// The Notifications menu's model: the record of things that happened while
// you weren't looking. Work that is running or lined up lives in Activity
// (activity.ts); this keeps what finished, failed or needs a look later.
// Session only, like the window app's bell.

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

/** Where a notice shows inside the window. The desktop notification is not
 * one of these: the desktop sends it itself, and only while the window is
 * not the one in front (`decide_delivery` in src-tauri/src/os_extras.rs). */
export type NoticeChannel =
  /** A toast for a few seconds, never kept in the menu. */
  | "toast"
  /** Kept in the menu, never a toast over the page. */
  | "bell"
  /** A toast now and an entry in the menu. */
  | "both";

/** How loudly a notice shows. `critical` stays on screen far longer. */
export type NoticePriority = "critical" | "high";

/** What a notice may carry beyond its words and first button. */
export interface NoticeExtras {
  secondary?: NoticeAction;
  priority?: NoticePriority;
  channel?: NoticeChannel;
}

export interface Notice {
  id: number;
  kind: NoticeKind;
  text: string;
  /** When it last happened (ms). */
  at: number;
  /** The same words in a row fold into one entry, shown "(x2)". */
  count: number;
  action?: NoticeAction;
  /** The No beside a Yes / No notice's `action`. Such a notice raises no toast. */
  decline?: NoticeAction;
  /** Where it came from, shown under the words: "Chat: Trip plans", "Workboard". */
  from?: string;
  /** Optional custom toast lifetime (ms). */
  durationMs?: number;
  /** A second way on, beside `action`: "Open Automations" next to "Find the cause". */
  secondary?: NoticeAction;
  priority?: NoticePriority;
  /** Set when it isn't the default: see `channelOf`. */
  channel?: NoticeChannel;
}

/** The notice's channel. A Yes / No notice waits in the menu; the rest show
 * as a toast and stay in the menu, unless the notice says otherwise. */
export function channelOf(notice: Notice): NoticeChannel {
  return notice.channel ?? (notice.decline ? "bell" : "both");
}

export interface Notices {
  items: Notice[];
  unread: number;
  /** The next id. */
  next: number;
}

/** The bell keeps this many; the oldest drop. */
export const NOTICE_CAP = 50;
/** As many toast-only entries as can be on screen at once. */
const TOAST_ONLY_CAP = 3;

export const NO_NOTICES: Notices = { items: [], unread: 0, next: 1 };

function sameAction(a?: NoticeAction, b?: NoticeAction): boolean {
  return JSON.stringify(a ?? null) === JSON.stringify(b ?? null);
}

/** Caps history and toast-only entries apart, so clicks never push history out. */
function capped(items: Notice[]): Notice[] {
  let toasts = 0;
  let kept = 0;
  return items.filter((n) => (channelOf(n) === "toast" ? ++toasts <= TOAST_ONLY_CAP : ++kept <= NOTICE_CAP));
}

/** Adds a notification, newest first. The same kind, words, place and button
 * as the newest entry fold into it (count + 1) instead of stacking. */
export function pushNotice(
  notices: Notices,
  kind: NoticeKind,
  text: string,
  now: number,
  action?: NoticeAction,
  from?: string,
  durationMs?: number,
  decline?: NoticeAction,
  extras: NoticeExtras = {},
): Notices {
  const top = notices.items[0];
  if (
    top &&
    channelOf(top) !== "toast" &&
    top.kind === kind &&
    top.text === text &&
    top.from === from &&
    sameAction(top.action, action) &&
    sameAction(top.decline, decline) &&
    sameAction(top.secondary, extras.secondary)
  ) {
    const folded: Notice = {
      ...top,
      at: now,
      count: top.count + 1,
      ...(durationMs !== undefined ? { durationMs } : {}),
    };
    return { ...notices, items: [folded, ...notices.items.slice(1)], unread: Math.max(notices.unread, 1) };
  }
  const notice: Notice = {
    id: notices.next,
    kind,
    text,
    at: now,
    count: 1,
    action,
    ...(decline ? { decline } : {}),
    from,
    ...(durationMs !== undefined ? { durationMs } : {}),
    ...(extras.secondary ? { secondary: extras.secondary } : {}),
    ...(extras.priority ? { priority: extras.priority } : {}),
    ...(extras.channel ? { channel: extras.channel } : {}),
  };
  return {
    items: capped([notice, ...notices.items]),
    unread: Math.min(notices.unread + 1, NOTICE_CAP),
    next: notices.next + 1,
  };
}

/** Shows a toast for something the user just clicked: not unread, not in the menu. */
export function pushToastOnly(
  notices: Notices,
  kind: NoticeKind,
  text: string,
  now: number,
  action?: NoticeAction,
  from?: string,
  durationMs?: number,
): Notices {
  const notice: Notice = { id: notices.next, kind, text, at: now, count: 1, action, from, durationMs, channel: "toast" };
  return { ...notices, items: capped([notice, ...notices.items]), next: notices.next + 1 };
}

/** Opening the menu reads them all. */
export function markRead(notices: Notices): Notices {
  return notices.unread === 0 ? notices : { ...notices, unread: 0 };
}

export function clearNotices(notices: Notices): Notices {
  return { ...NO_NOTICES, next: notices.next };
}

/** A pressed one-time button (Undo) is spent: the entry stays as the record,
 * without it. Buttons that open something stay, since opening twice is fine. */
export function spendAction(notices: Notices, id: number): Notices {
  const kind = notices.items.find((n) => n.id === id)?.action?.kind;
  if (kind !== "undoSweep" && kind !== "undoForget" && kind !== "undoHomeTriage") return notices;
  return {
    ...notices,
    items: notices.items.map((n) => (n.id === id ? { ...n, action: undefined } : n)),
  };
}

/** An answered Yes / No notice leaves the menu, and the unread count with it. */
export function removeNotice(notices: Notices, id: number): Notices {
  const kept = notices.items.filter((n) => channelOf(n) !== "toast");
  const at = kept.findIndex((n) => n.id === id);
  if (at < 0) return notices;
  return {
    ...notices,
    items: notices.items.filter((n) => n.id !== id),
    // Newest first, so the unread ones are the first `unread`.
    unread: at < notices.unread ? notices.unread - 1 : notices.unread,
  };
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
