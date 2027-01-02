import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  addAutomation,
  addSuggestedAutomation,
  editAutomation,
  fillBlueprintSeed,
  getAutomationsService,
  listAutomationBlueprints,
  listAutomations,
  listSuggestedAutomations,
  onAutomationRan,
  removeAutomation,
  runAutomation,
  setAutomationEnabled,
  setAutomationsService,
  type AutomationRow,
  type Blueprint,
  type RunResult,
  type SuggestedTile,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import { errorText } from "./errorText";
import { PageShell } from "./LayoutPrimitives";
import { Routines } from "./Routines";
import { Toggle } from "./Toggle";
import { hasUnsavedText, useDirtySource } from "./features/unsaved/useDirtySource";
import { ConfirmRow, PageHead } from "./ui";
import "./features/automations/Automations.css";

export function resultLine(result: RunResult): string {
  if (result.error) return result.error;
  return result.text.trim() || "Finished with no reply.";
}

/** `value` as one shell word, with a leading `~` left for the shell to expand. */
function quotedPath(value: string, shell: "bash" | "powershell"): string {
  const inHome = /^~([/\\]|$)/.test(value);
  const rest = inHome ? value.slice(1) : value;
  switch (shell) {
    case "bash":
      return `${inHome ? "~" : ""}'${rest.split("'").join("'\\''")}'`;
    case "powershell": {
      const quoted = `'${rest.replace(/['\u2018-\u201b]/g, "$&$&")}'`;
      return inHome ? `($HOME + ${quoted})` : quoted;
    }
    default: {
      const never: never = shell;
      return never;
    }
  }
}

/** Fills a Blueprint seed, quoting each path field for the shell. */
function fillBlueprint(tile: Blueprint, values: Record<string, string>): string {
  let seed = tile.seed;
  const filled = { ...values };
  for (const { key, pathShell } of tile.slots) {
    const value = (values[key] ?? "").trim();
    // An empty value stays empty, so fillBlueprintSeed asks for it.
    if (!pathShell || !value) continue;
    seed = seed.split(`'{${key}}'`).join(`{${key}}`);
    filled[key] = quotedPath(value, pathShell);
  }
  return fillBlueprintSeed(seed, filled);
}

/** Row copy for a script-first check: command plus onChange / noAgent gate. */
export function checkLine(row: AutomationRow): string | null {
  const cmd = (row.checkCommand ?? "").trim();
  if (!cmd) return null;
  const bits = [`checks \`${cmd}\` first`];
  if (row.gate.onChange) bits.push("only when it changes");
  if (row.gate.noAgent) bits.push("without AI");
  return bits.join(", ");
}

/** Row copy for a condition or event-stream wait. */
export function waitLine(row: AutomationRow): string | null {
  const w = (row.wait ?? "").trim();
  return w || null;
}

/** Row copy for delivery / run / completion. */
export function lifecycleLine(row: AutomationRow): string | null {
  const line = (row.lifecycle ?? "").trim();
  return line || null;
}

export const KEEP_RUNNING = "Keep running when the app is closed";
export const KEEP_RUNNING_HELP =
  "Installs a login service so scheduled automations keep firing after you quit. Off means they run only while the app is open or in the tray.";

const STILL_SAVING = "Automations are still saving. Try again in a moment.";

export const SUGGESTED_NOTE = "Suggested from your recent work";

export const BLUEPRINTS_NOTE =
  "Starters with a few fields to fill — script-first checks that fail closed before a model call.";

export const AUTOMATIONS_EMPTY =
  "No automations yet. Describe one above in plain words and it runs on its own schedule.";

/** Instructions longer than this, or over two lines, clamp with Show more. */
export const INSTRUCTIONS_CLAMP_CHARS = 140;

/** What a job asks, when it says more than its name. */
export function instructionsLine(row: AutomationRow): string | null {
  const text = (row.instructions ?? "").trim();
  if (!text || text.toLowerCase() === row.name.trim().toLowerCase()) return null;
  return text;
}

function AutomationInstructions({ id, text }: { id: string; text: string }) {
  const [open, setOpen] = useState(false);
  const long = text.length > INSTRUCTIONS_CLAMP_CHARS || text.split("\n").length > 2;
  const blockId = `auto-instructions-${id}`;
  return (
    <div className="auto-instructions">
      <p id={blockId} className={`auto-instructions-text${long && !open ? " auto-instructions-text--clamped" : ""}`}>
        {text}
      </p>
      {long && (
        <button
          type="button"
          className="quiet auto-instructions-toggle"
          aria-expanded={open}
          aria-controls={blockId}
          onClick={() => setOpen((now) => !now)}
        >
          {open ? "Show less" : "Show more"}
        </button>
      )}
    </div>
  );
}

