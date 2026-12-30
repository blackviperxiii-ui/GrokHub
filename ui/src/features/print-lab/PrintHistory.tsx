import { useId, useState } from "react";
import { Eye } from "lucide-react";
import { errorText } from "../../errorText";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { duration } from "./duration";
import {
  cloneSlice,
  countPrint,
  OUTCOMES,
  ratePrint,
  type ClonedSlice,
  type FilamentUse,
  type JobEnd,
  type Outcome,
  type PastPrint,
  type PrintHistoryView,
  type Spool,
} from "./ledgerApi";
import type { Load } from "./useLoad";

const ENDS: Record<JobEnd, string> = {
  running: "Printing",
  finished: "Finished",
  stopped: "Stopped",
  failed: "Failed",
  unfinished: "Didn’t finish",
};

export function spoolName(spool: Spool): string {
  return [spool.vendor, spool.name || spool.material].filter(Boolean).join(" ");
}

function usedText(use: FilamentUse): string {
  const material = use.material ?? "Unknown material";
  if (use.grams === null) return `${material}, weight not known`;
  const grams = Math.round(use.grams * 10) / 10;
  return `${material}, ${use.from === "slicer" ? "" : "about "}${grams} g`;
}

/** One filament of a print, and which spool it came off. */
function UseRow({ job, use, spools, busy, onCount }: {
  job: PastPrint;
  use: FilamentUse;
  spools: Spool[];
  busy: boolean;
  onCount: (spool: string | null) => void;
}) {
  const saved = use.taken?.spool ?? (use.byHand ? "none" : "");
  const [picked, setPicked] = useState<string | null>(null);
  const value = picked ?? saved;
  const gone = use.taken !== null && !spools.some((s) => s.id === use.taken?.spool);
  return (
    <li className="ledger-use">
      <span className="ledger-title">
        {use.color && <span className="ledger-swatch" aria-hidden="true" style={{ background: use.color }} />}
        {job.end === "running" ? (use.material ?? "Unknown material") : usedText(use)}
      </span>
      {job.end !== "running" && use.grams !== null && (
        <span className="ledger-pick">
          <select
            aria-label={`Spool used for ${use.material ?? "filament"} ${use.tool + 1} in ${job.name}`}
            disabled={busy}
            value={value}
            onChange={(event) => setPicked(event.target.value)}
          >
            {saved === "" && <option value="" disabled>Not counted yet</option>}
            {gone && <option value={use.taken?.spool}>A removed spool</option>}
            <option value="none">Don’t count it</option>
            {spools.map((s) => (
              <option key={s.id} value={s.id}>{spoolName(s)} {s.color} ({Math.round(s.grams)} g left)</option>
            ))}
          </select>
          {value !== saved && (
            <button
              type="button"
              className="quiet"
              disabled={busy}
              aria-label={`Apply the spool for ${use.material ?? "filament"} ${use.tool + 1} in ${job.name}`}
              onClick={() => onCount(value === "none" ? null : value)}
            >
              Apply
            </button>
          )}
          {value === saved && use.taken?.grams === 0 && use.grams > 0 && (
            <span className="ledger-muted">Nothing came off: this spool was weighed after the print, or was empty.</span>
          )}
        </span>
      )}
    </li>
  );
}

/** What Vision Guard saw on a print, until the person answers. One press
 * clears it. */
function VisionSeen({ id, job, busy, onClear }: { id: string; job: PastPrint; busy: boolean; onClear: () => void }) {
  const seen = OUTCOMES.find((o) => o.id === job.rating?.outcome)?.label ?? "a problem";
  return (
    <div className="ledger-vision">
      <span className="ledger-badge" data-source="vision">
        <Eye size={12} aria-hidden="true" />
        Vision Guard
      </span>
      <span id={id} className="ledger-muted">
        Saw {seen.toLowerCase()} on camera.
        {job.end === "running" ? " Say how it went once the print ends." : " Press it to agree, or pick what happened."}
      </span>
      <button type="button" className="quiet" disabled={busy}
        aria-label={`Clear what Vision Guard saw on ${job.name}`} onClick={onClear}>
        Clear
      </button>
    </div>
  );
}

