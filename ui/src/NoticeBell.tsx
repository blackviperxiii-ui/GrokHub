import { useEffect, useRef, useState } from "react";
import { Tooltip } from "./features/floating/Tooltip";
import { useDismiss, useReportOpen } from "./ui";
import {
  noticeAge,
  shownText,
  unreadBadge,
  unreadCount,
  type Notice,
  type NoticeAction,
  type Notices,
} from "./notices";

/** The Notifications menu in the views bar, beside Activity: the record of
 * what finished, failed or wants a look. The number counts what arrived since
 * the menu was last open; an entry stays marked unread until it is clicked or
 * Mark all read is pressed. */
export function NoticeBell({
  notices,
  onSeen,
  onOpenChange,
  onRead,
  onMarkAllRead,
  onClear,
  onAction,
  now: fixedNow,
}: {
  notices: Notices;
  /** The open menu is listing entries the number still counts: clear it. */
  onSeen: () => void;
  /** Whether the menu is open, so the app can keep toasts and banners off it. */
  onOpenChange?: (open: boolean) => void;
  /** An entry was clicked. */
  onRead: (id: number) => void;
  onMarkAllRead: () => void;
  onClear: () => void;
  /** `action` is the button pressed: the notice's `action`, `secondary` or `decline`. */
  onAction: (notice: Notice, action: NoticeAction) => void;
  /** Tests pin the clock. */
  now?: number;
}) {
  const [open, setOpen] = useState(false);
  const toggleRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const bell = useDismiss<HTMLDivElement>(open, (reason) => {
    setOpen(false);
    if (reason === "escape") toggleRef.current?.focus();
  });
  useReportOpen(open, onOpenChange);
  // The panel takes the keyboard when it opens; Escape hands it back to the bell.
  useEffect(() => {
    if (open) menuRef.current?.focus({ preventScroll: true });
  }, [open]);
  const items = notices.items.filter((n) => !n.toastOnly);
  const unread = unreadCount(notices);
  // Opening the menu clears the number, and so does a notice that lands while it is open.
  useEffect(() => {
    if (open && unread > 0) onSeen();
  }, [open, unread, onSeen]);
  /** Mark all read and Clear all remove themselves: the panel keeps the keyboard. */
  function leaving(act: () => void) {
    act();
    menuRef.current?.focus({ preventScroll: true });
  }
  const badge = unreadBadge(unread);
  // The clock for "5 min ago", read each time the menu opens.
  const [clock, setClock] = useState(() => Date.now());
  const now = fixedNow ?? clock;
  const label = badge ? `Notifications, ${badge} new` : "Notifications";

  return (
    <div ref={bell} className="notice-bell">
      <Tooltip label={label} disabled={open}>
        <button
          ref={toggleRef}
          type="button"
          className="notice-toggle"
          aria-label={label}
          aria-expanded={open}
          onClick={() => {
            if (!open) setClock(Date.now());
            setOpen((o) => !o);
          }}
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
          </svg>
          {badge && (
            <span className="notice-badge" aria-hidden="true">
              {badge}
            </span>
          )}
        </button>
      </Tooltip>
      {open && (
        <div ref={menuRef} className="notice-menu" role="dialog" aria-label="Notifications" tabIndex={-1}>
          <div className="notice-menu-head">
            <span className="activity-title">Notifications</span>
            {items.length > 0 && (
              <span className="notice-menu-tools">
                {items.some((n) => !n.read) && (
                  <button type="button" className="link" onClick={() => leaving(onMarkAllRead)}>
                    Mark all read
                  </button>
                )}
                <button type="button" className="link" onClick={() => leaving(onClear)}>
                  Clear all
                </button>
              </span>
            )}
          </div>
          {items.length === 0 ? (
            <p className="activity-detail">Nothing new. Finished work and anything that needs a look shows up here.</p>
          ) : (
            <ul className="notice-list">
              {items.map((n) => (
                <li
                  key={n.id}
                  className={n.read ? `notice-item ${n.kind}` : `notice-item ${n.kind} unread`}
                  onClick={() => onRead(n.id)}
                >
                  <span className="notice-text">
                    {!n.read && <span className="sr-only">Unread: </span>}
                    {shownText(n)}
                  </span>
                  <span className="activity-detail">
                    {n.from ? `${n.from} · ${noticeAge(n.at, now)}` : noticeAge(n.at, now)}
                  </span>
                  {n.action && (
                    <div className="notice-actions">
                      {[n.action, n.secondary, n.decline].map(
                        (action) =>
                          action && (
                            <button
                              key={action.kind}
                              type="button"
                              className="quiet"
                              onClick={() => {
                                setOpen(false);
                                onAction(n, action);
                              }}
                            >
                              {action.label}
                            </button>
                          ),
                      )}
                    </div>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}
