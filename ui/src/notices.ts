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
  | { kind: "freeCloudNo"; label: string }
  /** Print Lab low-filament heads-up opt-in. */
  | { kind: "lowFilamentYes"; label: string }
  | { kind: "lowFilamentNo"; label: string }
  /** Pair a channel sender by request id. */
  | { kind: "channelPair"; label: string; id: string }
  /** Ignore a channel pairing request by id. */
  | { kind: "channelIgnore"; label: string; id: string }
  /** Open Connectors → Phone and chat apps. */
  | { kind: "channels"; label: string };

/** How much a notice matters. An error is "high" unless it says otherwise;
 * everything else is "normal". Only "critical" stays on screen until dismissed. */
export type NoticePriority = "critical" | "high" | "normal" | "low";

/** Where a notice shows: the bell only, a toast and the bell, or a toast alone. */
export type NoticeDelivery = "bell" | "toast+bell" | "toastOnly";

/** The part of the app an entry is about, shown as a small label on its row. */
export type NoticeCategory = "chat" | "printLab" | "automations" | "workboard" | "system";

const CATEGORY_LABELS: Record<NoticeCategory, string> = {
  chat: "Chat",
  printLab: "Print Lab",
  automations: "Automations",
  workboard: "Workboard",
  system: "System",
};

/** The bell's three views of its entries. */
export type NoticeFilter = "all" | "unread" | "attention";

export interface Notice {
  id: number;
  kind: NoticeKind;
  /** A headline for the words in `text`: "voron print failed". */
  title?: string;
  text: string;
  /** An entry saved before categories existed has none and shows as System. */
  category?: NoticeCategory;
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
  /** Clicked, used, or marked read. Until then the entry shows an unread dot. */
  read: boolean;
  /** The open bell has shown this entry on screen, so it is off the badge. */
  seen: boolean;
  /** Notices with the same key are one entry, updated in place. */
  dedupKey?: string;
  priority: NoticePriority;
  delivery: NoticeDelivery;
}

/** What a caller may say about a notice beyond its kind and words. */
export interface NoticeOptions {
  title?: string;
  category?: NoticeCategory;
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
  /** The newest update version the user has dismissed or cleared: it and
   * anything older never notify again. */
  skippedUpdate?: string;
  /** The update entry's marks when the bell was last saved. The entry itself is
   * not saved, so these wait for the shell to announce that version again. */
  savedUpdate?: SavedUpdate;
}