/** Asks once a print ended. The answer stays where it was asked, and a second
 * press takes it back. What Vision Guard saw shows as the answer with its
 * badge: pressing it agrees, another one replaces it, and Clear removes it. */
function Rating({ job, busy, onRate }: { job: PastPrint; busy: boolean; onRate: (outcome: Outcome | null) => void }) {
  const visionId = useId();
  const said = job.rating?.outcome ?? null;
  const byVision = said !== null && job.rating?.source === "vision";
  const running = job.end === "running";
  if (running && !byVision) return null;
  const seen = byVision && <VisionSeen id={visionId} job={job} busy={busy} onClear={() => onRate(null)} />;
  if (running) {
    return <div className="ledger-rating" role="group" aria-label={`What Vision Guard saw on ${job.name}`}>{seen}</div>;
  }
  return (
    <div className="ledger-rating" role="group" aria-label={`How did ${job.name} turn out?`}>
      {seen}
      <span className="ledger-muted">How did this print turn out?</span>
      <div className="ledger-chips">
        {OUTCOMES.map(({ id, label }) => (
          <button key={id} type="button" className="quiet" aria-pressed={said === id} disabled={busy}
            data-source={byVision && said === id ? "vision" : undefined}
            aria-describedby={byVision && said === id ? visionId : undefined}
            onClick={() => onRate(said === id && !byVision ? null : id)}>
            {label}
          </button>
        ))}
      </div>
      {said !== null && said !== "great" && job.spent.length > 0 && (
        <span className="ledger-muted">The next Auto-Tune for this filament on this printer allows for it.</span>
      )}
    </div>
  );
}

function PrintRow({ job, spools, busy, onCount, onRate, onClone }: {
  job: PastPrint;
  /** This printer's spools first. */
  spools: Spool[];
  busy: boolean;
  onCount: (tool: number, spool: string | null) => void;
  onRate: (outcome: Outcome | null) => void;
  onClone: () => void;
}) {
  const when = new Date(job.started * 1000);
  return (
    <li className="ledger-card" aria-label={job.name}>
      <div className="ledger-row">
        <strong>{job.name}</strong>
        <span className="ledger-badge" data-end={job.end}>{ENDS[job.end]}</span>
        <span className="ledger-muted">
          <time dateTime={when.toISOString()}>{when.toLocaleString()}</time>
          {job.printSecs !== null && job.printSecs > 0 && ` · ${duration(job.printSecs)}`}
        </span>
      </div>
      {job.cause && <p>{job.cause}</p>}
      {job.end === "unfinished" && !job.cause && <p>This printer doesn’t say why a print ended early.</p>}
      {job.end !== "running" && job.spent.length === 0 && (
        <p className="ledger-muted">The printer didn’t say how much filament this used.</p>
      )}
      {job.spent.length > 0 && (
        <ul className="ledger-uses">
          {job.spent.map((use) => (
            <UseRow key={use.tool} job={job} use={use} spools={spools} busy={busy} onCount={(spool) => onCount(use.tool, spool)} />
          ))}
        </ul>
      )}
      <Rating job={job} busy={busy} onRate={onRate} />
      {job.end === "finished" && job.fileKept && (
        <div>
          <button type="button" className="quiet" disabled={busy} aria-label={`Clone the slice of ${job.name}`} onClick={onClone}>
            Clone Known-Good Slice
          </button>
        </div>
      )}
    </li>
  );
}