/** A finished run, for the notice in chat and the Activity Dock. */
export type RunNotice = { id: string; name: string; ok: boolean; text: string };

/** `active`: the tab is showing. The page stays mounted so a Run now in
 * flight keeps its button and its reply; it reloads the list on each visit.
 * `onStarted` and `onFinished` hear about each run, so chat and the
 * Activity Dock can say so. */
export function Automations({
  active = true,
  onStarted,
  onFinished,
}: {
  active?: boolean;
  onStarted?: (id: string, name: string) => void;
  onFinished?: (notice: RunNotice) => void;
}) {
  const [rows, setRows] = useState<AutomationRow[] | null>(null);
  const [draft, setDraft] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const [running, setRunning] = useState<string | null>(null);
  const [results, setResults] = useState<Record<string, string>>({});
  const [editing, setEditing] = useState<{ id: string; text: string; base: string } | null>(null);
  const [asking, setAsking] = useState<string | null>(null);
  const [tiles, setTiles] = useState<SuggestedTile[]>([]);
  const [blueprints, setBlueprints] = useState<Blueprint[]>([]);
  const [adding, setAdding] = useState<string | null>(null);
  const [filling, setFilling] = useState<string | null>(null);
  const [slotValues, setSlotValues] = useState<Record<string, string>>({});
  const [keepRunning, setKeepRunning] = useState<boolean | null>(null);
  const [keepBusy, setKeepBusy] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  /** Row id whose Save, Pause/Resume or Remove is in flight. */
  const [pending, setPending] = useState<string | null>(null);
  const pendingRef = useRef(false);
  const submittingRef = useRef(false);
  const addingRef = useRef(false);
  const runningRef = useRef(false);
  const keepBusyRef = useRef(false);

  function reloadAutomations() {
    setNote(null);
    listAutomations().then(
      (got) => setRows(got),
      (err) => setNote(errorText(err)),
    );
  }

  useEffect(() => {
    if (!active) return;
    let stale = false;
    listAutomations().then(
      (got) => {
        if (stale) return;
        setRows(got);
        // Runs while the tab was away only reached the saved lastReply: drop
        // this page's older replies so the newest run shows.
        setResults({});
      },
      (err) => {
        if (!stale) setNote(errorText(err));
      },
    );
    return () => {
      stale = true;
    };
  }, [active]);

  // Desktop only: a phone or web remote without the command hides the switch.
  useEffect(() => {
    if (!active) return;
    let stale = false;
    getAutomationsService().then(
      (on) => !stale && setKeepRunning(on),
      () => !stale && setKeepRunning(null),
    );
    return () => {
      stale = true;
    };
  }, [active]);

  // The tiles hide jobs already running, so they follow every change to the
  // list. They are extras: a page that can't list them shows none.
  useEffect(() => {
    if (!active || rows === null) return;
    let stale = false;
    listSuggestedAutomations().then(
      (got) => !stale && setTiles(got),
      () => !stale && setTiles([]),
    );
    return () => {
      stale = true;
    };
  }, [active, rows]);

  useEffect(() => {
    if (!active) return;
    let stale = false;
    listAutomationBlueprints().then(
      (got) => !stale && setBlueprints(got),
      () => !stale && setBlueprints([]),
    );
    return () => {
      stale = true;
    };
  }, [active]);

  // A scheduled run the shell fired: show its reply and the row's new count.
  useEffect(() => {
    if (!active) return;
    let stop: (() => void) | undefined;
    let dropped = false;
    void onAutomationRan(({ id, result }) => {
      if (dropped) return;
      setResults((now) => ({ ...now, [id]: resultLine(result) }));
      listAutomations().then(
        (got) => {
          if (!dropped) setRows(got);
        },
        (err) => {
          if (!dropped) setNote(errorText(err));
        },
      );
    }).then(
      (unlisten) => {
        if (dropped) unlisten();
        else stop = unlisten;
      },
      () => {},
    );
    return () => {
      dropped = true;
      stop?.();
    };
  }, [active]);

  /** Throws when the edit wasn't saved; the page's note says so too. */
  async function commitEdit(): Promise<void> {
    const text = editing?.text.trim();
    if (!editing || !text) return;
    if (pendingRef.current) throw new Error(STILL_SAVING);
    pendingRef.current = true;
    setPending(editing.id);
    try {
      setRows(await editAutomation(editing.id, text));
      setEditing(null);
      setNote(null);
    } catch (err) {
      setNote(errorText(err));
      throw err;
    } finally {
      pendingRef.current = false;
      setPending(null);
    }
  }

  function saveEdit(event: FormEvent) {
    event.preventDefault();
    commitEdit().catch(() => {});
  }

  async function act(id: string, step: () => Promise<AutomationRow[]>) {
    if (pending !== null || pendingRef.current) return;
    pendingRef.current = true;
    setPending(id);
    try {
      setRows(await step());
      setNote(null);
    } catch (err) {
      setNote(errorText(err));
    } finally {
      pendingRef.current = false;
      setPending(null);
    }
  }

  /** Throws when the automation wasn't added; the page's note says so too. */
  async function commitNew(): Promise<void> {
    const text = draft.trim();
    if (!text) return;
    if (submittingRef.current) throw new Error(STILL_SAVING);
    submittingRef.current = true;
    setSubmitting(true);
    try {
      setRows(await addAutomation(text));
      setDraft("");
      setNote(null);
    } catch (err) {
      setNote(errorText(err));
      throw err;
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  }

  function add(event: FormEvent) {
    event.preventDefault();
    commitNew().catch(() => {});
  }

  // An edit whose automation is gone has no form on screen, so nothing to save.
  const editedRow =
    editing && hasUnsavedText(editing.text, editing.base) ? rows?.find((row) => row.id === editing.id) : undefined;
  const unsaved = [
    ...(editedRow ? [`Automation ${editedRow.name}`] : []),
    ...(hasUnsavedText(draft) ? ["New automation"] : []),
  ];
  useDirtySource("automations", unsaved.length > 0 ? unsaved.join(", ") : null, {
    save: async () => {
      if (editedRow) await commitEdit();
      await commitNew();
    },
    discard: () => {
      setEditing(null);
      setDraft("");
    },
  });

  async function addTile(seed: string) {
    if (addingRef.current) return;
    addingRef.current = true;
    setAdding(seed);
    try {
      setRows(await addSuggestedAutomation(seed));
      setNote(null);
    } catch (err) {
      setNote(errorText(err));
    } finally {
      addingRef.current = false;
      setAdding(null);
    }
  }

  function openBlueprint(tile: Blueprint) {
    const next: Record<string, string> = {};
    for (const slot of tile.slots) next[slot.key] = slot.placeholder;
    setSlotValues(next);
    setFilling(tile.id);
    setNote(null);
  }

  async function saveBlueprint(tile: Blueprint) {
    if (addingRef.current) return;
    addingRef.current = true;
    setAdding(tile.id);
    try {
      const values: Record<string, string> = {};
      for (const slot of tile.slots) values[slot.key] = slotValues[slot.key] ?? "";
      const seed = fillBlueprint(tile, values);
      setRows(await addAutomation(seed));
      setFilling(null);
      setSlotValues({});
      setNote(null);
    } catch (err) {
      setNote(errorText(err));
    } finally {
      addingRef.current = false;
      setAdding(null);
    }
  }

  async function run(id: string) {
    if (runningRef.current) return;
    runningRef.current = true;
    const name = rows?.find((row) => row.id === id)?.name ?? "Automation";
    setRunning(id);
    onStarted?.(id, name);
    try {
      const result = await runAutomation(id);
      setResults((now) => ({ ...now, [id]: resultLine(result) }));
      onFinished?.({ id, name, ok: !result.error, text: resultLine(result) });
    } catch (err) {
      const text = errorText(err);
      setResults((now) => ({ ...now, [id]: text }));
      onFinished?.({ id, name, ok: false, text });
      runningRef.current = false;
      setRunning(null);
      return;
    }
    // A failed refresh keeps the run's reply and doesn't report the run again.
    try {
      setRows(await listAutomations());
    } catch (err) {
      setNote(errorText(err));
    } finally {
      runningRef.current = false;
      setRunning(null);
    }
  }

  async function flipKeepRunning(next: boolean) {
    if (keepBusyRef.current) return;
    keepBusyRef.current = true;
    setKeepBusy(true);
    try {
      setKeepRunning(await setAutomationsService(next));
      setNote(null);
    } catch (err) {
      setNote(errorText(err));
    } finally {
      keepBusyRef.current = false;
      setKeepBusy(false);
    }
  }

  const activeCount = rows?.filter((r) => r.enabled).length ?? 0;

  return (
    <PageShell className="automations" aria-label="Automations">
      <PageHead title="Automations">
        {PRODUCT_NAME} runs these on schedule while it is open or in the tray. A run never waits for
        your OK: risky steps are backed up first where they can be.
      </PageHead>
      <div className="auto-composer">
        <form className="add" onSubmit={add}>
          <input
            aria-label="New automation"
            placeholder="every weekday at 9am summarize my inbox"
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
          />
          <button type="submit" className="cta" disabled={submitting || !draft.trim()}>
            {submitting ? "Adding…" : "Add"}
          </button>
        </form>
      </div>
      {keepRunning !== null && (
        <div className="keep-running auto-service" role="group" aria-label={KEEP_RUNNING}>
          <Toggle
            checked={keepRunning}
            disabled={keepBusy}
            onChange={(next) => void flipKeepRunning(next)}
          >
            {KEEP_RUNNING}
          </Toggle>
          <p className="note">{KEEP_RUNNING_HELP}</p>
        </div>
      )}
      {note && (
        <p className="error" role="alert">
          {note}
        </p>
      )}
      <section className="auto-section" aria-label="Scheduled">
        <div className="auto-section-head">
          <h3>Scheduled</h3>
          {rows !== null && (
            <span className="auto-section-meta">
              {activeCount} active · {rows.length} total
            </span>
          )}
        </div>
        {rows === null && !note && (
          <div className="auto-skel-grid" aria-busy="true">
            <div className="card automation">
              <p className="empty">Loading automations…</p>
              <div className="auto-skel" aria-hidden="true" />
              <div className="auto-skel auto-skel--short" aria-hidden="true" />
            </div>
          </div>
        )}
        {rows === null && note && (
          <button type="button" className="quiet" onClick={reloadAutomations}>
            Try again
          </button>
        )}
        {rows?.length === 0 && (
          <div className="wb-empty-state">
            <p className="empty">{AUTOMATIONS_EMPTY}</p>
          </div>
        )}
        <ul className="rows">
          {rows?.map((row) => {
            const check = checkLine(row);
            const wait = waitLine(row);
            const life = lifecycleLine(row);
            const asks = instructionsLine(row);
            // This visit's run reply, else the newest run's reply the shell kept.
            const reply = results[row.id] ?? row.lastReply ?? null;
            const savedReply = results[row.id] === undefined && reply !== null;
            const isRunning = running === row.id;
            const pillClass = isRunning
              ? " auto-pill--running"
              : row.enabled
                ? " auto-pill--active"
                : "";
            const pillLabel = isRunning ? "Running" : row.enabled ? "Active" : "Paused";
            return (
              <li
                key={row.id || row.name}
                className={`card automation${row.enabled ? "" : " auto-card--paused"}`}
                aria-label={row.name}
                data-home-tab="automations"
                data-home-anchor={row.id}
              >
                <div className="auto-card-head">
                  <div className="card-title">{row.name}</div>
                  <span className={`auto-pill${pillClass}`}>
                    <span className="auto-dot" aria-hidden="true" />
                    {pillLabel}
                  </span>
                </div>
                <div className="card-status">{row.summary}</div>
                {asks && <AutomationInstructions id={row.id || row.name} text={asks} />}
                {check && <div className="card-check">{check}</div>}
                {wait && <div className="card-check">{wait}</div>}
                {life && <div className="card-status">{life}</div>}
                {row.health && <div className="card-health">{row.health}</div>}
                {reply && (
                  <div className="auto-last" role="group" aria-label={savedReply ? "Last run" : "Run reply"}>
                    {savedReply && <div className="auto-last-label">Last run</div>}
                    <pre className="card-detail">{reply}</pre>
                  </div>
                )}
                {editing?.id === row.id && (
                  <form
                    className="add"
                    onSubmit={saveEdit}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        e.stopPropagation();
                        setEditing(null);
                      }
                    }}
                  >
                    <input
                      aria-label={`Edit ${row.name}`}
                      value={editing.text}
                      onChange={(e) => setEditing({ ...editing, text: e.target.value })}
                    />
                    <button
                      type="submit"
                      className="primary"
                      disabled={pending !== null || !editing.text.trim()}
                    >
                      {pending === row.id ? "Saving…" : "Save"}
                    </button>
                    <button type="button" className="quiet" onClick={() => setEditing(null)}>
                      Cancel
                    </button>
                  </form>
                )}
                {asking === row.id ? (
                  <ConfirmRow
                    question={`Remove ${row.name}?`}
                    detail="It won't run again."
                    action="Remove"
                    busy={pending !== null}
                    onConfirm={() => {
                      setAsking(null);
                      void act(row.id, () => removeAutomation(row.id));
                    }}
                    onCancel={() => setAsking(null)}
                  />
                ) : (
                  <div className="card-buttons">
                    <button
                      type="button"
                      disabled={running !== null}
                      onClick={() => void run(row.id)}
                    >
                      {isRunning ? "Running…" : "Run now"}
                    </button>
                    <button
                      type="button"
                      className="quiet"
                      disabled={pending !== null}
                      onClick={() => void act(row.id, () => setAutomationEnabled(row.id, !row.enabled))}
                    >
                      {row.enabled ? "Pause" : "Resume"}
                    </button>
                    {row.describe !== null && (
                      <button
                        type="button"
                        className="quiet"
                        disabled={pending !== null || editing?.id === row.id}
                        onClick={() => setEditing({ id: row.id, text: row.describe ?? "", base: row.describe ?? "" })}
                      >
                        Edit
                      </button>
                    )}
                    <button
                      type="button"
                      className="quiet auto-remove-btn"
                      disabled={pending !== null}
                      onClick={() => setAsking(row.id)}
                    >
                      Remove…
                    </button>
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      </section>
      <Routines active={active} />
      {blueprints.length > 0 && (
        <section className="blueprints auto-section" aria-label="Blueprints">
          <div className="auto-section-head">
            <h3>Blueprints</h3>
            <span className="auto-section-meta">{blueprints.length} starters</span>
          </div>
          <p className="note">{BLUEPRINTS_NOTE}</p>
          <ul className="rows">
            {blueprints.map((tile) => (
              <li key={tile.id || tile.title} className="card automation blueprint" aria-label={tile.title}>
                <div className="auto-card-head">
                  <div className="card-title">{tile.title}</div>
                  <span className="auto-pill">
                    <span className="auto-dot" aria-hidden="true" />
                    Starter
                  </span>
                </div>
                <div className="card-status">{tile.body}</div>
                {filling === tile.id ? (
                  <form
                    className="blueprint-fill"
                    onSubmit={(event) => {
                      event.preventDefault();
                      void saveBlueprint(tile);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        e.stopPropagation();
                        setFilling(null);
                        setSlotValues({});
                      }
                    }}
                  >
                    {tile.slots.map((slot) => (
                      <label key={slot.key || slot.label} className="blueprint-slot">
                        <span>{slot.label}</span>
                        <input
                          aria-label={`${tile.title} ${slot.label}`}
                          value={slotValues[slot.key] ?? ""}
                          placeholder={slot.placeholder || (slot.pathShell ? "Full folder path" : "")}
                          onChange={(e) =>
                            setSlotValues((now) => ({ ...now, [slot.key]: e.target.value }))
                          }
                        />
                      </label>
                    ))}
                    <div className="card-buttons">
                      <button type="submit" className="primary" disabled={adding !== null}>
                        {adding === tile.id ? "Saving…" : "Save"}
                      </button>
                      <button
                        type="button"
                        className="quiet"
                        disabled={adding !== null}
                        onClick={() => {
                          setFilling(null);
                          setSlotValues({});
                        }}
                      >
                        Cancel
                      </button>
                    </div>
                  </form>
                ) : (
                  <div className="card-buttons">
                    <button
                      type="button"
                      className="quiet"
                      disabled={adding !== null}
                      onClick={() => openBlueprint(tile)}
                    >
                      Use
                    </button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        </section>
      )}
      {tiles.length > 0 && (
        <section className="suggested auto-section" aria-label="Suggested">
          <div className="auto-section-head">
            <h3>Suggested</h3>
            <span className="auto-section-meta">{tiles.length} ideas</span>
          </div>
          <p className="note">{SUGGESTED_NOTE}</p>
          <ul className="rows">
            {tiles.map((tile) => (
              <li key={tile.seed || tile.title} className="card automation" aria-label={tile.title}>
                <div className="card-title">{tile.title}</div>
                <div className="card-status">{tile.body}</div>
                <div className="card-buttons">
                  <button
                    type="button"
                    disabled={adding !== null}
                    onClick={() => void addTile(tile.seed)}
                  >
                    {adding === tile.seed ? "Adding…" : "Add"}
                  </button>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}
    </PageShell>
  );
}
