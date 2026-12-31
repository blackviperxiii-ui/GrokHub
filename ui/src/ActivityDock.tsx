import { useState } from "react";
import { useDismiss, useReportOpen } from "./ui";
import { DOCK_MAX, dockItems, dockSummary, stepsLine, type ActivityItem } from "./activity";
import { usePoll } from "./features/poll/usePoll";

const STATUS_WORD: Record<ActivityItem["status"], string> = {
  running: "Running",
  waiting: "Waiting on you",
  done: "Done",
  failed: "Failed",
};

/** One dock in the views bar, so it follows every view: what the agent is
 * running, what waits on the user's OK, and what just finished. Chat items
 * open the chat (where the approval card is), and their work card when the
 * chat works one; routine runs open Automations with the result. Hidden while there is nothing to show. */
export function ActivityDock({
  items,
  onOpenChat,
  onOpenAutomations,
  cardFor,
  onOpenCard,
  onOpenChange,
  now: fixedNow,
}: {
  items: ActivityItem[];
  onOpenChat: (chat: string) => void;
  onOpenAutomations: () => void;
  /** The work card a chat works, if any (keyed by conversation id). */
  cardFor?: (conversationId: string) => string | undefined;
  onOpenCard?: (cardId: string) => void;
  /** Whether the list is open, so the app can keep toasts and banners off it. */
  onOpenChange?: (open: boolean) => void;
  /** Tests pin the clock; the app ticks it so finished items age out. */
  now?: number;
}) {
  const [open, setOpen] = useState(false);
  const [tick, setTick] = useState(() => Date.now());
  usePoll(() => setTick(Date.now()), { intervalMs: 30_000, enabled: fixedNow === undefined });
  const now = fixedNow ?? Math.max(tick, ...items.map((i) => i.at));
  const shown = dockItems(items, now);
  if (open && shown.length === 0) setOpen(false);
  const dock = useDismiss<HTMLElement>(open && shown.length > 0, () => setOpen(false));
  useReportOpen(open && shown.length > 0, onOpenChange);
  if (shown.length === 0) return null;
  const waiting = shown.some((i) => i.status === "waiting");
  const listed = shown.slice(0, DOCK_MAX);
  const more = shown.length - listed.length;
  const summary = dockSummary(shown);

  return (
    <aside
      ref={dock}
      className={waiting ? "activity-dock waiting" : "activity-dock"}
      aria-label="Activity"
    >
      <button
        type="button"
        className="activity-toggle"
        aria-expanded={open}
        aria-label={summary ? `Activity, ${summary}` : "Activity"}
        onClick={() => setOpen((o) => !o)}
      >
        <span className={`activity-dot ${shown[0].status}`} aria-hidden="true" />
        <span className="activity-label">Activity</span>
        <span className="activity-summary" aria-live="polite">
          {summary}
        </span>
      </button>
      {open && (
        <ul className="activity-list">
          {listed.map((item) => (
            <li key={item.key} className={`activity-item ${item.status}`} aria-label={item.title}>
              <div className="activity-head">
                <span className="activity-title">{item.title}</span>
                <span className="activity-status">{STATUS_WORD[item.status]}</span>
              </div>
              <div className="activity-detail">{item.detail}</div>
              {item.status === "running" && (
                <div className="activity-progress" aria-hidden="true">
                  <i />
                </div>
              )}
              {stepsLine(item) && <div className="activity-steps">{stepsLine(item)}</div>}
              <div className="activity-buttons">
                <button
                  type="button"
                  className="quiet"
                  onClick={() => {
                    setOpen(false);
                    if (item.kind === "chat") onOpenChat(item.key.slice("chat:".length));
                    else onOpenAutomations();
                  }}
                >
                  {item.kind === "chat"
                    ? item.status === "waiting"
                      ? "Review"
                      : "Open chat"
                    : "Open result"}
                </button>
                {(() => {
                  const card = item.kind === "chat" ? cardFor?.(item.key.slice("chat:".length)) : undefined;
                  return card && onOpenCard ? (
                    <button
                      type="button"
                      className="quiet"
                      onClick={() => {
                        setOpen(false);
                        onOpenCard(card);
                      }}
                    >
                      Open card
                    </button>
                  ) : null;
                })()}
              </div>
            </li>
          ))}
          {more > 0 && <li className="activity-more">{more} more</li>}
        </ul>
      )}
    </aside>
  );
}
