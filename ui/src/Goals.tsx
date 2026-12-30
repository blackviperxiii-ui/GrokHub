import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { getGoals, goalAct, type FollowUp, type GoalAct, type GoalBoard, type GoalCard, type YourWeek } from "./api";
import { FluidGrid } from "./LayoutPrimitives";
import { StatusLine, useNote } from "./ui";

export const ADD_HINT = "What do you want to do?";
export const TODAY_EMPTY = "Nothing for today yet. Add a goal below and it shows up here.";
export const MINE_EMPTY = 'No goals yet. Type one above, like "99 Fishing in OSRS" or "finish Elden Ring".';
export const SHELF_EMPTY = "Goals you finish land here.";
export const GOAL_MAX = 120;
export const TRY_AGAIN = "Try again";

/** The line after a Drop; its Undo puts the goal back with its progress. */
export function droppedLine(title: string): string {
  return `Dropped ${title}.`;
}

/** The line after Done; its Undo puts the finished goal back on the board. */
export function finishedLine(title: string): string {
  return `Finished ${title}.`;
}

function Bar({ frac, label }: { frac: number; label: string }) {
  const pct = Math.round(Math.min(1, Math.max(0, frac)) * 100);
  return (
    <span className="xp-track" role="progressbar" aria-label={label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={pct}>
      <span className="xp-fill" style={{ width: `${pct}%` }} />
    </span>
  );
}

/** A goal's name, where it stands and its bar. */
function Summary({ goal }: { goal: GoalCard }) {
  return (
    <div className="goal-summary">
      <strong>{goal.title}</strong>
      <span className="home-muted">{goal.detail}</span>
      <Bar frac={goal.frac} label={goal.title} />
    </div>
  );
}

import { ASK_TRACKED, GoalAsk } from "./features/chat/GoalAsk";
export { ASK_TRACKED, GoalAsk };

/** "N goals done this season". */
export function doneLine(n: number): string {
  return `${n} ${n === 1 ? "goal" : "goals"} done this season`;
}

/** Objectives' goal cards, the same as the cabin's: Today (the goal closest
 * to done and one left a week), My goals (type a goal, +1, Done, Drop and
 * the suggested tray) and This season (goals done and the trophy shelf).
 * `onChange` runs after a press so the XP bar can catch up; `onAsk` puts a
 * follow-up's ask in the chat box. */
/** The button under a follow-up: puts its ask in the chat box. */
export const PLAN_IT = "Plan it";

/** A follow-up on a goal left a few days, with Plan it unless it's the last line. */
export function FollowUpRow({
  followUp,
  onAsk,
}: {
  followUp: FollowUp;
  onAsk?: (text: string, plan?: import("./api").SendChatPlanCtx) => void;
}) {
  return (
    <div className="goal-row goal-follow-up">
      <p>{followUp.line}</p>
      {!followUp.stop && onAsk && (
        <button
          type="button"
          className="quiet"
          onClick={() =>
            onAsk(followUp.prompt, { planOrigin: "nyx", planTrigger: "follow_up" })
          }
        >
          {PLAN_IT}
        </button>
      )}
    </div>
  );
}

export const YOUR_WEEK = "Your week";

/** Monday's recap on Today: what changed last week and one goal to try. */
export function YourWeekRow({ week, busy, onTrack }: { week: YourWeek; busy: boolean; onTrack: (id: string) => void }) {
  return (
    <div className="goal-row goal-week" aria-label={YOUR_WEEK}>
      <strong>{YOUR_WEEK}</strong>
      <ul>
        {week.lines.map((line) => (
          <li key={line}>{line}</li>
        ))}
      </ul>
      {week.suggestion && (
        <div className="card-buttons">
          <span>Try next: {week.suggestion.title}</span>
          <button type="button" className="quiet" disabled={busy} onClick={() => onTrack(week.suggestion!.id)}>
            Track
          </button>
        </div>
      )}
    </div>
  );
}

/** A card that holds a goal card's place while it loads. */
export function CardSkeleton({ label }: { label: string }) {
  return (
    <div className="wb-skel-card" aria-busy="true">
      <span className="sr-only">{label}</span>
      <div className="wb-skel wb-skel--title" />
      <div className="wb-skel" />
      <div className="wb-skel wb-skel--short" />
    </div>
  );
}

export function Goals({
  onChange,
  onAsk,
  children,
}: {
  onChange?: () => void;
  onAsk?: (text: string) => void;
  /** The card that leads the grid, before Today and This season. */
  children?: ReactNode;
}) {
  const [board, setBoard] = useState<GoalBoard | null>(null);
  const [draft, setDraft] = useState("");
  const { note, ok, fail, clear } = useNote();
  const [undo, setUndo] = useState<{ goal: GoalCard; kind: "done" | "drop" } | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const seqRef = useRef(0);
  const [editing, setEditing] = useState<{ id: string; text: string } | null>(null);

  function applyBoard(next: GoalBoard) {
    setBoard(next);
    setEditing((cur) => (cur && !next.mine.some((g) => g.id === cur.id) ? null : cur));
  }

  function load() {
    clear();
    const seq = ++seqRef.current;
    getGoals().then(
      (next) => {
        if (seq === seqRef.current) applyBoard(next);
      },
      (err) => {
        if (seq === seqRef.current) fail(err);
      },
    );
  }

  useEffect(() => {
    const seq = ++seqRef.current;
    getGoals().then(
      (next) => {
        if (seq === seqRef.current) applyBoard(next);
      },
      (err) => {
        if (seq === seqRef.current) fail(err);
      },
    );
    return () => {
      seqRef.current += 1;
    };
  }, [fail]);

  async function press(acts: GoalAct[], undoing?: { goal: GoalCard; kind: "done" | "drop" }) {
    if (busyRef.current) return false;
    busyRef.current = true;
    const seq = ++seqRef.current;
    setBusy(true);
    try {
      const saved = await goalAct(acts);
      if (seq !== seqRef.current) return false;
      applyBoard(saved.board);
      if (saved.note) fail(saved.note);
      else ok(null);
      setUndo(undoing && !saved.note ? undoing : null);
      if (!saved.note && acts.some((a) => a.act === "add")) setDraft("");
      onChange?.();
      return !saved.note;
    } catch (err) {
      if (seq === seqRef.current) fail(err);
      return false;
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  function add(e: FormEvent) {
    e.preventDefault();
    if (busy || busyRef.current) return;
    void press([{ act: "add", text: draft }]);
  }

  function cancelEdit() {
    setEditing(null);
    if (note?.error) clear();
  }

  async function saveEdit(e: FormEvent) {
    e.preventDefault();
    if (!editing || busy) return;
    const goal = board?.mine.find((g) => g.id === editing.id);
    if (goal && editing.text === (goal.editText ?? goal.title)) {
      cancelEdit();
      return;
    }
    if (await press([{ act: "edit", id: editing.id, text: editing.text }])) {
      setEditing(null);
    }
  }

  if (board === null) {
    return (
      <FluidGrid className="objectives-grid" minItemWidth="360px">
        {children}
        {note ? (
          <section className="card objectives-card" aria-label="Goals">
            <StatusLine note={note} className="note" />
            <div className="card-buttons">
              <button type="button" className="quiet" onClick={load}>
                {TRY_AGAIN}
              </button>
            </div>
          </section>
        ) : (
          <CardSkeleton label="Loading goals…" />
        )}
      </FluidGrid>
    );
  }

  return (
    <>
      <FluidGrid className="objectives-grid" minItemWidth="360px">
        {children}
        <section className="card objectives-card" aria-label="Today">
          <span className="xp-level">Today</span>
          {board.week && <YourWeekRow week={board.week} busy={busy} onTrack={(id) => void press([{ act: "track", id }])} />}
          {board.followUp && <FollowUpRow followUp={board.followUp} onAsk={onAsk} />}
          {board.today.length === 0 ? (
            !board.followUp && !board.week && <p className="home-muted">{TODAY_EMPTY}</p>
          ) : (
            board.today.map((g) => (
              <div key={g.id} className="goal-row">
                {g.prompt && <p>{g.prompt}</p>}
                <Summary goal={g} />
              </div>
            ))
          )}
        </section>
        <section className="card objectives-card" aria-label="This season">
          <div className="xp-line">
            <span className="xp-level">This season</span>
            <span className="xp-amount">{board.season.label}</span>
          </div>
          <p className="home-muted">{doneLine(board.season.done)}</p>
          {board.season.badgeLine && <p className="home-muted">{board.season.badgeLine}</p>}
          {board.season.bonus && <p className="goal-bonus">{board.season.bonus}</p>}
          {board.season.badges.length > 0 && (
            <ul className="goal-list" aria-label="Badges">
              {board.season.badges.map((b) => (
                <li key={b} className="goal-row">
                  <strong>{b} badge</strong>
                </li>
              ))}
            </ul>
          )}
          {board.season.trophies.length === 0 ? (
            <p className="home-muted">{SHELF_EMPTY}</p>
          ) : (
            <ul className="goal-list" aria-label="Trophies">
              {board.season.trophies.map((g) => (
                <li key={g.id} className="goal-row">
                  <strong>{g.title}</strong>
                  {g.doneOn && <span className="home-muted"> · {g.doneOn}</span>}
                </li>
              ))}
            </ul>
          )}
        </section>
      </FluidGrid>

      <section className="card objectives-card" aria-label="My goals">
        <span className="xp-level">My goals</span>
        <form className="goal-add" onSubmit={add}>
          <input
            type="text"
            value={draft}
            placeholder={ADD_HINT}
            aria-label="New goal"
            maxLength={GOAL_MAX}
            onChange={(e) => {
              setDraft(e.target.value);
              if (note?.error) clear();
            }}
          />
          <button type="submit" disabled={busy}>
            Add
          </button>
        </form>
        <StatusLine note={note} className="note" />
        {undo && (
          <p className="note" role="status">
            {undo.kind === "done" ? finishedLine(undo.goal.title) : droppedLine(undo.goal.title)}{" "}
            <button type="button" className="quiet" disabled={busy} onClick={() => void press([{ act: "restore", id: undo.goal.id }])}>
              Undo
            </button>
          </p>
        )}
        {board.mine.length === 0 ? (
          <p className="home-muted">{MINE_EMPTY}</p>
        ) : (
          <FluidGrid as="ul" className="goal-cards" minItemWidth="360px" aria-label="Goals">
            {board.mine.map((g) => (
              <li key={g.id} className="goal-row">
                <Summary goal={g} />
                {editing?.id === g.id ? (
                  <form className="goal-add goal-edit" onSubmit={(e) => void saveEdit(e)}>
                    <input
                      type="text"
                      autoFocus
                      aria-label={`Edit goal: ${g.title}`}
                      maxLength={Math.max(GOAL_MAX, (g.editText ?? g.title).length)}
                      value={editing.text}
                      disabled={busy}
                      onChange={(e) => {
                        setEditing({ id: g.id, text: e.target.value });
                        if (note?.error) clear();
                      }}
                      onKeyDown={(e) => {
                        if (e.key === "Escape" && !busy) {
                          e.preventDefault();
                          e.stopPropagation();
                          cancelEdit();
                        }
                      }}
                    />
                    <button type="submit" disabled={busy}>Save</button>
                    <button type="button" className="quiet" disabled={busy} onClick={cancelEdit}>Cancel</button>
                  </form>
                ) : (
                  <div className="card-buttons">
                    {g.plusOne && (
                      <button
                        type="button"
                        className="quiet"
                        disabled={busy}
                        aria-label={`+1 on ${g.title}`}
                        onClick={() => void press([{ act: "bump", id: g.id }])}
                      >
                        +1
                      </button>
                    )}
                    <button
                      type="button"
                      className="quiet"
                      disabled={busy || editing !== null}
                      aria-label={`Edit: ${g.title}`}
                      onClick={() => {
                        clear();
                        setEditing({ id: g.id, text: g.editText ?? g.title });
                      }}
                    >
                      Edit
                    </button>
                    <button
                      type="button"
                      className="quiet"
                      disabled={busy}
                      aria-label={`Done: ${g.title}`}
                      onClick={() => void press([{ act: "done", id: g.id }], { goal: g, kind: "done" })}
                    >
                      Done
                    </button>
                    <button
                      type="button"
                      className="quiet"
                      disabled={busy}
                      aria-label={`Drop: ${g.title}`}
                      onClick={() => void press([{ act: "drop", id: g.id }], { goal: g, kind: "drop" })}
                    >
                      Drop
                    </button>
                  </div>
                )}
              </li>
            ))}
          </FluidGrid>
        )}
        {board.suggested.length > 0 && (
          <ul className="goal-list" aria-label="Suggested">
            {board.suggested.map((g) => (
              <li key={g.id} className="goal-row">
                <span>Track goal: {g.title}?</span>
                <div className="card-buttons">
                  <button
                    type="button"
                    disabled={busy}
                    aria-label={`Track: ${g.title}`}
                    onClick={() => void press([{ act: "track", id: g.id }])}
                  >
                    Track
                  </button>
                  <button
                    type="button"
                    className="quiet"
                    disabled={busy}
                    aria-label={`Not now: ${g.title}`}
                    onClick={() => void press([{ act: "notNow", id: g.id }])}
                  >
                    Not now
                  </button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>
    </>
  );
}