interface SavedUpdate {
  version: string;
  seen: boolean;
  read: boolean;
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

/** The version an update entry announces; undefined for any other entry. */
function updateVersion(notice: Notice): string | undefined {
  return notice.dedupKey?.startsWith(UPDATE_KEY) ? notice.dedupKey.slice(UPDATE_KEY.length) : undefined;
}

/** Remembers the newest update version among entries the user has removed. */
function skipping(notices: Notices, removed: Notice[]): Notices {
  let skipped = notices.skippedUpdate;
  for (const n of removed) {
    const version = updateVersion(n);
    if (version === undefined) continue;
    if (!skipped || compareReleases(version, skipped) > 0) skipped = version;
  }
  return skipped === notices.skippedUpdate ? notices : { ...notices, skippedUpdate: skipped };
}

/** Adds a notification, newest first.
 *
 * A repeat updates its entry instead of stacking: the same `dedupKey`, or with
 * no key the same kind, words, place and buttons within FOLD_WINDOW_MS. The
 * update is silent (same id, same place, count + 1) when it follows within
 * COALESCE_MS, or when the entry was already seen at this priority or a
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
    ...(opts.title !== undefined ? { title: opts.title } : {}),
    text,
    ...(opts.category !== undefined ? { category: opts.category } : {}),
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
          n.title === fresh.title &&
          n.from === fresh.from &&
          sameAction(n.action, fresh.action) &&
          sameAction(n.decline, fresh.decline) &&
          sameAction(n.secondary, fresh.secondary),
  );
  if (!old) return { ...notices, items: capped([fresh, ...notices.items]), next: notices.next + 1 };
  if (opts.once) return notices;
  const escalated = RANK[priority] > RANK[old.priority];
  const repeat: Notice = { ...fresh, count: old.count + 1, priority: escalated ? priority : old.priority };
  if (!escalated && (now - old.at <= COALESCE_MS || old.seen)) {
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
 * version replaces an older one's entry. A version the user has dismissed or
 * cleared, and anything older, is not announced again. One they had only seen
 * or read comes back after a restart with those marks. */
export function pushUpdateNotice(notices: Notices, version: string, now: number): Notices {
  if (notices.skippedUpdate && compareReleases(version, notices.skippedUpdate) <= 0) return notices;
  const dedupKey = UPDATE_KEY + version;
  if (notices.items.some((n) => n.dedupKey === dedupKey)) return notices;
  const items = notices.items.filter((n) => updateVersion(n) === undefined);
  const added = pushNotice({ ...notices, items }, "info", `Version ${version} is ready to install.`, now, {
    action: { kind: "settings", label: "Open About", section: "about" },
    from: "Settings › About",
    dedupKey,
    priority: "low",
    category: "system",
  });
  const saved = notices.savedUpdate;
  if (saved?.version !== version) return added;
  const { seen, read } = saved;
  return { ...added, items: added.items.map((n) => (n.dedupKey === dedupKey ? { ...n, seen, read } : n)) };
}

/** How many entries the bell's number counts: unread and not yet shown in the open menu. */
export function unreadCount(notices: Notices): number {
  return notices.items.filter((n) => !n.toastOnly && !n.read && !n.seen).length;
}

/** The open menu showed these entries on screen: they leave the number. Each
 * keeps its unread dot until it is read. */
export function markSeen(notices: Notices, ids: readonly number[]): Notices {
  const shown = new Set(ids);
  if (!notices.items.some((n) => !n.seen && shown.has(n.id))) return notices;
  return { ...notices, items: notices.items.map((n) => (!n.seen && shown.has(n.id) ? { ...n, seen: true } : n)) };
}

/** Clicking an entry reads it. */
export function markNoticeRead(notices: Notices, id: number): Notices {
  const picked = notices.items.find((n) => n.id === id);
  if (!picked || picked.read) return notices;
  const items = notices.items.map((n) => (n === picked ? { ...n, read: true, seen: true } : n));
  return { ...notices, items };
}

/** Marking an entry unread puts its dot back and counts it again. */
export function markNoticeUnread(notices: Notices, id: number): Notices {
  const picked = notices.items.find((n) => n.id === id && !n.toastOnly);
  if (!picked?.read) return notices;
  return { ...notices, items: notices.items.map((n) => (n === picked ? { ...n, read: false, seen: false } : n)) };
}

export function markAllRead(notices: Notices): Notices {
  if (notices.items.every((n) => n.read)) return notices;
  return { ...notices, items: notices.items.map((n) => (n.read ? n : { ...n, read: true, seen: true })) };
}

export function clearNotices(notices: Notices): Notices {
  return { ...skipping(notices, notices.items), items: [] };
}

/** One entry a clear took, with the place it sat, so Undo can put it back. */
export interface ClearedNotice {
  notice: Notice;
  index: number;
}

/** Takes the entries with these ids out of the bell (Clear all, or Clear
 * these under a filter) and hands them back, so an Undo can restore them.
 * The update-skip memory is kept, as in a full clear. `watermark` is the id
 * the next new entry will take: anything at or past it arrived after the
 * clear, which is how a restore tells arrivals from survivors. */
export function takeNotices(
  notices: Notices,
  ids: readonly number[],
): { next: Notices; taken: ClearedNotice[]; watermark: number } {
  const gone = new Set(ids);
  const taken: ClearedNotice[] = [];
  const kept: Notice[] = [];
  notices.items.forEach((notice, index) => {
    if (gone.has(notice.id)) taken.push({ notice, index });
    else kept.push(notice);
  });
  if (taken.length === 0) return { next: notices, taken, watermark: notices.next };
  return {
    next: { ...skipping(notices, taken.map((t) => t.notice)), items: kept },
    taken,
    watermark: notices.next,
  };
}

/** Puts back the entries a clear took, each at the place it sat among the
 * entries that were already there. Entries that arrived since (id at or
 * past the clear's `watermark`) are newer and stay ahead, and one already
 * back is not doubled. An update entry that comes back may be announced
 * again, so its skip is forgotten. */
export function restoreNotices(
  notices: Notices,
  taken: readonly ClearedNotice[],
  watermark: number,
): Notices {
  const present = new Set(notices.items.map((n) => n.id));
  const back = taken.filter((t) => !present.has(t.notice.id));
  if (back.length === 0) return notices;
  const arrivals = notices.items.filter((n) => n.id >= watermark);
  const merged = notices.items.filter((n) => n.id < watermark);
  for (const { notice, index } of [...back].sort((a, b) => a.index - b.index)) {
    merged.splice(Math.min(index, merged.length), 0, notice);
  }
  const unskipped = back.some((t) => {
    const version = updateVersion(t.notice);
    return version !== undefined && version === notices.skippedUpdate;
  });
  return {
    ...notices,
    items: capped([...arrivals, ...merged]),
    ...(unskipped ? { skippedUpdate: undefined } : {}),
  };
}

/** One clear's restorable entries and removed count, kept until the bell closes. */
export interface ClearedBatch {
  taken: readonly ClearedNotice[];
  watermark: number;
  /** Entries removed by this clear (including any non-restorable plan nudge). */
  removed: number;
}

/** Clears collected during one opening of the bell, offered as one Undo on close. */
export interface PendingClear {
  batches: readonly ClearedBatch[];
  /** Whether the latest restorable clear removed every remaining bell entry. */
  all: boolean;
}

/** Adds a clear's batch to the pending Undo group for this bell opening.
 * An empty batch (nothing restorable) leaves earlier pending batches untouched. */
export function appendClearedBatch(
  pending: PendingClear | null,
  batch: ClearedBatch,
  all: boolean,
): PendingClear | null {
  if (batch.taken.length === 0) return pending;
  return {
    batches: pending ? [...pending.batches, batch] : [batch],
    all,
  };
}

/** Toast message for one or more clears accumulated in a single opening. */
export function clearedMessage(pending: PendingClear): string {
  if (pending.all) return "Cleared all notifications.";
  const total = pending.batches.reduce((sum, batch) => sum + batch.removed, 0);
  return `Cleared ${total} notifications.`;
}

/** Restores every batch from one bell opening in reverse chronological order,
 * applying each batch with its own watermark so entries return to their places
 * and newer arrivals stay ahead. */
export function restoreClearedBatches(
  notices: Notices,
  batches: readonly Pick<ClearedBatch, "taken" | "watermark">[],
): Notices {
  let next = notices;
  for (let i = batches.length - 1; i >= 0; i--) {
    const { taken, watermark } = batches[i];
    next = restoreNotices(next, taken, watermark);
  }
  return next;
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

/** A dismissed entry, or an answered Yes / No notice, leaves the menu and the unread count. */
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
    case "channels":
    case "planDetails":
    case "planMute":
    case "freeCloudYes":
    case "freeCloudNo":
    case "lowFilamentYes":
    case "lowFilamentNo":
      return { kind, label };
    case "channelPair":
    case "channelIgnore":
      return typeof raw.id === "string" && raw.id ? { kind, label, id: raw.id } : undefined;
    default:
      return undefined;
  }
}

