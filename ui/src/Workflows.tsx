import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  exportWorkflow,
  getWorkflowLibrary,
  importWorkflow,
  previewWorkflowImport,
  resetWorkflow,
  saveWorkflow,
  type WorkflowDef,
  type WorkflowDefStep,
  type WorkflowGate,
  type WorkflowImportPreview,
  type WorkflowLibrary,
  type WorkflowLibraryRow,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import { errorText } from "./errorText";
import { ErrorCard } from "./features/page-boundary/ErrorCard";
import { ConfirmRow, StatusLine, useNote } from "./ui";
import "./features/workboard/Workboard.css";

export const WORKFLOWS_NOTE =
  "Workflows put checked steps on a Workboard card: a step is done only when its check passes. Build your own, edit a copy of a built-in one, or share one as a file.";
export const WORKFLOW_EDITOR_NOTE =
  `Saved in ${PRODUCT_NAME}'s workflows folder. Write {name} for a value you fill in when the workflow goes on a card. A command that deletes, sends, pays, touches sign-ins or can't be undone must be risky, and a risky one runs on its rail or is refused.`;

const SOURCE_LABEL: Record<WorkflowLibraryRow["source"], string> = {
  shipped: "Built in",
  edited: "Edited",
  yours: "Yours",
};

const SOURCE_PILL: Record<WorkflowLibraryRow["source"], string> = {
  shipped: "wb-pill",
  edited: "wb-pill wb-pill--warn",
  yours: "wb-pill wb-pill--accent",
};

type GateKind = WorkflowGate["kind"];

const KIND_LABEL: Record<GateKind, string> = {
  command: "Command passes",
  file_exists: "File exists",
  ci_green: "CI is green",
  screenshot_diff: "Screenshot matches",
  reviewer: "Second model reviews",
  human: "You say OK",
};

const KINDS = Object.keys(KIND_LABEL) as GateKind[];

function blankGate(kind: GateKind): WorkflowGate {
  switch (kind) {
    case "command":
      return { kind, run: "", expect: "", risky: false, stays_up_s: 0 };
    case "file_exists":
      return { kind, path: "" };
    case "ci_green":
      return { kind, target: "" };
    case "screenshot_diff":
      return { kind, shot: "", reference: "", max_diff_pct: 2 };
    case "reviewer":
      return { kind, ask: "", model: "" };
    case "human":
      return { kind, ask: "" };
  }
}

/** A step in the editor: `kept` holds what was typed under each other Check
 * kind, so switching back brings it back. It never leaves the editor. */
type DraftStep = WorkflowDefStep & { kept?: Partial<Record<GateKind, WorkflowGate>> };
type DraftDef = Omit<WorkflowDef, "step"> & { step: DraftStep[] };

function plain(def: DraftDef): WorkflowDef {
  return { ...def, step: def.step.map(({ name, done_when, gate }) => ({ name, done_when, gate })) };
}

function blankStep(): DraftStep {
  return { name: "", done_when: "", gate: blankGate("human") };
}

function blankWorkflow(): DraftDef {
  return {
    id: "",
    name: "",
    summary: "",
    retry: { max: 3, backoff_s: 30 },
    vars: [],
    step: [blankStep()],
  };
}

const ID_MAX = 48;

/** A new workflow's id from its name: lowercase words joined by -, with -2,
 * -3 added when the id is taken. */
export function newWorkflowId(name: string, taken: ReadonlySet<string>): string {
  if (!name.trim()) return "";
  const slug = (text: string, max: number) =>
    text
      .normalize("NFKD")
      .replace(/[\u0300-\u036f]/g, "")
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .slice(0, max)
      .replace(/^-+|-+$/g, "") || "workflow";
  const base = slug(name, ID_MAX);
  if (!taken.has(base)) return base;
  for (let n = 2; ; n++) {
    const tail = `-${n}`;
    const id = `${slug(base, ID_MAX - tail.length)}${tail}`;
    if (!taken.has(id)) return id;
  }
}

function move<T>(list: T[], from: number, to: number): T[] {
  const next = [...list];
  const [item] = next.splice(from, 1);
  next.splice(to, 0, item);
  return next;
}