/** One printer's past prints: how each ended, and which spool it came off. */
export function PrintHistory({ printer, printers, state, spools, onPrinter, onReload, onJobs, onOpenClone }: {
  printer: string;
  printers: string[];
  state: Load<PrintHistoryView>;
  spools: Spool[];
  onPrinter: (name: string) => void;
  onReload: () => void;
  /** The printer's prints after one was counted differently. */
  onJobs: (jobs: PastPrint[]) => void;
  onOpenClone: (name: string) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [cloned, setCloned] = useState<ClonedSlice | null>(null);

  async function run(action: () => Promise<void>) {
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  const same = (name: string) => name.toLowerCase() === printer.toLowerCase();
  const ordered = [...spools.filter((s) => same(s.printer)), ...spools.filter((s) => !same(s.printer))];
  const view = state.kind === "ready" ? state.value : null;
  const noFiles = view !== null && view.error === null
    && view.jobs.some((j) => j.end === "finished") && !view.jobs.some((j) => j.fileKept);

  return (
    <section className="ledger-section" aria-label="Print history">
      <div className="ledger-head">
        <h3>Print history</h3>
        {printers.length > 0 && (
          <label className="ledger-row">
            <span>Printer</span>
            <select value={printer} disabled={busy} onChange={(event) => {
              setError(null);
              setCloned(null);
              onPrinter(event.target.value);
            }}>
              {printers.map((name) => <option key={name}>{name}</option>)}
            </select>
          </label>
        )}
      </div>
      {printers.length === 0 && <p className="ledger-empty">Add a printer in Printers &amp; CFS to see its past prints.</p>}
      {printer !== "" && state.kind === "loading" && <p className="ledger-loading" role="status">Reading {printer}…</p>}
      {state.kind === "failed" && (
        <ErrorCard message={`Couldn't load the print history: ${state.text}`} label="Error loading the print history" onRetry={onReload} />
      )}
      {error && <p role="alert">{error}</p>}
      {cloned && (
        <div className="ledger-notice" role="status">
          <p>Saved an exact copy of the file as {cloned.path}</p>
          {cloned.presets.process && (
            <p className="ledger-muted">
              Sliced with {[cloned.presets.printer, cloned.presets.process, ...cloned.presets.filaments].filter(Boolean).join(" · ")}
            </p>
          )}
          <p className="ledger-muted">Open it in the Slicer to look it over and send it to a printer.</p>
          <div className="ledger-row">
            <button type="button" onClick={() => onOpenClone(cloned.name)}>Open in Slicer</button>
            <button type="button" className="quiet" onClick={() => setCloned(null)}>Dismiss</button>
          </div>
        </div>
      )}
      {view && (
        <>
          {view.error && (
            <div role="alert" className="ledger-row">
              <p>{printer} wasn’t read, so new prints aren’t counted yet: {view.error}</p>
              <button type="button" className="quiet" onClick={onReload}>Try again</button>
            </div>
          )}
          {view.totals && (
            <p className="ledger-summary-bar">
              {view.totals.jobs} prints, {duration(view.totals.printSecs)} and {Math.round(view.totals.filamentMm / 1000)} m
              of filament in all.
            </p>
          )}
          {noFiles && (
            <p className="ledger-muted">
              Clone Known-Good Slice needs a printer that shares its files, such as one with Moonraker, and the file still on it.
            </p>
          )}
          {view.jobs.length === 0 && !view.error && <p className="ledger-empty">No prints yet.</p>}
          {view.jobs.length > 0 && (
            <ul className="ledger-jobs">
              {view.jobs.map((job) => (
                <PrintRow
                  key={job.key}
                  job={job}
                  spools={ordered}
                  busy={busy}
                  onCount={(tool, spool) => void run(async () => onJobs(await countPrint(printer, job.key, tool, spool)))}
                  onRate={(outcome) => void run(async () => onJobs(await ratePrint(printer, job.key, outcome)))}
                  onClone={() => void run(async () => setCloned(await cloneSlice(printer, job.key)))}
                />
              ))}
            </ul>
          )}
        </>
      )}
    </section>
  );
}
