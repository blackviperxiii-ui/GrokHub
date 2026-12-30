import { errorText } from "./errorText";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  editMemoryRow,
  forgetMemoryRow,
  getLearned,
  getMemory,
  learnedAct,
  learnedSay,
  pauseMemoryRow,
  pinMemoryRow,
  undoForgetMemoryRow,
  type LearnedAct,
  type LearnedLine,
  type LearnedRow,
  type LearnedStage,
  type LearnedTrust,
  type LearnedView,
  type MemoryNotes,
  type MemoryRow,
  type TrustDial,
  type TrustGoal,
  type TrustRow,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import { GrowthTimeline } from "./features/growth/GrowthTimeline";
import { subscribePersonalChanges } from "./features/memory/personalChanges";

export const LEARNED_NOTE = `What ${PRODUCT_NAME} worked out from how you use it: which quick chips and cards you take, and how runs go. It stays on this computer and holds counts only, never what you typed. Forget clears a line so it starts fresh. That's wrong stops a line from being counted or used again. Always makes a line your own rule, whatever is counted.`;
export const LEARNED_PAUSED = "Activity learning is paused. Existing patterns stay in place. Personal cards, Pulse preferences, and local model tuning have separate controls.";
export const LEARNED_EMPTY = "Nothing learned yet. It builds up as you use quick chips, cards and runs.";

export const TRUST_NOTE = `How far ${PRODUCT_NAME} may go in each area. Watch only keeps learning and shows nothing. Offer only asks every time. Act when sure makes a change once you've said yes to it three times, and it can always be undone. Deleting, spending, sending and permissions always ask.`;
export const TRUST_ASKING = "Too much was undone lately, so everything asks first for a few days.";
export const TRUST_RESTING = "An area that got worse asks first for a month.";
export const CARRY_NOTE = `A backup saves the activity patterns and decision history shown here so you can move them to another computer. The report shows any errors ${PRODUCT_NAME} ran into, using numbers only. Nothing leaves your computer.`;
export const IMPORT_WARN = "Taking in a backup replaces the activity patterns and decision history shown here. One copy is kept so you can put it back.";
export const ASKS_NOTE = `${PRODUCT_NAME} tried these on a share of real work and they held. It asks because of how far you let this area go. A change made this way can still be undone.`;
export const ASK_YES = "Yes noted. The change goes in the next time it looks.";
export const ASK_NO = "No noted. It won't ask about this again for a month.";
export const DECISIONS_EMPTY = "No changes made yet. When it adjusts something for you, it shows up here.";
export const LOOPS_NOTE = `Things ${PRODUCT_NAME} noticed in your Personal cards and is still tracking. You can pause or forget a loop. Editing its card saves your own words in Personal and ends the old inferred loop.`;

const DIAL: Record<TrustDial, string> = {
  watch: "Watch only",
  offer: "Offer only",
  act: "Act when sure",
};

const GOAL: Record<TrustGoal, string> = {
  cheapest: "Lowest cost",
  fastest: "Fastest answers",
  quiet: "Fewest interruptions",
  best_quality: "Best quality",
};
export const GOAL_NOTE = "When two changes are both likely right, the one that serves this goes first.";

/** Why changes wait right now, or nothing when they don't. */
export function waitingLine(now: LearnedTrust["now"]) {
  if (now.halted) return "Halt is on, so changes wait.";
  if (now.gaming) return "A game is running, so changes wait.";
  if (now.quiet) return "It's quiet hours, so changes wait.";
  if (now.busy) return "You're in the middle of something, so changes wait.";
  return null;
}

/** One area's scoreboard line, or nothing before anything was counted. */
export function scoreLine(row: TrustRow) {
  if (row.went === null) return null;
  const went = `${row.went}% of what it offered or changed here went your way in the last four weeks`;
  const rest = row.resting ? " It asks first here for a month." : "";
  if (row.trend === "better") return `${went}, up from ${row.before}%.`;
  if (row.trend === "worse") return `${went}, down from ${row.before}%.${rest}`;
  return `${went}.${rest}`;
}

function leftToday(n: number) {
  if (n === 0) return "It has made all its changes for today, so it asks for the rest.";
  return n === 1 ? "It may make 1 more change on its own today." : `It may make ${n} more changes on its own today.`;
}

/** The decision engine's dials and its newest decisions. The cabin's
 * `/learned decisions` and `/learned trust` show and set the same. */
