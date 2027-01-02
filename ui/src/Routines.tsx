import { useCallback, useEffect, useRef, useState, type MouseEvent } from "react";
import {
  allowRoutine,
  applyRoutineFix,
  claimRoutineOwnership,
  dismissRoutineFix,
  listRoutines,
  revokeRoutine,
  runRoutineNow,
  setRoutineOn,
  undoRoutine,
  type RoutineRow,
} from "./routinesApi";
import { inShell } from "./transport";
import { Toggle } from "./Toggle";
import { ConfirmRow } from "./ui";
import { ago } from "./ago";
import { errorText } from "./errorText";
import { startPoll } from "./features/poll/startPoll";
import { RemoteJobs } from "./features/remote-jobs/RemoteJobs";
import { SyncConflictBadge } from "./features/sync/SyncConflictBadge";
import { findConflictForItem, useSyncConflicts } from "./features/sync/useSyncConflicts";
import "./features/workboard/Workboard.css";

export const ROUTINES_NOTE =
  "Routines are fixed steps saved from a chat turn. They run with no model unless a step needs one, so they're fast and cheap.";
export const ROUTINES_EMPTY = "No routines yet. After a chat turn, ask to save what it just did as a routine.";

/** Allow and Undo open on a pointer click only: Enter or Space on a focused button does nothing. */
function pointer(e: MouseEvent) {
  return e.detail > 0;
}

function isUnsupportedError(err: unknown): boolean {
  if (!inShell()) return true;
  return /unknown command|not supported|not available|paired browser|not served/i.test(errorText(err));
}

type Asking =
  | { name: string; act: "undo" | "fix" | "dismiss" }
  | { name: string; act: "allow"; hash: string; changeDetails: string[] };

export function consentLine(row: RoutineRow): string | null {
  const changes = row.changes.join(", ");
  switch (row.consent) {
    case "read_only":
      return "Only reads, so it runs on its own.";
    case "allowed":
      return `Allowed to change things: ${changes}.`;
    case "edited":
      return `Edited since you allowed it. Its changes (${changes}) won't run until you allow them again.`;
    case "not_allowed":
      return `Changes things (${changes}). Those steps won't run until you allow them.`;
    default:
      return null;
  }
}

export function runsLine(row: RoutineRow, now: number): string {
  if (row.runs === 0 || row.lastAtMs === null) return "Not run yet.";
  const runs = row.runs === 1 ? "1 run" : `${row.runs} runs`;
  const calls = row.modelCalls === 1 ? "1 model call" : `${row.modelCalls} model calls`;
  const last = row.lastOk ? "finished" : "stopped";
  return `${runs}, ${calls}. Last ${ago(row.lastAtMs, now)}, ${last}.`;
}

export function runsOnLine(row: RoutineRow): string | null {
  if (row.ownershipPending) {
    return `Waiting for ${row.ownerDeviceName || "the owner"} to hand off`;
  }
  if (row.runsHere !== false) return null;
  return `Runs on ${row.ownerDeviceName || "another device"}`;
}

/** Automations → Routines: each saved routine with what starts it, whether
 * its change steps are allowed, on or off, and its runs and model calls.
 * `active`: the Automations tab is showing. It loads on each visit and polls
 * only while active and the window is visible. */
