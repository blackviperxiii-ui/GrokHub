// XP, streak and the empty plan line, shared by Home, the chat side column
// and Objectives without pulling the Home page into their chunk.
import { COMPANION_NAME } from "./brand";
import type { WeekView, Xp } from "./api";
import { CountText } from "./features/count/CountText";

export const NO_STEPS = `Nothing on the list yet. Ask ${COMPANION_NAME} to plan something.`;

/** `2340` as `2,340`, as the cabin writes XP. */
export function grouped(n: number): string {
  return n.toLocaleString("en-US");
}

/** "Lvl 3 · Rookie" and "1,240 XP" over a bar filled to the level's progress. */
export function XpBar({ xp, full }: { xp: Xp; full?: boolean }) {
  const pct = Math.round(Math.min(1, Math.max(0, xp.frac)) * 100);
  return (
    <div className="xp-bar">
      <div className="xp-line">
        <span className="xp-level">
          Lvl {xp.level} · {xp.title}
        </span>
        <span className="xp-amount">
          <CountText
            value={xp.xp}
            format={(n) => (full ? `${grouped(n)} / ${grouped(xp.nextLevelXp)} XP` : `${grouped(n)} XP`)}
          />
        </span>
      </div>
      <div
        className="xp-track"
        role="progressbar"
        aria-label={`Level ${xp.level}`}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={pct}
        title={xp.today > 0 ? `+${grouped(xp.today)} XP today` : undefined}
      >
        <div className="xp-fill" style={{ width: `${pct}%` }} />
      </div>
    </div>
  );
}

/** "This week: 2 of 3 days", as the cabin writes it. */
export function weekTargetLine(w: WeekView): string {
  return `This week: ${Math.min(w.active, w.target)} of ${w.target} ${w.target === 1 ? "day" : "days"}`;
}

/** Weeks in a row over this week's seven boxes, Monday first: filled for a
 * day with XP, dashed for today until it has some. */
export function Weeks({ week }: { week: WeekView }) {
  return (
    <div className="home-streak">
      <div className="xp-line">
        <span className="xp-level">Weeks in a row</span>
        <span className="xp-amount">{week.inARow}</span>
      </div>
      <ol className="streak-days" aria-label={`${week.active} days with XP this week`}>
        {week.days.map((on, i) => (
          <li key={i} className={on ? "on" : i === week.today ? "today" : ""} />
        ))}
      </ol>
      <span className="home-muted">{weekTargetLine(week)}</span>
    </div>
  );
}
