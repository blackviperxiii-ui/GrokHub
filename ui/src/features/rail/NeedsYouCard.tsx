import type { Item } from "../../Chat";
import { useRailSlot } from "./RailContext";

export interface NeedsYouNotice {
  id: string;
  index: number;
  kind: "elicit" | "confirm";
  title: string;
  detail?: string;
}

/** Collects unanswered questions and heavy-skill confirmation cards in chat order. No
 * permission or plan card waits for anyone. */
export function collectNeedsYou(items: readonly Item[]): NeedsYouNotice[] {
  const out: NeedsYouNotice[] = [];
  items.forEach((item, index) => {
    if (item.kind === "elicit" && item.answer === null) {
      const label = `Question: ${item.fieldTitle || item.server || "input needed"}`;
      out.push({
        id: item.id,
        index,
        kind: "elicit",
        title: label,
      });
    } else if (item.kind === "heavySkillConfirm" && !item.answered) {
      out.push({
        id: item.id,
        index,
        kind: "confirm",
        title: `Confirm: ${item.skill || "action"}`,
      });
    }
  });
  return out;
}

export function NeedsYouCard({
  notices,
  onJump,
}: {
  notices: readonly NeedsYouNotice[];
  onJump?: (index: number) => void;
}) {
  const slot = useRailSlot({
    id: "needs-you",
    priority: -1,
    value: "critical",
    hasContent: notices.length > 0,
    minHeight: 80,
    maxHeight: 200,
    compactHeight: 72,
    narrowMinHeight: 72,
  });

  if (!slot.visible || notices.length === 0) return null;

  const shown = slot.placement.mode === "compact" ? notices.slice(0, 1) : notices.slice(0, 3);

  return (
    <section className="card side-glance rail-slot needs-you-card" aria-label="Needs you" {...slot.slotProps}>
      <div className="side-head">
        <h3>Needs you</h3>
        <span className="side-count">{notices.length}</span>
      </div>
      <ul className="needs-you-list">
        {shown.map((notice) => (
          <li key={`${notice.kind}:${notice.id}`}>
            <button
              type="button"
              className="quiet needs-you-btn"
              onClick={() => onJump?.(notice.index)}
            >
              <span className="side-strong">{notice.title}</span>
              {notice.detail && !slot.placement.omitFiller && (
                <span className="home-muted">{notice.detail}</span>
              )}
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}