function Trust({ trust, busy, run }: { trust: LearnedTrust; busy: boolean; run: (act: LearnedAct, done: string) => Promise<void> }) {
  return (
    <>
      <h3>How far it may go</h3>
      <p className="note">{TRUST_NOTE}</p>
      {(trust.askingFirst || trust.dials.some((d) => d.resting)) && (
        <div className="confirm">
          <p className="note warn">{trust.askingFirst ? TRUST_ASKING : TRUST_RESTING}</p>
          <button type="button" className="quiet" disabled={busy} onClick={() => void run({ kind: "carryOn" }, "It may act on its own again.")}>
            Carry on
          </button>
        </div>
      )}
      {trust.dials.map((d) => (
        <label key={d.area}>
          {d.label}
          <select value={d.dial} disabled={busy} onChange={(e) => void run({ kind: "trust", area: d.area, dial: e.target.value as TrustDial }, `${d.label} is set to ${DIAL[e.target.value as TrustDial].toLowerCase()}.`)}>
            {(Object.keys(DIAL) as TrustDial[]).map((dial) => (
              <option key={dial} value={dial}>
                {DIAL[dial]}
              </option>
            ))}
          </select>
        </label>
      ))}
      {trust.dials.map((d) => {
        const line = scoreLine(d);
        return (
          line && (
            <p key={d.area} className="note">
              {d.label}: {line}
            </p>
          )
        );
      })}
      <p className="note">{leftToday(trust.leftToday)}</p>
      {waitingLine(trust.now) && <p className="note">{waitingLine(trust.now)}</p>}
      <label>
        What matters most
        <select
          value={trust.goals[0]?.goal ?? ""}
          disabled={busy}
          onChange={(e) => {
            const first = e.target.value as TrustGoal | "";
            const rest = trust.goals.map((g) => g.goal).filter((g) => g !== first);
            void run({ kind: "goals", goals: first === "" ? [] : [first, ...rest] }, first === "" ? "No goal set." : `${GOAL[first]} comes first now.`);
          }}
        >
          <option value="">Nothing set</option>
          {(Object.keys(GOAL) as TrustGoal[]).map((goal) => (
            <option key={goal} value={goal}>
              {GOAL[goal]}
            </option>
          ))}
        </select>
      </label>
      <p className="note">{GOAL_NOTE}</p>
      {trust.asks.length > 0 && (
        <>
          <h3>Waiting for your yes</h3>
          <p className="note">{ASKS_NOTE}</p>
          <ul className="rows" aria-label="Waiting for your yes">
            {trust.asks.map((ask) => (
              <li key={ask.key} className="card" aria-label={ask.title}>
                <div className="card-title">{ask.title}</div>
                <div className="card-status">{ask.why}</div>
                <div className="card-buttons">
                  <button type="button" disabled={busy} onClick={() => void run({ kind: "answer", key: ask.key, yes: true }, ASK_YES)}>
                    Yes
                  </button>
                  <button type="button" className="quiet" disabled={busy} onClick={() => void run({ kind: "answer", key: ask.key, yes: false }, ASK_NO)}>
                    No
                  </button>
                </div>
              </li>
            ))}
          </ul>
        </>
      )}
    </>
  );
}

