import {
  useCallback,
  useEffect,
  useEffectEvent,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type RefObject,
} from "react";
import { Check, Circle, Moon, X } from "lucide-react";
import { Tooltip } from "./features/floating/Tooltip";
import { isEditableTarget } from "./features/home-center/useRovingGrid";
import { usePoll } from "./features/poll/usePoll";
import { ariaKeyShortcuts, keyLabel } from "./features/rail/keyLabel";
import { NOTICE_KEYS } from "./features/rail/paletteShell";
import { useRovingTabs } from "./features/roving-tabs/useRovingTabs";
import { dialogOpen, isChatShortcut, isLetter } from "./chatKeys";
import { useDismiss, useReportOpen } from "./ui";
import {
  categoryLabel,
  filterNotices,
  noticeAge,
  noticePlace,
  unreadBadge,
  unreadCount,
  type Notice,
  type NoticeAction,
  type NoticeFilter,
  type Notices,
} from "./notices";

const FILTERS: readonly { id: NoticeFilter; label: string; empty: string }[] = [
  { id: "all", label: "All", empty: "Nothing new. Finished work and anything that needs a look shows up here." },
  { id: "unread", label: "Unread", empty: "You're all caught up." },
  { id: "attention", label: "Needs attention", empty: "Nothing needs your attention." },
];

/** Body click / Enter target for a pairing notice: open Phone and chat apps. */
function bodyAction(notice: Notice): NoticeAction | undefined {
  if (notice.action?.kind === "channelPair" || notice.secondary?.kind === "channelIgnore") {
    return { kind: "channels", label: "Open" };
  }
  return undefined;
}

/** How often "5 min ago" is read again while the panel is open (ms). */
const CLOCK_MS = 30_000;
/** How much of a row must be inside the list to count as shown. */
const SHOWN_RATIO = 0.5;
/** Reported in small steps, so a row taller than the list is measured too. */
const SHOWN_STEPS = Array.from({ length: 101 }, (_, step) => step / 100);

/** Half the row is on screen, or the row fills half the list: a long message
 * can be too tall to ever show half of itself. */
function isShown({ intersectionRatio, intersectionRect, rootBounds }: IntersectionObserverEntry): boolean {
  return intersectionRatio >= SHOWN_RATIO || (rootBounds !== null && intersectionRect.height >= rootBounds.height * SHOWN_RATIO);
}
/** Rows are found in the page by this attribute. */
const ROW = "[data-notice-id]";

interface PanelProps {
  notices: Notices;
  /** The open panel is showing these entries on screen: they leave the number. */
  onSeen: (ids: number[]) => void;
  /** An entry was clicked or marked read. */
  onRead: (id: number) => void;
  onUnread: (id: number) => void;
  onMarkAllRead: () => void;
  /** × on one entry. */
  onDismiss: (notice: Notice) => void;
  /** Clear all, or Clear these under a filter: the ids of the entries going. */
  onClear: (ids: number[]) => void;
  /** `action` is the button pressed: the notice's `action`, `secondary` or
   * `decline`. The app marks the entry read, as it does for a toast's button. */
  onAction: (notice: Notice, action: NoticeAction) => void;
  /** Do Not Disturb on; flipping it is instant with no confirmation. */
  dnd?: boolean;
  onDndChange?: (on: boolean) => void;
  /** Quiet Hours or gaming is active (muted mark even when DND is off). */
  hushActive?: boolean;
  /** Tests pin the clock. */
  now?: number;
}

/** The Notifications menu in the views bar, beside Activity: the record of
 * what finished, failed or wants a look. The number counts unread entries the
 * open panel has not shown yet; an entry keeps its unread dot until it is read. */