function isCategory(raw: unknown): raw is NoticeCategory {
  return typeof raw === "string" && Object.hasOwn(CATEGORY_LABELS, raw);
}

function parseSavedUpdate(raw: unknown): SavedUpdate | undefined {
  if (!isRecord(raw) || typeof raw.version !== "string") return undefined;
  return { version: raw.version, seen: raw.seen === true || raw.read === true, read: raw.read === true };
}

function parseNotice(raw: unknown): Notice | null {
  if (!isRecord(raw)) return null;
  const { id, kind, text, at, count, priority, category } = raw;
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
    ...(typeof raw.title === "string" ? { title: raw.title } : {}),
    text,
    ...(isCategory(category) ? { category } : {}),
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
  const savedUpdate = parseSavedUpdate(saved.savedUpdate);
  return {
    items,
    next,
    ...(typeof saved.skippedUpdate === "string" ? { skippedUpdate: saved.skippedUpdate } : {}),
    ...(savedUpdate ? { savedUpdate } : {}),
  };
}

/** Saves the bell's entries. Toast-only echoes are never kept, and neither is
 * an update entry: after a restart the shell says again whether one is still
 * waiting, so an installed version can't linger as "ready to install". Its
 * seen and read marks are saved for then. A full or blocked store loses
 * nothing but the reload. */
export function saveNotices(notices: Notices, store: NoticeStore | undefined = browserStore()): void {
  const items = notices.items.filter((n) => !n.toastOnly && updateVersion(n) === undefined).slice(0, NOTICE_CAP);
  const update = notices.items.find((n) => updateVersion(n) !== undefined);
  const version = update && updateVersion(update);
  const kept: Notices = {
    ...notices,
    items,
    ...(update && version !== undefined ? { savedUpdate: { version, seen: update.seen, read: update.read } } : {}),
  };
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

/** The entry's words in one line, with how many times it happened. */
export function shownText(notice: Notice): string {
  const words = notice.title ? `${notice.title}. ${notice.text}` : notice.text;
  return notice.count > 1 ? `${words} (x${notice.count})` : words;
}

/** The part of the app the entry is about: "Print Lab". */
export function categoryLabel(notice: Notice): string {
  return CATEGORY_LABELS[notice.category ?? "system"];
}

/** Where it came from, without repeating its label: "Trip plans" beside "Chat". */
export function noticePlace(notice: Notice): string | undefined {
  const label = categoryLabel(notice);
  if (!notice.from || notice.from === label) return undefined;
  return notice.from.startsWith(`${label}: `) ? notice.from.slice(label.length + 2) : notice.from;
}

/** The entries one of the bell's tabs lists, newest first. */
export function filterNotices(notices: Notices, filter: NoticeFilter): Notice[] {
  return notices.items.filter((n) => {
    if (n.toastOnly) return false;
    if (filter === "all") return true;
    return !n.read && (filter === "unread" || RANK[n.priority] >= RANK.high);
  });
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