function Field(props: { label: string; value: string; onChange?: (v: string) => void; disabled?: boolean }) {
  return (
    <label className="field">
      <span>{props.label}</span>
      <input
        type="text"
        value={props.value}
        disabled={props.disabled}
        onChange={(e) => props.onChange?.(e.target.value)}
      />
    </label>
  );
}

function ClampedNumberInput({
  value,
  min,
  max,
  onChange,
}: {
  value: number;
  min: number;
  max: number;
  onChange: (n: number) => void;
}) {
  const [raw, setRaw] = useState<string | null>(null);
  return (
    <input
      type="number"
      min={min}
      max={max}
      value={raw ?? String(value)}
      onChange={(e) => {
        const next = e.target.value;
        if (next.trim() === "") {
          setRaw("");
          return;
        }
        const parsed = Number.parseInt(next, 10);
        if (!Number.isFinite(parsed)) return;
        setRaw(null);
        onChange(Math.min(max, Math.max(min, parsed)));
      }}
      onBlur={() => setRaw(null)}
    />
  );
}

/** The fields one gate kind takes. */
function GateFields({ gate, onChange }: { gate: WorkflowGate; onChange: (g: WorkflowGate) => void }) {
  switch (gate.kind) {
    case "command":
      return (
        <>
          <Field label="Command" value={gate.run} onChange={(run) => onChange({ ...gate, run })} />
          <Field
            label="Output must match pattern (optional)"
            value={gate.expect ?? ""}
            onChange={(expect) => onChange({ ...gate, expect })}
          />
          <label className="field">
            <span>Still running after (seconds, 0 to wait for it to finish)</span>
            <ClampedNumberInput
              min={0}
              max={600}
              value={gate.stays_up_s ?? 0}
              onChange={(stays_up_s) => onChange({ ...gate, stays_up_s })}
            />
          </label>
          <label className="check">
            <input
              type="checkbox"
              checked={gate.risky ?? false}
              onChange={(e) => onChange({ ...gate, risky: e.target.checked })}
            />
            Risky: ask me every time before it runs
          </label>
        </>
      );
    case "file_exists":
      return <Field label="File path" value={gate.path} onChange={(path) => onChange({ ...gate, path })} />;
    case "ci_green":
      return (
        <Field
          label="Pull request link or owner/repo#123"
          value={gate.target}
          onChange={(target) => onChange({ ...gate, target })}
        />
      );
    case "screenshot_diff":
      return (
        <>
          <Field label="Screenshot" value={gate.shot} onChange={(shot) => onChange({ ...gate, shot })} />
          <Field label="Reference" value={gate.reference} onChange={(reference) => onChange({ ...gate, reference })} />
          <label className="field">
            <span>Most pixels that may differ (%)</span>
            <ClampedNumberInput
              min={0}
              max={100}
              value={gate.max_diff_pct}
              onChange={(max_diff_pct) => onChange({ ...gate, max_diff_pct })}
            />
          </label>
        </>
      );
    case "reviewer":
      return (
        <>
          <Field label="What the reviewer checks" value={gate.ask} onChange={(ask) => onChange({ ...gate, ask })} />
          <Field label="Model (optional)" value={gate.model ?? ""} onChange={(model) => onChange({ ...gate, model })} />
        </>
      );
    case "human":
      return <Field label="What you are asked" value={gate.ask} onChange={(ask) => onChange({ ...gate, ask })} />;
  }
}