export function NoticeBell({
  onOpenChange,
  dnd = false,
  onDndChange,
  hushActive = false,
  ...panel
}: PanelProps & {
  /** Whether the menu is open, so the app can keep toasts and banners off it. */
  onOpenChange?: (open: boolean) => void;
}) {
  const [open, setOpen] = useState(false);
  const toggleRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const menuId = useId();
  /** Closes the panel. The bell takes the keyboard only if the panel had it. */
  const close = useCallback(() => {
    if (menuRef.current?.contains(document.activeElement)) toggleRef.current?.focus();
    setOpen(false);
  }, []);
  const bell = useDismiss<HTMLDivElement>(open, (reason) => (reason === "escape" ? close() : setOpen(false)));
  useReportOpen(open, onOpenChange);
  const onShortcut = useEffectEvent((event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing || !isChatShortcut(event, "b", true)) return;
    if (isEditableTarget(event.target) || dialogOpen()) return;
    event.preventDefault();
    if (open) close();
    else setOpen(true);
  });
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => onShortcut(event);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  const badge = unreadBadge(unreadCount(panel.notices));
  const muted = dnd || hushActive;
  const label = badge
    ? `Notifications, ${badge} new${muted ? ", muted" : ""}`
    : muted
      ? "Notifications, muted"
      : "Notifications";

  return (
    <div ref={bell} className={`notice-bell${muted ? " notice-bell--muted" : ""}`}>
      <Tooltip label={`${label} (${keyLabel(NOTICE_KEYS)})`} disabled={open}>
        <button
          ref={toggleRef}
          type="button"
          className="notice-toggle"
          aria-label={label}
          aria-expanded={open}
          aria-controls={menuId}
          aria-keyshortcuts={ariaKeyShortcuts(keyLabel(NOTICE_KEYS))}
          onClick={() => setOpen((o) => !o)}
        >
          <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" focusable="false">
            <path
              d="M12 3a6 6 0 0 0-6 6v3.2L4.6 15a1 1 0 0 0 .9 1.5h13a1 1 0 0 0 .9-1.5L18 12.2V9a6 6 0 0 0-6-6Zm-2.5 15a2.5 2.5 0 0 0 5 0"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.8"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
            {muted && (
              <path
                d="M4 4l16 16"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.8"
                strokeLinecap="round"
              />
            )}
          </svg>
          {badge && (
            <span className="notice-badge" aria-hidden="true">
              {badge}
            </span>
          )}
        </button>
      </Tooltip>
      {open && (
        <NoticePanel
          {...panel}
          id={menuId}
          menuRef={menuRef}
          onClose={close}
          dnd={dnd}
          onDndChange={onDndChange}
        />
      )}
    </div>
  );
}

