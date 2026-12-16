import type { Item } from "../../Chat";
import { useRailSlot } from "./RailContext";

export interface NeedsYouNotice {
  id: string;
  index: number;
  kind: "elicit" | "confirm";
  title: string;
  detail?: string;
  canQuickAccept?: boolean;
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
        canQuickAccept: item.mode === "form" && item.fieldName === null,
      });
    } else if (item.kind === "heavySkillConfirm" && !item.answered) {
      out.push({
        id: item.id,
        index,
        kind: "confirm",
        title: `Confirm: ${item.skill || "action"}`,
      });
    } else if (item.kind === "reasoningWhereConfirm" && !item.answered) {
      out.push({
        id: item.id,
        index,
        kind: "confirm",
        title: "Confirm: online or offline",
      });
    }
  });
  return out;
}

export function NeedsYouCard({
  notices,
  onJump,
  onAnswer,
  inline = false,
}: {
  notices: readonly NeedsYouNotice[];
  onJump?: (index: number) => void;
  onAnswer?: (notice: NeedsYouNotice, approve: boolean) => void;
  inline?: boolean;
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

  if ((!inline && !slot.visible) || notices.length === 0) return null;

  const shown = !inline && slot.placement.mode === "compact" ? notices.slice(0, 1) : notices.slice(0, 3);
  const omitFiller = !inline && slot.placement.omitFiller;

  return (
    <section
      className={inline ? "card side-glance needs-you-card needs-you-inline" : "card side-glance rail-slot needs-you-card"}
      aria-label="Needs you"
      {...(inline ? {} : slot.slotProps)}
    >
      <div className="side-head">
        <h3>Needs you</h3>
        <span className="side-count">{notices.length}</span>
      </div>
      <ul className="needs-you-list">
        {shown.map((notice) => (
          <li key={`${notice.kind}:${notice.id}`} className="needs-you-row">
            <button
              type="button"
              className="quiet needs-you-btn"
              onClick={() => onJump?.(notice.index)}
            >
              <span className="side-strong">{notice.title}</span>
              {notice.detail && !omitFiller && (
                <span className="home-muted">{notice.detail}</span>
              )}
            </button>
            {onAnswer && (
              <div className="needs-you-actions">
                {notice.canQuickAccept && (
                  <button
                    type="button"
                    className="cta"
                    onClick={() => onAnswer(notice, true)}
                  >
                    Approve
                  </button>
                )}
                <button
                  type="button"
                  className="quiet"
                  onClick={() => onAnswer(notice, false)}
                >
                  {notice.kind === "elicit" ? "Deny" : "Cancel"}
                </button>
              </div>
            )}
          </li>
        ))}
      </ul>
    </section>
  );
}