function Editor(props: {
  draft: DraftDef;
  /** The id it saves under: a new one's comes from its name. */
  id: string;
  isNew: boolean;
  busy: boolean;
  error: string | null;
  /** Unsaved changes would be lost: ask before dropping them. */
  asking: boolean;
  onChange: (d: DraftDef) => void;
  onSave: () => void;
  onCancel: () => void;
  onDiscard: () => void;
  onKeep: () => void;
}) {
  const { draft, onChange } = props;
  const steps = draft.step;
  const setStep = (i: number, s: DraftStep) => onChange({ ...draft, step: steps.map((x, j) => (j === i ? s : x)) });
  const title = props.isNew ? "New workflow" : `Edit ${draft.name}`;
  const [removed, setRemoved] = useState<{ step: DraftStep; at: number } | null>(null);
  const formRef = useRef<HTMLFormElement>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const askRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    formRef.current?.scrollIntoView?.({ block: "nearest" });
    titleRef.current?.focus();
  }, []);

  useEffect(() => {
    if (!props.asking) return;
    askRef.current?.scrollIntoView?.({ block: "nearest" });
    askRef.current?.querySelector<HTMLButtonElement>("button.quiet")?.focus();
  }, [props.asking]);

  return (
    <form
      ref={formRef}
      className="card workflow-editor"
      aria-label={title}
      onSubmit={(e: FormEvent) => {
        e.preventDefault();
        props.onSave();
      }}
    >
      <h3 ref={titleRef} className="card-title workflow-editor-title" tabIndex={-1}>
        {title}
      </h3>
      <p className="note">{WORKFLOW_EDITOR_NOTE}</p>
      <Field label="Name" value={draft.name} onChange={(name) => onChange({ ...draft, name })} />
      <Field label={props.isNew ? "Id (from the name)" : "Id"} value={props.id} disabled />
      <Field label="Summary" value={draft.summary} onChange={(summary) => onChange({ ...draft, summary })} />
      <label className="field">
        <span>Failed checks before the card is Blocked</span>
        <ClampedNumberInput
          min={1}
          max={10}
          value={draft.retry.max}
          onChange={(max) => onChange({ ...draft, retry: { ...draft.retry, max } })}
        />
      </label>
      <ol className="workflow-steps" aria-label="Steps">
        {steps.map((s, i) => (
          <li key={i} aria-label={`Step ${i + 1}`}>
            <Field label="Step name" value={s.name} onChange={(name) => setStep(i, { ...s, name })} />
            <Field label="Done when" value={s.done_when} onChange={(done_when) => setStep(i, { ...s, done_when })} />
            <label className="field">
              <span>Check</span>
              <select
                value={s.gate.kind}
                onChange={(e) => {
                  const kind = e.target.value as GateKind;
                  const kept = { ...s.kept, [s.gate.kind]: s.gate };
                  setStep(i, { ...s, gate: kept[kind] ?? blankGate(kind), kept });
                }}
              >
                {KINDS.map((k) => (
                  <option key={k} value={k}>
                    {KIND_LABEL[k]}
                  </option>
                ))}
              </select>
            </label>
            <GateFields gate={s.gate} onChange={(gate) => setStep(i, { ...s, gate })} />
            <div className="card-buttons">
              <button
                type="button"
                className="quiet"
                disabled={i === 0}
                onClick={() => onChange({ ...draft, step: move(steps, i, i - 1) })}
              >
                Move up
              </button>
              <button
                type="button"
                className="quiet"
                disabled={i === steps.length - 1}
                onClick={() => onChange({ ...draft, step: move(steps, i, i + 1) })}
              >
                Move down
              </button>
              <button
                type="button"
                className="quiet"
                disabled={steps.length === 1}
                onClick={() => {
                  setRemoved({ step: s, at: i });
                  onChange({ ...draft, step: steps.filter((_, j) => j !== i) });
                }}
              >
                Remove step
              </button>
            </div>
          </li>
        ))}
      </ol>
      {removed && (
        <div className="card-buttons" aria-live="polite">
          <span>Removed step {removed.at + 1}{removed.step.name ? `, ${removed.step.name}` : ""}.</span>
          <button
            type="button"
            className="quiet"
            onClick={() => {
              const at = Math.min(removed.at, steps.length);
              onChange({ ...draft, step: [...steps.slice(0, at), removed.step, ...steps.slice(at)] });
              setRemoved(null);
            }}
          >
            Undo
          </button>
        </div>
      )}
      <button type="button" className="quiet" onClick={() => onChange({ ...draft, step: [...steps, blankStep()] })}>
        Add step
      </button>
      {props.error && <p className="note warn" role="alert">{props.error}</p>}
      {props.asking && (
        <div ref={askRef}>
          <ConfirmRow
            question="Discard changes?"
            detail="Your edits to this workflow haven't been saved."
            action="Discard"
            onConfirm={props.onDiscard}
            onCancel={() => {
              props.onKeep();
              titleRef.current?.focus();
            }}
          />
        </div>
      )}
      <div className="card-buttons">
        <button type="submit" className="wb-primary-btn" disabled={props.busy}>
          Save
        </button>
        <button type="button" className="quiet" onClick={props.onCancel}>
          Cancel
        </button>
      </div>
    </form>
  );
}