function Decisions({ trust }: { trust: LearnedTrust }) {
  return (
    <>
      <h3>What it decided</h3>
      {trust.decisions.length === 0 && <p className="empty">{DECISIONS_EMPTY}</p>}
      {trust.decisions.length > 0 && (
        <ul className="rows" aria-label="Decisions">
          {trust.decisions.map((d, i) => (
            <li key={`${d.atMs}-${i}`} className="card" aria-label={`${d.did}: ${d.title}`}>
              <div className="card-title">
                {d.did}: {d.title}
              </div>
              <div className="card-status">{d.why}</div>
              <div className="card-status">{new Date(d.atMs).toLocaleString()}</div>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

const STAGE: Record<LearnedStage, string> = {
  watching: "Still watching",
  suggesting: "Sure enough to suggest",
  acting: "Sure enough to act",
  measuring: "A measurement",
  wrong: "Marked wrong",
  pinned: "You said always",
};

function proof(row: LearnedRow) {
  if (row.stage === "wrong" || row.stage === "pinned") return STAGE[row.stage];
  const seen = row.key.startsWith("trait:")
    ? "Based on Pulse feedback"
    : row.evidence === 1 ? "Seen once" : `Seen ${row.evidence} times`;
  return `${seen} · ${row.sure}% sure · ${STAGE[row.stage]}`;
}

function contextualLoops(notes: MemoryNotes): MemoryRow[] {
  return notes.rows.filter(
    (r) => !r.proposed && Boolean(r.learned?.trim() || r.continueLearning?.trim()),
  );
}

/** Settings → Privacy & data: every belief the learning engine holds, with
 * its evidence, and the buttons that overrule it. The cabin's `/learned`
 * prints the same lines. */
export function Learned() {
  const [view, setView] = useState<LearnedView | null>(null);
  const [viewReadError, setViewReadError] = useState<string | null>(null);
  const viewRead = useRef(0);
  const [growthPersonal, setGrowthPersonal] = useState<MemoryRow[]>([]);
  const [loops, setLoops] = useState<MemoryRow[]>([]);
  const [personalWritesOn, setPersonalWritesOn] = useState(true);
  const [loopReadError, setLoopReadError] = useState<string | null>(null);
  const [forgottenLoop, setForgottenLoop] = useState<string | null>(null);
  const loopRead = useRef(0);
  const loopWriting = useRef(false);
  const [loopEditId, setLoopEditId] = useState<string | null>(null);
  const [loopDraft, setLoopDraft] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [importing, setImporting] = useState(false);
  const [said, setSaid] = useState<string | null>(null);

  const loadLoops = useCallback(async () => {
    if (typeof getMemory !== "function") return;
    const read = ++loopRead.current;
    try {
      const notes = await getMemory();
      if (read === loopRead.current) {
        setLoops(contextualLoops(notes));
        setGrowthPersonal(notes.rows);
        setPersonalWritesOn(notes.writesOn);
        setLoopReadError(null);
      }
    } catch (err) {
      if (read === loopRead.current) setLoopReadError(errorText(err));
    }
  }, []);

  const cancelViewReads = useCallback(() => { ++viewRead.current; }, []);
  const cancelLoopReads = useCallback(() => { ++loopRead.current; }, []);

  const loadView = useCallback(async () => {
    const read = ++viewRead.current;
    setViewReadError(null);
    try {
      const next = await getLearned();
      if (read === viewRead.current) setView(next);
    } catch (err) {
      if (read === viewRead.current) setViewReadError(errorText(err));
    }
  }, []);

  useEffect(() => {
    let live = true;
    queueMicrotask(() => {
      if (!live) return;
      void loadView();
      void loadLoops();
    });
    const unsubscribe = subscribePersonalChanges(() => void loadLoops());
    return () => {
      live = false;
      cancelViewReads();
      cancelLoopReads();
      unsubscribe();
    };
  }, [cancelLoopReads, cancelViewReads, loadLoops, loadView]);

  async function runLoop(work: () => Promise<MemoryNotes>, done: string, after?: () => void) {
    if (loopWriting.current) return;
    loopWriting.current = true;
    const read = loopRead.current;
    setBusy(true);
    try {
      const next = await work();
      // A later invalidation already asked for a newer copy. Don't replace it
      // with this operation's older snapshot as its reply arrives.
      if (read === loopRead.current) {
        ++loopRead.current;
        setLoops(contextualLoops(next));
        setGrowthPersonal(next.rows);
        setPersonalWritesOn(next.writesOn);
        setLoopReadError(null);
      }
      setLoopEditId(null);
      setNote(done);
      after?.();
    } catch (err) {
      setNote(errorText(err));
    } finally {
      loopWriting.current = false;
      setBusy(false);
    }
  }

  function saveLoop(loop: MemoryRow) {
    const text = loopDraft.trim();
    if (text && text !== loop.text.trim() && personalWritesOn && !busy) {
      void runLoop(() => editMemoryRow(loop.id, text), "Correction saved in Personal.");
    }
  }

  async function run(act: LearnedAct, done: string) {
    setBusy(true);
    setConfirming(false);
    try {
      setView(await learnedAct(act));
      setNote(done);
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  /** One of the page's four lines. An import or a put-back changes the
   * list, so it is read again after. */
  async function say(line: LearnedLine) {
    setBusy(true);
    setImporting(false);
    try {
      setSaid(await learnedSay(line));
      if (line === "import" || line === "restore") setView(await getLearned());
    } catch (err) {
      setSaid(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  const empty = view !== null && view.rows.length === 0 && view.singleChips === 0;

  return (
    <div className="settings-cards interests" role="group" aria-label="What the app learned">
      <div className="settings-group">
        <h2>What {PRODUCT_NAME} learned</h2>
        <p className="note">{LEARNED_NOTE}</p>
        {note && (
          <p className="note" role="status">
            {note}
          </p>
        )}
        {forgottenLoop && (
          <button
            type="button"
            className="quiet"
            disabled={busy}
            onClick={() => void runLoop(
              () => undoForgetMemoryRow(forgottenLoop),
              "Restored to Personal.",
              () => setForgottenLoop(null),
            )}
          >
            Undo last forgotten Personal card
          </button>
        )}
        {view?.paused && <p className="note warn">{LEARNED_PAUSED}</p>}
        {view && (
          <div className="card-buttons">
            <button type="button" className="quiet" disabled={busy} onClick={() => void run({ kind: view.paused ? "resume" : "pause" }, view.paused ? "Learning is back on." : "Learning is paused.")}>
              {view.paused ? "Resume activity learning" : "Pause activity learning"}
            </button>
          </div>
        )}
        <GrowthTimeline
          beliefs={view?.rows ?? []}
          personal={loopReadError ? [] : growthPersonal}
          busy={busy}
          onBelief={(row, action) => {
            const kind = action === "pin" ? "always" : action === "wrong" ? "wrong" : "forget";
            return run({ kind, key: row.key }, kind === "always" ? "Style cue pinned." : kind === "wrong" ? "That cue won’t be used again." : "Style cue forgotten.");
          }}
          onPersonal={(row, action) => {
            if (action === "pin") return runLoop(() => pinMemoryRow(row.id, true), "Personal card pinned.");
            if (action === "wrong") return runLoop(() => pauseMemoryRow(row.id, true), "Personal card paused. Edit it in Personal to correct it.");
            return runLoop(() => forgetMemoryRow(row.id), "Forgot Personal card.", () => setForgottenLoop(row.id));
          }}
        />
        {view === null && (
          viewReadError ? (
            <div className="card-buttons">
              <p className="note" role="status">{viewReadError}</p>
              <button type="button" className="quiet" disabled={busy} onClick={() => void loadView()}>
                Try again
              </button>
            </div>
          ) : <p className="empty">Loading…</p>
        )}
        {empty && <p className="empty">{LEARNED_EMPTY}</p>}
        {view && view.rows.length > 0 && (
          <ul className="rows" aria-label="Learned">
            {view.rows.map((row) => (
              <li key={row.key} className={row.stage === "wrong" ? "card muted" : "card"} aria-label={row.title}>
                <div className="card-title">{row.title}</div>
                <div className="card-status">{row.says}</div>
                <div className="card-status">{proof(row)}</div>
                {row.stage !== "wrong" && (
                  <div className="card-buttons">
                    <button type="button" className="quiet" disabled={busy} onClick={() => void run({ kind: "forget", key: row.key }, `Forgot ${row.title}.`)}>
                      Forget
                    </button>
                    <button type="button" className="quiet" disabled={busy} onClick={() => void run({ kind: "wrong", key: row.key }, `${row.title} won't be counted or used again.`)}>
                      That's wrong
                    </button>
                    {row.stage !== "pinned" && row.stage !== "measuring" && (
                      <button type="button" className="quiet" disabled={busy} onClick={() => void run({ kind: "always", key: row.key }, `${row.title} is your rule now.`)}>
                        Always
                      </button>
                    )}
                  </div>
                )}
              </li>
            ))}
          </ul>
        )}
        {view && view.singleChips > 0 && (
          <p className="note">
            Plus counts for {view.singleChips === 1 ? "1 single quick chip" : `${view.singleChips} single quick chips`}, which rank the chip rows.
          </p>
        )}
        {view && !empty && !confirming && (
          <div className="card-buttons">
            <button type="button" className="quiet" disabled={busy} onClick={() => setConfirming(true)}>
              Clear activity learning…
            </button>
          </div>
        )}
        {confirming && (
          <div className="confirm">
            <p className="note warn">This clears the activity patterns and decision history shown here. It does not erase personal cards, chat history, Pulse preferences, or separate model tuning. It can't be undone.</p>
            <button type="button" disabled={busy} onClick={() => void run({ kind: "forgetAll" }, "Cleared activity learning.")}>
              Clear activity learning
            </button>
            <button type="button" className="quiet" onClick={() => setConfirming(false)}>
              Cancel
            </button>
          </div>
        )}
      </div>
      {view && (
        <div className="settings-group">
          <Trust trust={view.trust} busy={busy} run={run} />
        </div>
      )}
      {(view || loops.length > 0 || loopReadError) && (
        <details className="learned-details">
          <summary>Details</summary>
          <div className="learned-details-body">
            {loopReadError && (
              <div role="status">
                <p className="note">Couldn't read Personal learning loops: {loopReadError}</p>
                <button type="button" className="quiet" onClick={() => void loadLoops()}>
                  Retry Personal learning loops
                </button>
              </div>
            )}
            {!loopReadError && loops.length > 0 && (
              <section aria-label="Active learning loops">
                <h3>Active learning loops</h3>
                <p className="note">{LOOPS_NOTE}</p>
                {!personalWritesOn && (
                  <p className="note">Personal saving is off. You can still pause or forget existing cards.</p>
                )}
                <ul className="rows" aria-label="Contextual learning loops">
                  {loops.map((loop) => (
                    <li
                      key={loop.id}
                      className={loop.paused ? "card muted" : "card"}
                      aria-label={loop.text}
                    >
                      {loopEditId === loop.id ? (
                        <input
                          aria-label={`Steer ${loop.text}`}
                          value={loopDraft}
                          disabled={busy}
                          onChange={(e) => setLoopDraft(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.nativeEvent.isComposing) return;
                            if (e.key === "Enter") {
                              e.preventDefault();
                              saveLoop(loop);
                            } else if (e.key === "Escape" && !busy) {
                              e.preventDefault();
                              setLoopEditId(null);
                            }
                          }}
                        />
                      ) : (
                        <div className="card-title">{loop.text}</div>
                      )}
                      <div className="card-status">
                        {loop.group} · {loop.category}
                        {loop.paused ? " · Paused" : " · Active"}
                      </div>
                      {loop.learned && (
                        <div className="card-status">
                          <strong>Learned:</strong> {loop.learned}
                        </div>
                      )}
                      {loop.continueLearning && (
                        <div className="card-status">
                          <strong>Continue learning:</strong> {loop.continueLearning}
                        </div>
                      )}
                      <div className="card-buttons">
                        {loopEditId === loop.id ? (
                          <>
                            <button
                              type="button"
                              disabled={busy || !personalWritesOn || !loopDraft.trim() || loopDraft.trim() === loop.text.trim()}
                              onClick={() => saveLoop(loop)}
                            >
                              Save
                            </button>
                            <button
                              type="button"
                              className="quiet"
                              disabled={busy}
                              onClick={() => setLoopEditId(null)}
                            >
                              Cancel
                            </button>
                          </>
                        ) : (
                          <>
                            {!loop.paused && (
                              <button
                                type="button"
                                className="quiet"
                                disabled={busy || !personalWritesOn}
                                aria-label={`Edit loop ${loop.text}`}
                                onClick={() => {
                                  setLoopEditId(loop.id);
                                  setLoopDraft(loop.text);
                                }}
                              >
                                Edit
                              </button>
                            )}
                            <button
                              type="button"
                              className="quiet"
                              disabled={busy}
                              aria-label={`${loop.paused ? "Resume" : "Pause"} loop ${loop.text}`}
                              onClick={() =>
                                void runLoop(
                                  () => pauseMemoryRow(loop.id, !loop.paused),
                                  loop.paused ? "Personal learning loop resumed." : "Personal learning loop paused.",
                                )
                              }
                            >
                              {loop.paused ? "Resume loop" : "Pause loop"}
                            </button>
                            <button
                              type="button"
                              className="quiet"
                              disabled={busy}
                              aria-label={`Forget loop ${loop.text}`}
                              onClick={() =>
                                void runLoop(
                                  () => forgetMemoryRow(loop.id),
                                  "Personal card forgotten.",
                                  () => setForgottenLoop(loop.id),
                                )
                              }
                            >
                              Forget
                            </button>
                          </>
                        )}
                      </div>
                    </li>
                  ))}
                </ul>
              </section>
            )}
            {view && <Decisions trust={view.trust} />}
            {view && (
              <>
                <h3>Backup and report</h3>
                <p className="note">{CARRY_NOTE}</p>
                <div className="card-buttons">
                  <button type="button" className="quiet" disabled={busy} onClick={() => void say("backup")}>
                    Save a backup
                  </button>
                  <button type="button" className="quiet" disabled={busy} onClick={() => setImporting(true)}>
                    Take in a backup…
                  </button>
                  <button type="button" className="quiet" disabled={busy} onClick={() => void say("restore")}>
                    Put back what was here
                  </button>
                  <button type="button" className="quiet" disabled={busy} onClick={() => void say("report")}>
                    Show the fault report
                  </button>
                </div>
                {importing && (
                  <div className="confirm">
                    <p className="note warn">{IMPORT_WARN}</p>
                    <button type="button" disabled={busy} onClick={() => void say("import")}>
                      Take in the backup
                    </button>
                    <button type="button" className="quiet" onClick={() => setImporting(false)}>
                      Cancel
                    </button>
                  </div>
                )}
                {said && (
                  <pre className="note" role="status" aria-label="Backup and report" style={{ whiteSpace: "pre-wrap" }}>
                    {said}
                  </pre>
                )}
              </>
            )}
          </div>
        </details>
      )}
    </div>
  );
}
