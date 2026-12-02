import { useEffect, useEffectEvent, useState, type FormEvent } from "react";
import {
  addPersonalFact,
  editMemoryRow,
  getBehavior,
  getMemory,
  pauseMemoryRow,
  saveBehavior,
  setMemoryWrites,
  type Behavior as Shape,
  type BehaviorPage,
  type Lane,
  type MemoryNotes,
  type MemoryRow,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import { ChangeRows } from "./ChangeRows";
import { BackupsPanel } from "./features/backups/BackupsPanel";
import { SelfImprove } from "./SelfImprove";
import { Toggle } from "./Toggle";

export const AUTOCOMPLETE_NOTE =
  "Muted ghost text finishes your line in the composer; Tab accepts. Off by default.";
export const COMPOSER_GLOW_NOTE = "Soft light around the composer while a reply comes in. Off by default.";
export const SUGGESTIONS_NOTE =
  "A few next steps to tap, under the box, on Home and after replies. They learn from what you pick.";
export const LANE_NOTE =
  "When two suggestions in a chat are close, the one on this side goes first. A much stronger one still leads.";
const LANES: { value: Lane; label: string }[] = [
  { value: "coding", label: "Coding" },
  { value: "life", label: "Life" },
];
const laneLabel = (lane: Lane) => LANES.find((l) => l.value === lane)?.label ?? "Coding";
export const QUIET_NOTE = "Leave both empty for no quiet hours.";
export const SCHEDULE_NOTE = `Automations run on their schedule while ${PRODUCT_NAME} is open or in the tray. Quiet hours hold back Pulse digests and suggestions. PC alerts, such as low disk, and scheduled automations still go ahead, and the daily budget doesn't hold an automation back yet.`;
export const DOCK_NOTE =
  "Main pages become rearrangeable tabs in side-by-side panes: drag a tab to move it, drop it on a pane's edge to split, drag the divider to resize. Off keeps today's fixed layout. The layout is kept in shell.json.";

function quietLabel(b: Shape) {
  return b.quietStart ? `${b.quietStart}–${b.quietEnd}` : "None";
}

function activeLoops(notes: MemoryNotes | null): MemoryRow[] {
  if (!notes) return [];
  return notes.rows.filter(
    (r) => !r.proposed && Boolean(r.learned?.trim() || r.continueLearning?.trim()),
  );
}

/** Settings → Behavior: the tray, the composer, and limits on scheduled
 * work, saved in shell.json. `readOnly` is the web app's view. */
export function Behavior({
  tray,
  readOnly = false,
  onCloseToTray,
  dock,
}: {
  /** This platform has a tray. */
  tray: boolean;
  readOnly?: boolean;
  /** Settings keeps its own copy of the tray choice for General's save. */
  onCloseToTray?: (on: boolean) => void;
  /** Dockable panels, on the desktop shell only; absent anywhere else. */
  dock?: { on: boolean; onToggle: (on: boolean) => void } | null;
}) {
  const [page, setPage] = useState<BehaviorPage | null>(null);
  const [memNotes, setMemNotes] = useState<MemoryNotes | null>(null);
  const [steerDraft, setSteerDraft] = useState("");
  const [loopEditId, setLoopEditId] = useState<string | null>(null);
  const [loopDraft, setLoopDraft] = useState("");
  const [loopBusy, setLoopBusy] = useState(false);
  const [start, setStart] = useState("");
  const [end, setEnd] = useState("");
  const [note, setNote] = useState<string | null>(null);

  function show(next: BehaviorPage) {
    setPage(next);
    setStart(next.behavior.quietStart);
    setEnd(next.behavior.quietEnd);
  }

  // Runs each time this page shows. A quiet hour typed and not saved keeps the
  // edit; untouched, it takes the saved one.
  const refresh = useEffectEvent((next: BehaviorPage) => {
    const was = page?.behavior;
    setPage(next);
    if (!was || start === was.quietStart) setStart(next.behavior.quietStart);
    if (!was || end === was.quietEnd) setEnd(next.behavior.quietEnd);
  });
  useEffect(() => {
    getBehavior().then(
      (next) => refresh(next),
      (err) => setNote(String(err)),
    );
    if (typeof getMemory === "function") {
      getMemory().then(
        (next) => setMemNotes(next),
        () => {},
      );
    }
  }, []);

  if (!page) return <p className="note">{note ?? "Loading…"}</p>;
  const loaded = page;
  const b = loaded.behavior;
  const loops = activeLoops(memNotes);

  if (readOnly) {
    return (
      <dl aria-label="Behavior">
        {tray && (
          <>
            <dt>Close to tray</dt>
            <dd>{loaded.closeToTray ? "On" : "Off"}</dd>
          </>
        )}
        <dt>Suggestions</dt>
        <dd>{b.suggestions ? "On" : "Off"}</dd>
        {b.suggestions && (
          <>
            <dt>Suggestions lean toward</dt>
            <dd>{laneLabel(b.lane)}</dd>
          </>
        )}
        <dt>Sentence autocomplete</dt>
        <dd>{b.autocomplete ? "On" : "Off"}</dd>
        <dt>Composer glow</dt>
        <dd>{b.composerGlow ? "On" : "Off"}</dd>
        <dt>Quiet hours</dt>
        <dd>{quietLabel(b)}</dd>
        {memNotes && (
          <>
            <dt>Active learning loops</dt>
            <dd>{loops.filter((l) => !l.paused).length}</dd>
          </>
        )}
      </dl>
    );
  }

  async function updateMem(work: Promise<MemoryNotes>, done: string) {
    setLoopBusy(true);
    try {
      const next = await work;
      setMemNotes(next);
      setLoopEditId(null);
      setNote(done);
    } catch (err) {
      setNote(String(err));
    } finally {
      setLoopBusy(false);
    }
  }

  function addRule(event: FormEvent) {
    event.preventDefault();
    const trimmed = steerDraft.trim();
    if (!trimmed || typeof addPersonalFact !== "function") return;
    setSteerDraft("");
    void updateMem(addPersonalFact(trimmed, "thinking"), "Added habit rule.");
  }

  async function save(closeToTray: boolean, next: Shape, done: string) {
    try {
      const saved = await saveBehavior(closeToTray, next);
      show(saved);
      if (saved.closeToTray !== loaded.closeToTray) onCloseToTray?.(saved.closeToTray);
      setNote(done);
    } catch (err) {
      setNote(String(err));
    }
  }

  function change(over: Partial<Shape>) {
    void save(loaded.closeToTray, { ...b, ...over }, "Saved.");
  }

  function saveQuiet(event: FormEvent) {
    event.preventDefault();
    void save(
      loaded.closeToTray,
      { ...b, quietStart: start, quietEnd: end },
      start || end ? "Quiet hours saved." : "No quiet hours.",
    );
  }

  return (
    <div className="behavior" role="group" aria-label="Behavior">
      {tray && (
        <Toggle checked={loaded.closeToTray} onChange={(on) => void save(on, b, "Saved.")}>
          Closing the window keeps {PRODUCT_NAME} in the tray
        </Toggle>
      )}
      <Toggle checked={b.suggestions} onChange={(on) => change({ suggestions: on })}>
        Suggestions
      </Toggle>
      <p className="note">{SUGGESTIONS_NOTE}</p>
      {b.suggestions && (
        <>
          <label>
            Suggestions lean toward
            <select value={b.lane} onChange={(e) => change({ lane: e.target.value as Lane })}>
              {LANES.map((l) => (
                <option key={l.value} value={l.value}>
                  {l.label}
                </option>
              ))}
            </select>
          </label>
          <p className="note">{LANE_NOTE}</p>
        </>
      )}
      <Toggle checked={b.autocomplete} onChange={(on) => change({ autocomplete: on })}>
        Sentence autocomplete
      </Toggle>
      <p className="note">{AUTOCOMPLETE_NOTE}</p>
      <Toggle checked={b.composerGlow} onChange={(on) => change({ composerGlow: on })}>
        Composer glow
      </Toggle>
      <p className="note">{COMPOSER_GLOW_NOTE}</p>
      {dock && (
        <>
          <h2>Pages</h2>
          <Toggle checked={dock.on} onChange={dock.onToggle}>
            Dockable panels
          </Toggle>
          <p className="note">{DOCK_NOTE}</p>
        </>
      )}
      <h2>Automations &amp; limits</h2>
      <form onSubmit={saveQuiet}>
        <div className="behavior-quiet-grid">
          <label>
            Quiet hours start
            <input type="time" value={start} onChange={(e) => setStart(e.target.value)} />
          </label>
          <label>
            Quiet hours end
            <input type="time" value={end} onChange={(e) => setEnd(e.target.value)} />
          </label>
        </div>
        <p className="note">{QUIET_NOTE}</p>
        <button type="submit">Save quiet hours</button>
      </form>
      <p className="note">{SCHEDULE_NOTE}</p>
      {memNotes && (
        <section className="behavior-loops" aria-label="Habit and learning loops">
          <h2>Habit &amp; learning loops</h2>
          <p className="note">
            Active takeaways and continue-learning loops shaping how {PRODUCT_NAME} adapts its habits and coaching.
          </p>
          {typeof setMemoryWrites === "function" && (
            <Toggle
              checked={memNotes.writesOn}
              onChange={(on) =>
                void updateMem(
                  setMemoryWrites(on),
                  on ? "Adapting from contextual learning." : "Contextual learning paused.",
                )
              }
            >
              Adapt from contextual learning
            </Toggle>
          )}
          {loops.length > 0 ? (
            <ul className="rows" aria-label="Active learning loops">
              {loops.map((loop) => (
                <li
                  key={loop.id}
                  className={loop.paused ? "card muted" : "card"}
                  aria-label={loop.text}
                >
                  {loopEditId === loop.id ? (
                    <input
                      aria-label={`Steer loop ${loop.text}`}
                      value={loopDraft}
                      onChange={(e) => setLoopDraft(e.target.value)}
                    />
                  ) : (
                    <div className="card-title">{loop.text}</div>
                  )}
                  <div className="card-status">
                    {loop.group}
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
                          disabled={loopBusy || !loopDraft.trim()}
                          onClick={() =>
                            void updateMem(
                              editMemoryRow(loop.id, loopDraft.trim()),
                              "Updated habit loop.",
                            )
                          }
                        >
                          Save
                        </button>
                        <button
                          type="button"
                          className="quiet"
                          onClick={() => setLoopEditId(null)}
                        >
                          Cancel
                        </button>
                      </>
                    ) : (
                      <>
                        {!loop.paused && typeof editMemoryRow === "function" && (
                          <button
                            type="button"
                            className="quiet"
                            disabled={loopBusy}
                            aria-label={`Edit habit loop ${loop.text}`}
                            onClick={() => {
                              setLoopEditId(loop.id);
                              setLoopDraft(loop.text);
                            }}
                          >
                            Edit
                          </button>
                        )}
                        {typeof pauseMemoryRow === "function" && (
                          <button
                            type="button"
                            className="quiet"
                            disabled={loopBusy}
                            aria-label={`${loop.paused ? "Resume" : "Pause"} habit loop ${loop.text}`}
                            onClick={() =>
                              void updateMem(
                                pauseMemoryRow(loop.id, !loop.paused),
                                loop.paused ? "Resumed habit loop." : "Paused habit loop.",
                              )
                            }
                          >
                            {loop.paused ? "Resume loop" : "Pause loop"}
                          </button>
                        )}
                      </>
                    )}
                  </div>
                </li>
              ))}
            </ul>
          ) : (
            <p className="note">No active contextual learning loops yet.</p>
          )}
          {typeof addPersonalFact === "function" && (
            <form className="add" onSubmit={addRule}>
              <input
                aria-label="Add a habit or workflow rule"
                placeholder="Steer how it helps, like: Run full test suites before replying"
                value={steerDraft}
                onChange={(e) => setSteerDraft(e.target.value)}
              />
              <button type="submit" disabled={loopBusy || !steerDraft.trim()}>
                Add rule
              </button>
            </form>
          )}
        </section>
      )}
      <SelfImprove />
      <ChangeRows />
      <BackupsPanel />
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
    </div>
  );
}