function Importer(props: {
  busy: boolean;
  taken: ReadonlySet<string>;
  onImported: (page: WorkflowLibrary, note: string) => void;
}) {
  const [text, setText] = useState("");
  const [preview, setPreview] = useState<WorkflowImportPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  const inFlight = useRef(false);
  const fileSeq = useRef(0);

  // The file is checked as soon as it is pasted or opened, so its commands show without a button.
  useEffect(() => {
    if (!text.trim()) return;
    let live = true;
    const timer = setTimeout(() => {
      previewWorkflowImport(text).then(
        (next) => live && setPreview(next),
        (err) => live && setError(errorText(err, "Couldn't check this file. Please try again.")),
      );
    }, 300);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [text]);

  async function bring(asCopy: boolean) {
    if (!preview || inFlight.current) return;
    inFlight.current = true;
    setImporting(true);
    try {
      const page = await importWorkflow(text, asCopy);
      const name = preview.template.name;
      props.onImported(page, asCopy ? `Imported ${name} as a copy.` : `Imported workflow ${name}.`);
      setText("");
      setPreview(null);
    } catch (err) {
      setError(errorText(err, "Not imported. Please try again."));
    } finally {
      inFlight.current = false;
      setImporting(false);
    }
  }

  const runsCommands = (preview?.commands.length ?? 0) > 0;
  const clash = preview !== null && props.taken.has(preview.template.id);
  return (
    <section className="card workflow-import" aria-label="Import a workflow">
      <div className="card-title">Import a workflow</div>
      <textarea
        aria-label="Shared workflow file"
        className="code"
        rows={6}
        spellCheck={false}
        disabled={importing}
        placeholder="Paste a shared workflow file here"
        value={text}
        onChange={(e) => {
          fileSeq.current += 1;
          setText(e.target.value);
          setPreview(null);
          setError(null);
        }}
      />
      <input
        type="file"
        accept=".toml"
        disabled={importing}
        aria-label="Open a workflow file"
        onChange={(e) => {
          const file = e.target.files?.[0];
          if (!file) return;
          const seq = ++fileSeq.current;
          file.text().then(
            (t) => {
              if (fileSeq.current !== seq) return;
              setText(t);
              setPreview(null);
              setError(null);
            },
            () => {
              if (fileSeq.current === seq) setError("Couldn't read that file. Try opening it again.");
            },
          );
        }}
      />
      {preview && (
        <div aria-label="What it runs">
          <p className="card-detail-line">
            {preview.template.name}: {preview.template.summary} ({preview.template.step.length} steps)
          </p>
          {runsCommands ? (
            <ul className="rows" aria-label="Commands it runs">
              {preview.commands.map((c, i) => (
                <li key={i}>
                  <strong>{c.step}</strong>: <code>{c.run}</code>
                  {c.risky && " (risky: runs on its rail)"}
                </li>
              ))}
            </ul>
          ) : (
            <p className="note">It runs no commands.</p>
          )}
          {clash && (
            <p className="note">
              You already have a workflow with the id {preview.template.id}. Import this one as a copy to keep both.
            </p>
          )}
          <div className="card-buttons">
            <button
              type="button"
              className="wb-primary-btn"
              disabled={props.busy || importing}
              onClick={() => void bring(clash)}
            >
              {clash ? "Import as a copy" : "Import"}
            </button>
          </div>
        </div>
      )}
      {error && <p className="note warn" role="alert">{error}</p>}
    </section>
  );
}

/** Settings → Playbooks → Workflows: the built-in ones with yours on top,
 * a step editor, and sharing as one file. */
export function Workflows() {
  const [page, setPage] = useState<WorkflowLibrary | null>(null);
  const [draft, setDraft] = useState<{ def: DraftDef; isNew: boolean; saved: string; seq: number } | null>(null);
  const [pending, setPending] = useState<{ kind: "close" } | { kind: "open"; def: WorkflowDef } | null>(null);
  const [confirmRemove, setConfirmRemove] = useState<{
    template: WorkflowDef;
    source: "yours" | "edited";
  } | null>(null);
  const [undoRemove, setUndoRemove] = useState<{ template: WorkflowDef; isNew: boolean } | null>(null);
  const seq = useRef(0);
  const [error, setError] = useState<string | null>(null);
  const { note, ok, fail } = useNote();
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const loadSeqRef = useRef(0);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);

  const loadIntoState = (id: number) => {
    void getWorkflowLibrary().then(
      (next) => {
        if (id !== loadSeqRef.current) return;
        setPage(next);
        setLoadError(null);
        setLoading(false);
      },
      (err) => {
        if (id !== loadSeqRef.current) return;
        setLoadError(errorText(err));
        setLoading(false);
      },
    );
  };

  useEffect(() => {
    const id = ++loadSeqRef.current;
    void getWorkflowLibrary().then(
      (next) => {
        if (id !== loadSeqRef.current) return;
        setPage(next);
        setLoadError(null);
        setLoading(false);
      },
      (err) => {
        if (id !== loadSeqRef.current) return;
        setLoadError(errorText(err));
        setLoading(false);
      },
    );
    return () => {
      loadSeqRef.current += 1;
    };
  }, []);

  function retryLoad() {
    const id = ++loadSeqRef.current;
    setLoading(true);
    setLoadError(null);
    loadIntoState(id);
  }

  async function act(run: () => Promise<void>) {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      await run();
    } catch (err) {
      fail(err);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  const dirty = draft !== null && JSON.stringify(plain(draft.def)) !== draft.saved;

  function openDraft(def: DraftDef, isNew: boolean) {
    seq.current += 1;
    setError(null);
    setPending(null);
    setConfirmRemove(null);
    setUndoRemove(null);
    setDraft({ def, isNew, saved: JSON.stringify(plain(def)), seq: seq.current });
  }

  function edit(t: WorkflowDef) {
    if (dirty) setPending({ kind: "open", def: t });
    else openDraft(JSON.parse(JSON.stringify(t)) as WorkflowDef, false);
  }

  function close() {
    if (dirty) setPending({ kind: "close" });
    else discard();
  }

  function discard() {
    const next = pending;
    setPending(null);
    setError(null);
    if (next?.kind === "open") openDraft(JSON.parse(JSON.stringify(next.def)) as WorkflowDef, false);
    else setDraft(null);
  }

  const draftId = draft
    ? draft.isNew
      ? newWorkflowId(draft.def.name, new Set(page?.rows.map((r) => r.template.id)))
      : draft.def.id
    : "";

  async function save() {
    if (!draft || busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      setPage(await saveWorkflow({ ...plain(draft.def), id: draftId }, draft.isNew));
      ok(`Saved workflow ${draft.def.name}.`);
      setUndoRemove(null);
      setDraft(null);
    } catch (err) {
      setError(errorText(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  return (
    <div className="workflows" role="group" aria-label="Workflows">
      <div className="wb-section-head">
        <h2>Workflows</h2>
        {page && <span className="wb-section-meta">{page.rows.length}</span>}
      </div>
      <p className="note">{WORKFLOWS_NOTE}</p>
      <StatusLine note={note} errorRole="alert" />
      {undoRemove && (
        <div className="card-buttons" role="status">
          <span>
            {undoRemove.isNew
              ? `Removed ${undoRemove.template.name}.`
              : `Reset ${undoRemove.template.name}.`}
          </span>
          <button
            type="button"
            className="quiet"
            disabled={busy}
            onClick={() =>
              void act(async () => {
                const { template: restore, isNew } = undoRemove;
                setPage(await saveWorkflow(restore, isNew));
                setUndoRemove(null);
                ok(`Restored ${restore.name}.`);
              })
            }
          >
            Undo
          </button>
        </div>
      )}
      {draft ? (
        <Editor
          key={draft.seq}
          draft={draft.def}
          id={draftId}
          isNew={draft.isNew}
          busy={busy}
          error={error}
          asking={pending !== null}
          onChange={(def) => {
            setPending(null);
            setDraft({ ...draft, def });
          }}
          onSave={() => void save()}
          onCancel={close}
          onDiscard={discard}
          onKeep={() => setPending(null)}
        />
      ) : (
        <div className="card-buttons">
          <button
            type="button"
            className="wb-primary-btn"
            onClick={() => openDraft(blankWorkflow(), true)}
          >
            New workflow
          </button>
        </div>
      )}
      {page?.problems.map((problem) => (
        <p key={problem} className="note warn">
          Skipped {problem}
        </p>
      ))}
      {page === null && loading && (
        <div className="wb-skel-grid" aria-busy="true">
          <span className="sr-only">Loading workflows…</span>
          {[0, 1].map((i) => (
            <div key={i} className="wb-skel-card" aria-hidden="true">
              <div className="wb-skel wb-skel--title" />
              <div className="wb-skel" />
              <div className="wb-skel wb-skel--short" />
            </div>
          ))}
        </div>
      )}
      {page === null && !loading && loadError && (
        <ErrorCard
          message={loadError}
          label="Workflows error"
          retryLabel="Try again"
          onRetry={retryLoad}
        />
      )}
      {page && page.rows.length === 0 && (
        <div className="wb-empty-state">
          <p className="empty">No workflows yet. Select New workflow above or import a shared workflow file below to start.</p>
        </div>
      )}
      {page && page.rows.length > 0 && (
        <ul className="rows" aria-label="All workflows">
          {page.rows.map(({ template: t, source }) => (
            <li key={t.id} className="card" aria-label={t.name}>
              <div className="wb-card-head">
                <div className="card-title">{t.name}</div>
                <span className={SOURCE_PILL[source]}>{SOURCE_LABEL[source]}</span>
              </div>
              <p className="card-detail-line">{t.summary}</p>
              <p className="card-detail-line">
                {t.step.length} steps · Blocked after {t.retry.max} failed checks
              </p>
              <div className="card-buttons">
                <button
                  type="button"
                  className="quiet"
                  disabled={busy}
                  onClick={() => edit(t)}
                >
                  {source === "shipped" ? "View / Edit" : "Edit"}
                </button>
                <button
                  type="button"
                  className="quiet"
                  disabled={busy}
                  onClick={() => void act(async () => ok(`Saved ${await exportWorkflow(t.id)}.`))}
                >
                  Export
                </button>
                {source !== "shipped" && (
                  <button
                    type="button"
                    className="quiet"
                    disabled={busy}
                    onClick={() => setConfirmRemove({ template: t, source })}
                  >
                    {source === "yours" ? "Remove" : "Reset"}
                  </button>
                )}
              </div>
              {confirmRemove?.template.id === t.id && (
                <ConfirmRow
                  question={
                    confirmRemove.source === "yours"
                      ? `Remove ${t.name}?`
                      : `Reset ${t.name} to built-in?`
                  }
                  action={confirmRemove.source === "yours" ? "Remove" : "Reset"}
                  busy={busy}
                  onConfirm={() =>
                    void act(async () => {
                      const snapshot = JSON.parse(JSON.stringify(t)) as WorkflowDef;
                      setPage(await resetWorkflow(t.id));
                      setDraft((cur) => (cur && cur.def.id === t.id ? null : cur));
                      setConfirmRemove(null);
                      setUndoRemove({ template: snapshot, isNew: source === "yours" });
                      ok(
                        source === "yours"
                          ? `Removed ${t.name}.`
                          : `${t.name} is back to the built-in one.`,
                      );
                    })
                  }
                  onCancel={() => setConfirmRemove(null)}
                />
              )}
            </li>
          ))}
        </ul>
      )}
      <Importer
        busy={busy}
        taken={new Set(page?.rows.map((r) => r.template.id))}
        onImported={(next, note) => {
          setPage(next);
          setConfirmRemove(null);
          setUndoRemove(null);
          ok(note);
        }}
      />
    </div>
  );
}