/** The open panel. It mounts on open, so its tab, clock and focus start fresh. */
function NoticePanel({
  id,
  menuRef,
  onClose,
  notices,
  onSeen,
  onRead,
  onUnread,
  onMarkAllRead,
  onDismiss,
  onClear,
  onAction,
  dnd = false,
  onDndChange,
  now: fixedNow,
}: PanelProps & { id: string; menuRef: RefObject<HTMLDivElement | null>; onClose: () => void }) {
  const [filter, setFilter] = useState<NoticeFilter>("all");
  const [clock, setClock] = useState(() => Date.now());
  usePoll(() => setClock(Date.now()), { intervalMs: CLOCK_MS });
  const now = fixedNow ?? clock;
  const items = filterNotices(notices, "all");
  const shown = filterNotices(notices, filter);
  const rowIds = shown.map((n) => n.id);
  const rowKey = rowIds.join();
  /** The row Tab lands on: the last one focused, else the first. */
  const [focusedId, setFocusedId] = useState<number>();
  const tabStop = focusedId !== undefined && rowIds.includes(focusedId) ? focusedId : rowIds[0];
  const listRef = useRef<HTMLUListElement>(null);
  const { onKeyDown: onTabsKeyDown } = useRovingTabs({ onMove: (index) => setFilter(FILTERS[index].id) });

  function rows(): HTMLElement[] {
    return [...(listRef.current?.querySelectorAll<HTMLElement>(ROW) ?? [])];
  }

  // The panel takes the keyboard when it opens, on its newest entry.
  const takeFocus = useEffectEvent(() => (rows()[0] ?? menuRef.current)?.focus({ preventScroll: true }));
  useEffect(() => takeFocus(), []);

  // A row that leaves with the keyboard on it hands it to the next row, else
  // the previous one, else the panel.
  const lastRow = useRef<number | null>(null);
  const rowsBefore = useRef<number[]>([]);
  const keepFocus = useEffectEvent(() => {
    const before = rowsBefore.current;
    rowsBefore.current = rowIds;
    const gone = lastRow.current;
    if (gone === null || rowIds.includes(gone)) return;
    lastRow.current = null;
    if (document.activeElement && document.activeElement !== document.body) return;
    const at = before.indexOf(gone);
    const still = (row: number) => rowIds.includes(row);
    const heir = before.slice(at + 1).find(still) ?? before.slice(0, at).reverse().find(still);
    const row = rows().find((el) => Number(el.dataset.noticeId) === heir);
    (row ?? menuRef.current)?.focus({ preventScroll: row === undefined });
  });
  useLayoutEffect(() => keepFocus(), [rowKey]);

  // An entry is seen once its row is on screen: not while it is below the fold
  // or hidden by a tab. One marked unread here stays so until the next visit.
  const heldUnread = useRef(new Set<number>());
  const show = useEffectEvent((ids: number[]) => {
    const fresh = ids.filter((row) => !heldUnread.current.has(row) && shown.some((n) => n.id === row && !n.seen));
    if (fresh.length > 0) onSeen(fresh);
  });
  useEffect(() => {
    const drawn = [...(listRef.current?.querySelectorAll<HTMLElement>(ROW) ?? [])];
    const idOf = (el: Element) => Number((el as HTMLElement).dataset.noticeId);
    if (typeof IntersectionObserver === "undefined") {
      show(drawn.map(idOf));
      return;
    }
    const watcher = new IntersectionObserver(
      (entries) => show(entries.filter(isShown).map((e) => idOf(e.target))),
      { root: listRef.current, threshold: SHOWN_STEPS },
    );
    for (const row of drawn) watcher.observe(row);
    return () => watcher.disconnect();
  }, [rowKey]);

  function toggleRead(notice: Notice) {
    if (notice.read) {
      heldUnread.current.add(notice.id);
      onUnread(notice.id);
    } else onRead(notice.id);
  }
  /** Mark all read and Clear all remove themselves: the panel keeps the keyboard. */
  function leaving(act: () => void) {
    act();
    menuRef.current?.focus({ preventScroll: true });
  }

  function onKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    if (event.defaultPrevented || event.nativeEvent.isComposing || isEditableTarget(event.target)) return;
    if (event.ctrlKey || event.metaKey || event.shiftKey) return;
    const target = event.target as HTMLElement;
    /** Handled here: the page behind has its own arrow and letter keys. */
    const take = () => {
      event.preventDefault();
      event.stopPropagation();
    };
    if (event.altKey) {
      if (!isLetter(event.nativeEvent, "u")) return;
      take();
      onMarkAllRead();
      return;
    }
    const all = rows();
    const at = all.findIndex((row) => row.contains(target));
    const to = { ArrowDown: at + 1, ArrowUp: Math.max(at - 1, 0), Home: 0, End: all.length - 1 }[event.key];
    if (to !== undefined) {
      if (all.length === 0) return;
      take();
      all[Math.min(to, all.length - 1)].focus();
      return;
    }
    // The rest act on the row itself, never on a button inside it.
    const notice = all[at] === target ? shown.find((n) => n.id === Number(target.dataset.noticeId)) : undefined;
    if (!notice) return;
    if (event.key === "Delete" || event.key === "Backspace") {
      take();
      // Holding the key down must not sweep the list away.
      if (!event.repeat) onDismiss(notice);
    } else if (event.key === "Enter") {
      take();
      const open = bodyAction(notice);
      if (open) {
        onClose();
        onAction(notice, open);
      } else onRead(notice.id);
    } else if (isLetter(event.nativeEvent, "u")) {
      take();
      if (!event.repeat) toggleRead(notice);
    }
  }

  return (
    <div
      ref={menuRef}
      id={id}
      className="notice-menu"
      role="dialog"
      aria-modal="false"
      aria-labelledby={`${id}-title`}
      tabIndex={-1}
      onKeyDown={onKeyDown}
    >
      <div className="notice-menu-head">
        <h2 id={`${id}-title`} className="notice-menu-title">
          Notifications
        </h2>
        <span className="notice-menu-tools">
          {onDndChange && (
            <button
              type="button"
              className={`notice-dnd${dnd ? " is-on" : ""}`}
              aria-pressed={dnd}
              aria-label="Do Not Disturb"
              onClick={() => onDndChange(!dnd)}
            >
              <Moon size={14} strokeWidth={1.8} aria-hidden focusable={false} />
              Do Not Disturb
            </button>
          )}
          {items.some((n) => !n.read) && (
            <button type="button" className="link" onClick={() => leaving(onMarkAllRead)}>
              Mark all read
            </button>
          )}
          {shown.length > 0 && (
            <button
              type="button"
              className="link"
              onClick={() => leaving(() => onClear(shown.map((n) => n.id)))}
            >
              {filter === "all" ? "Clear all" : "Clear these"}
            </button>
          )}
          <Tooltip label="Close (Esc)">
            <button type="button" className="notice-icon" aria-label="Close notifications" onClick={onClose}>
              <X size={16} strokeWidth={1.8} aria-hidden focusable={false} />
            </button>
          </Tooltip>
        </span>
      </div>
      <div className="notice-tabs" role="tablist" aria-label="Show notifications" onKeyDown={onTabsKeyDown}>
        {FILTERS.map((f) => (
          <button
            key={f.id}
            type="button"
            role="tab"
            id={`${id}-tab-${f.id}`}
            aria-selected={filter === f.id}
            aria-controls={`${id}-list`}
            tabIndex={filter === f.id ? 0 : -1}
            onClick={() => setFilter(f.id)}
          >
            {f.label}
          </button>
        ))}
      </div>
      <div id={`${id}-list`} className="notice-tabpanel" role="tabpanel" aria-labelledby={`${id}-tab-${filter}`}>
        {shown.length === 0 ? (
          <p className="notice-empty">{FILTERS.find((f) => f.id === filter)?.empty}</p>
        ) : (
          <ul ref={listRef} className="notice-list">
            {shown.map((n) => (
              <NoticeRow
                key={n.id}
                notice={n}
                now={now}
                labelId={`${id}-row-${n.id}`}
                tabStop={n.id === tabStop}
                onFocus={() => {
                  lastRow.current = n.id;
                  setFocusedId(n.id);
                }}
                onRead={() => {
                  const open = bodyAction(n);
                  if (open) {
                    onClose();
                    onAction(n, open);
                  } else onRead(n.id);
                }}
                onToggleRead={() => toggleRead(n)}
                onDismiss={() => onDismiss(n)}
                onAction={(action) => {
                  onClose();
                  onAction(n, action);
                }}
              />
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}

function NoticeRow({
  notice: n,
  now,
  labelId,
  tabStop,
  onFocus,
  onRead,
  onToggleRead,
  onDismiss,
  onAction,
}: {
  notice: Notice;
  now: number;
  labelId: string;
  tabStop: boolean;
  onFocus: () => void;
  onRead: () => void;
  onToggleRead: () => void;
  onDismiss: () => void;
  onAction: (action: NoticeAction) => void;
}) {
  const headline = n.title ?? n.text;
  const place = noticePlace(n);
  const readLabel = n.read ? "Mark unread" : "Mark read";
  return (
    <li
      className={`notice-item ${n.kind}${n.read ? "" : " unread"}`}
      data-notice-id={n.id}
      tabIndex={tabStop ? 0 : -1}
      aria-labelledby={labelId}
      aria-describedby={`${labelId}-from ${labelId}-when`}
      aria-keyshortcuts="U Delete"
      onFocus={onFocus}
      onClick={(event) => {
        // A press on one of the row's buttons does that button's job only.
        if (!(event.target as HTMLElement).closest("button")) onRead();
      }}
    >
      <div className="notice-row-head">
        {!n.read && <span className="notice-dot" aria-hidden="true" />}
        <span id={`${labelId}-from`} className="notice-category">{categoryLabel(n)}</span>
        <span id={`${labelId}-when`} className="notice-meta">{[place, noticeAge(n.at, now)].filter(Boolean).join(" · ")}</span>
        <span className="notice-row-tools">
          <Tooltip label={`${readLabel} (U)`}>
            <button type="button" className="notice-icon" aria-label={`${readLabel}: ${headline}`} onClick={onToggleRead}>
              {n.read ? (
                <Circle size={12} fill="currentColor" strokeWidth={1.8} aria-hidden focusable={false} />
              ) : (
                <Check size={14} strokeWidth={1.8} aria-hidden focusable={false} />
              )}
            </button>
          </Tooltip>
          <Tooltip label="Dismiss (Delete)">
            <button type="button" className="notice-icon" aria-label={`Dismiss: ${headline}`} onClick={onDismiss}>
              <X size={14} strokeWidth={1.8} aria-hidden focusable={false} />
            </button>
          </Tooltip>
        </span>
      </div>
      <div id={labelId} className="notice-words">
        {!n.read && <span className="sr-only">Unread: </span>}
        <span className="notice-title">
          {headline}
          {n.count > 1 && ` (x${n.count})`}
        </span>
        {n.title && <span className="notice-text">{n.text}</span>}
      </div>
      {n.action && (
        <div className="notice-actions">
          {[n.action, n.secondary, n.decline].map(
            (action) =>
              action && (
                <button key={action.kind} type="button" className="quiet" onClick={() => onAction(action)}>
                  {action.label}
                </button>
              ),
          )}
        </div>
      )}
    </li>
  );
}