export function Routines({ active = true }: { active?: boolean } = {}) {
  const [allRows, setRows] = useState<RoutineRow[] | null>(null);
  const [hidden, setHidden] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [rowNotes, setRowNotes] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [asking, setAsking] = useState<Asking | null>(null);
  const [results, setResults] = useState<Record<string, string>>({});
  const [now, setNow] = useState(() => Date.now());
  const {
    conflicts: syncConflicts,
    error: syncConflictsError,
    refresh: refreshSyncConflicts,
    resolve: resolveSyncConflict,
  } = useSyncConflicts(active);
  const busyRef = useRef(false);
  const seqRef = useRef(0);

  const load = useCallback(() => {
    const seq = ++seqRef.current;
    listRoutines().then(
      (next) => {
        if (seq !== seqRef.current) return;
        setHidden(false);
        setLoadError(null);
        setRows(next);
        setNow(Date.now());
      },
      (err) => {
        if (seq !== seqRef.current) return;
        if (isUnsupportedError(err)) setHidden(true);
        else setLoadError(errorText(err));
      },
    );
  }, []);

  useEffect(() => {
    if (active) load();
  }, [active, load]);

  useEffect(() => {
    if (hidden || !active) return;
    let live = true;
    const stop = startPoll(
      () => {
        if (busyRef.current) return;
        const seq = seqRef.current;
        setNow(Date.now());
        void listRoutines().then(
          (next) => {
            if (live && !busyRef.current && seq === seqRef.current) setRows(next);
          },
          () => {},
        );
      },
      { intervalMs: 60_000 },
    );
    return () => {
      live = false;
      stop();
    };
  }, [hidden, active]);

  function setRowNote(name: string, msg: string | null) {
    setRowNotes((prev) => {
      if (msg === null) {
        if (!(name in prev)) return prev;
        const next = { ...prev };
        delete next[name];
        return next;
      }
      return { ...prev, [name]: msg };
    });
  }

  async function act(name: string, work: () => Promise<RoutineRow[]>) {
    if (busyRef.current) return;
    busyRef.current = true;
    seqRef.current += 1;
    setBusy(name);
    setAsking(null);
    try {
      setRows(await work());
      setNow(Date.now());
      setRowNote(name, null);
      setNote(null);
    } catch (err) {
      setRowNote(name, errorText(err));
      // A routine saved since the list loaded is refused: load it again, so
      // the next Allow shows what it does now.
      await listRoutines().then(setRows, () => {});
    } finally {
      busyRef.current = false;
      setBusy(null);
    }
  }

  /** Undo or Apply fix: a status line, then the list again. */
  async function change(name: string, work: () => Promise<string>) {
    if (busyRef.current) return;
    busyRef.current = true;
    seqRef.current += 1;
    setBusy(name);
    setAsking(null);
    try {
      const msg = await work();
      const next = await listRoutines();
      setRows(next);
      setNow(Date.now());
      if (next.some((r) => r.name === name)) {
        setRowNote(name, msg);
        setNote(null);
      } else {
        setRowNote(name, null);
        setNote(msg);
      }
    } catch (err) {
      setRowNote(name, errorText(err));
    } finally {
      busyRef.current = false;
      setBusy(null);
    }
  }

  async function run(name: string) {
    if (busyRef.current) return;
    busyRef.current = true;
    seqRef.current += 1;
    setBusy(name);
    // The list loads again after the run: an open Allow mustn't change under the person.
    setAsking(null);
    try {
      const got = await runRoutineNow(name);
      setResults((cur) => ({ ...cur, [name]: got.error || got.text }));
    } catch (err) {
      setResults((cur) => ({ ...cur, [name]: errorText(err) }));
      busyRef.current = false;
      setBusy(null);
      return;
    }
    // A failed refresh keeps the run's reply; the next poll or visit loads the list.
    try {
      setRows(await listRoutines());
      setNow(Date.now());
    } catch (err) {
      setRowNote(name, errorText(err));
    } finally {
      busyRef.current = false;
      setBusy(null);
    }
  }

  function ask(e: MouseEvent, next: Asking) {
    if (!pointer(e) || busy !== null || busyRef.current) return;
    setAsking(next);
  }

  if (hidden || (allRows === null && !loadError)) return null;
  const rows = allRows && allRows.filter((row) => !row.remoteKind);
  const remoteRows = (allRows ?? []).filter((row) => row.remoteKind);

  return (
    <section className="routines" aria-label="Routines">
      <div className="wb-section-head">
        <h3>Routines</h3>
        {rows && rows.length > 0 && <span className="wb-section-meta">{rows.length}</span>}
      </div>
      <p className="note">{ROUTINES_NOTE}</p>
      {rows === null && loadError && (
        <div>
          <p className="note" role="alert">
            {loadError}
          </p>
          <button
            type="button"
            className="quiet"
            onClick={() => {
              setLoadError(null);
              load();
            }}
          >
            Try again
          </button>
        </div>
      )}
      {rows && rows.length === 0 && (
        <div className="wb-empty-state">
          <p className="empty">{ROUTINES_EMPTY}</p>
        </div>
      )}
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
      <ul className="rows">
        {(rows ?? []).map((row) => {
          const broken = row.problems.length > 0;
          const consent = consentLine(row);
          const runsHere = row.runsHere !== false;
          const runsOn = runsOnLine(row);
          const isAsking = asking?.name === row.name ? asking.act : null;
          const rowNote = rowNotes[row.name];
          const controlsDisabled = busy !== null || !runsHere;
          // A Run now's full report, else the newest run's last line.
          const shown = results[row.name] ?? row.lastLine;
          return (
            <li key={row.name} className="card automation routine" aria-label={row.name}>
              <div className="fleet-card-head">
                <div className="card-title">{row.name}</div>
                <SyncConflictBadge
                  conflict={findConflictForItem(syncConflicts, "routine", row.name)}
                  refreshError={syncConflictsError}
                  onRetryRefresh={refreshSyncConflicts}
                  onResolve={resolveSyncConflict}
                />
              </div>
              {row.about && <div className="card-status">{row.about}</div>}
              {runsOn && <div className="card-status">{runsOn}</div>}
              {broken ? (
                <div className="card-health" role="alert">
                  Can't run: {row.problems.join(" ")}
                </div>
              ) : (
                <>
                  <div className="card-status">
                    {row.triggers.join(" · ") || "No triggers"} · {row.steps === 1 ? "1 step" : `${row.steps} steps`}
                  </div>
                  {consent && <div className="card-check">{consent}</div>}
                  <div className="card-status">{runsLine(row, now)}</div>
                  {shown && <pre className="card-detail">{shown}</pre>}
                  <Toggle
                    checked={row.on}
                    disabled={controlsDisabled}
                    onChange={(next) => void act(row.name, () => setRoutineOn(row.name, next))}
                  >
                    {`Run ${row.name} on its triggers`}
                  </Toggle>
                </>
              )}
              {row.fix && (
                <div className="card-check routine-fix" role="group" aria-label={`Suggested fix for ${row.name}`}>
                  <p>
                    {`The same repair to step ${row.fix.step} worked in ${row.fix.seen} runs. Make it part of the routine?`}
                  </p>
                  <pre className="card-detail">{`Now:  ${row.fix.before}\nFixed: ${row.fix.after}`}</pre>
                </div>
              )}
              {rowNote && (
                <p className="note" role="status">
                  {rowNote}
                </p>
              )}
              {isAsking === "fix" && row.fix && (
                <ConfirmRow
                  question={`Fix step ${row.fix.step} in ${row.name}?`}
                  detail="Undo takes it back."
                  action="Fix"
                  busy={busy !== null}
                  onConfirm={() => void change(row.name, () => applyRoutineFix(row.name))}
                  onCancel={() => setAsking(null)}
                />
              )}
              {isAsking === "dismiss" && row.fix && (
                <ConfirmRow
                  question={`Dismiss the suggested fix for ${row.name}?`}
                  action="Dismiss"
                  busy={busy !== null}
                  onConfirm={() => void act(row.name, () => dismissRoutineFix(row.name))}
                  onCancel={() => setAsking(null)}
                />
              )}
              {isAsking === "allow" && asking?.act === "allow" && (
                <>
                  <pre className="card-detail">{asking.changeDetails.join("\n")}</pre>
                  <ConfirmRow
                    question={`Allow ${row.name} to change things?`}
                    detail="The steps above will run on their own, as shown. Editing the routine takes this back."
                    action="Allow"
                    busy={busy !== null}
                    onConfirm={() => void act(row.name, () => allowRoutine(row.name, asking.hash))}
                    onCancel={() => setAsking(null)}
                  />
                </>
              )}
              {isAsking === "undo" && (
                <ConfirmRow
                  question={`Undo the newest change to ${row.name}?`}
                  detail="A routine that was just saved is removed. Its text stays in the change history."
                  action="Undo"
                  busy={busy !== null}
                  onConfirm={() => void change(row.name, () => undoRoutine(row.name))}
                  onCancel={() => setAsking(null)}
                />
              )}
              {isAsking === null && (
                <div className="card-buttons">
                  {row.fix && (
                    <>
                      <button
                        type="button"
                        disabled={busy !== null}
                        onClick={(e) => ask(e, { name: row.name, act: "fix" })}
                      >
                        Apply fix…
                      </button>
                      <button
                        type="button"
                        className="quiet"
                        disabled={busy !== null}
                        onClick={() => setAsking({ name: row.name, act: "dismiss" })}
                      >
                        Dismiss fix
                      </button>
                    </>
                  )}
                  {!broken && runsHere && (
                    <button
                      type="button"
                      className="wb-card-primary"
                      disabled={controlsDisabled}
                      onClick={() => void run(row.name)}
                    >
                      {busy === row.name ? "Running…" : "Run now"}
                    </button>
                  )}
                  {!broken && !runsHere && row.ownershipPending && (
                    <button type="button" className="wb-card-primary" disabled>
                      Waiting for owner…
                    </button>
                  )}
                  {!broken && !runsHere && !row.ownershipPending && (
                    <button
                      type="button"
                      className="wb-card-primary"
                      disabled={busy !== null}
                      onClick={() =>
                        void act(row.name, async () => {
                          await claimRoutineOwnership(row.name);
                          return listRoutines();
                        })
                      }
                    >
                      Run on this device
                    </button>
                  )}
                  {(row.consent === "not_allowed" || row.consent === "edited") && (
                    <button
                      type="button"
                      className="quiet"
                      disabled={busy !== null || !row.hash}
                      onClick={(e) => {
                        if (!row.hash) return;
                        ask(e, {
                          name: row.name,
                          act: "allow",
                          hash: row.hash,
                          changeDetails: [...row.changeDetails],
                        });
                      }}
                    >
                      Allow changes…
                    </button>
                  )}
                  {row.consent === "allowed" && (
                    <button
                      type="button"
                      className="quiet"
                      disabled={busy !== null}
                      onClick={() => void act(row.name, () => revokeRoutine(row.name))}
                    >
                      Take back
                    </button>
                  )}
                  <button
                    type="button"
                    className="quiet"
                    disabled={busy !== null}
                    onClick={(e) => ask(e, { name: row.name, act: "undo" })}
                  >
                    Undo…
                  </button>
                </div>
              )}
            </li>
          );
        })}
      </ul>
      <RemoteJobs rows={remoteRows} />
    </section>
  );
}
