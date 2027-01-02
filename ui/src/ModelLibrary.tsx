import { useEffect, useRef, useState } from "react";
import {
  cancelModelDownloads,
  downloadHfGguf,
  downloadModels,
  getModelLibrary,
  listHfGgufFiles,
  onHfDownloadEvent,
  onModelLibraryEvent,
  removeLibraryModel,
  removeRetiredModel,
  searchHfGguf,
  setLocalCoding,
  type HfGgufFile,
  type HfGgufHit,
  type LibraryRow,
  type LibraryStatus,
  type LibraryView,
  type LocalBucket,
} from "./api";
import { errorText } from "./errorText";
import { useRovingTabs } from "./features/roving-tabs/useRovingTabs";
import { DownloadCancelBar } from "./Progress";
import { PRODUCT_NAME } from "./brand";
import { Toggle } from "./Toggle";
import { ConfirmRow } from "./ui";

export const HF_NOTE = `Find more models that run on this PC. Each one comes as quantized files (GGUF): smaller files use less memory and lose a little quality. ${PRODUCT_NAME} picks which model to use, so a download joins Auto.`;
export const HF_NO_FILES = `No model files here that ${PRODUCT_NAME} can run.`;
export const hfNoHits = (query: string) => `No models found for "${query}". Try another name.`;

/** The coding switch's key among the busy rows. */
const CODING_SWITCH = "coding-switch";
const CODING_HINT = "Code tasks switch to it while Dynamic is on. Works offline.";

function bucketLabel(bucket: LocalBucket): string {
  switch (bucket) {
    case "fast":
      return "Fast";
    case "ok":
      return "OK";
    case "slow":
      return "Slow";
    case "tooSlow":
      return "Too slow";
    case "wontFit":
      return "Won't fit";
    default: {
      const _exhaustive: never = bucket;
      return _exhaustive;
    }
  }
}

/** Extract a human-readable size token (e.g. `"4.7 GB"`) from a catalog row summary line. */
function rowSizeLabel(line: string): string | null {
  const m = line.match(/\b(\d+(?:\.\d+)?\s*(?:GB|MB))\b/i);
  return m?.[1] ?? null;
}

function removeRowQuestion(row: LibraryRow): string {
  const size = rowSizeLabel(row.line);
  return [
    `Remove ${row.name}?`,
    size && `${size}.`,
    row.state === "inUse" && "It's in use, so it stops first and Local AI goes back to Auto.",
    "You can download it again.",
  ]
    .filter(Boolean)
    .join(" ");
}

/** Strip raw scanner `"Blocked:"` prefixes so users only see friendly copy. */
function cleanErrorText(msg: string): string {
  const trimmed = msg.trim().replace(/^Blocked:\s*/i, "");
  if (!trimmed) return "This model file failed the safety check.";
  return trimmed[0] >= "a" && trimmed[0] <= "z"
    ? trimmed[0].toUpperCase() + trimmed.slice(1)
    : trimmed;
}

/** Summary sentence from a lineup `line` (how many / already done). */
export function lineupSummary(line: string): string {
  const done = "This PC has its best lineup.";
  if (line.startsWith(done)) return done;
  // "Downloads 1 model (Z-Image Turbo), 6.2 GB." / "Downloads 3 models (...), 14.6 GB in all."
  const downloads = line.match(/^(Downloads \d+ models?(?: \([^)]*\))?, .+? GB(?: in all)?\.)/);
  if (downloads?.[1]) return downloads[1];
  // Legacy size labels can include a decimal ("14.6 GB"), so stop at "GB." / "GB in all."
  const m = line.match(/^(\d+ models?, .+? GB(?: in all)?\.)/);
  return m?.[1] ?? line;
}

/** Model name from a role line like "Everyday: Gemma 4 E4B (downloaded)". */
export function lineupRoleName(role: string): string {
  const body = role.replace(/^[^:]+:\s*/, "");
  return body.replace(/\s*\([^)]*\)\s*$/, "").trim();
}

/** One role per line; prefer structured `roles`, else split the run-on line. */
export function lineupRoleLines(offer: { line: string; roles?: string[] }): string[] {
  if (offer.roles && offer.roles.length > 0) return offer.roles;
  const summary = lineupSummary(offer.line);
  const rest = offer.line.startsWith(summary)
    ? offer.line.slice(summary.length).trim()
    : offer.line;
  if (!rest) return [];
  return rest
    .split(" · ")
    .map((part) => part.replace(/\.\.$/, ".").trim())
    .filter(Boolean);
}

/** A model to show, from a Pulse card's Open in Settings. A new `n` shows
 * it again. */
export interface LibraryFocus {
  id: string;
  n: number;
}

/** Download models: every catalog model by tab, with the best lineup for this PC.
 * `focus` opens the tab holding that model and marks its row; nothing
 * downloads until its Download button is pressed. `onChanged` runs after
 * models on disk changed. */
export function ModelLibrary({ focus, onChanged }: { focus?: LibraryFocus; onChanged?: () => void } = {}) {
  const [view, setView] = useState<LibraryView | null>(null);
  const [status, setStatus] = useState<LibraryStatus | null>(null);
  const [tab, setTab] = useState("Chat");
  const [error, setError] = useState<string | null>(null);
  /** The focus last applied, and whether this app's list has that model. */
  const [shown, setShown] = useState<{ id: string; n: number; found: boolean } | null>(null);
  const focusedRow = useRef<HTMLLIElement>(null);
  /** The focus `n` the row was already scrolled to and focused for. */
  const movedFor = useRef<number | null>(null);
  const [hfQuery, setHfQuery] = useState("");
  /** The last finished search; null until one finishes. */
  const [hfResults, setHfResults] = useState<{ query: string; hits: HfGgufHit[] } | null>(null);
  const [hfRepo, setHfRepo] = useState<string | null>(null);
  const [hfFiles, setHfFiles] = useState<HfGgufFile[]>([]);
  const [hfNote, setHfNote] = useState<string | null>(null);
  const [hfError, setHfError] = useState<string | null>(null);
  const [hfBusy, setHfBusy] = useState(false);
  const [hfFetching, setHfFetching] = useState(false);
  const [showAll, setShowAll] = useState(false);
  /** Optimistic: Download lineup clicked before the worker status arrives. */
  const [lineupBusy, setLineupBusy] = useState(false);
  const [lineupStarted, setLineupStarted] = useState(false);
  const [canceling, setCanceling] = useState(false);
  const [cancelError, setCancelError] = useState<{ place: string; message: string } | null>(null);
  const [confirmRemove, setConfirmRemove] = useState<{
    kind: "row" | "retired";
    id: string;
    question: string;
  } | null>(null);
  const [busyIds, setBusyIds] = useState<string[]>([]);
  const busyIdsRef = useRef(new Set<string>());
  const { onKeyDown: onTabListKeyDown } = useRovingTabs({
    onMove: (index) => {
      const label = view?.tabs[index]?.label;
      if (label) setTab(label);
    },
  });

  // Applied once the rows are in, so the right tab can be picked.
  if (view && focus && focus.n !== shown?.n) {
    const home = view.tabs.find((t) => t.rows.some((r) => r.id === focus.id));
    setShown({ id: focus.id, n: focus.n, found: Boolean(home) });
    if (home) setTab(home.label);
  }
  // Opened without a card (the palette, a menu pick): no row is marked.
  if (!focus && shown) setShown(null);

  useEffect(() => {
    // Once per card: effects run again each time a hidden page is shown,
    // and coming back to Settings mustn't jump to the row again.
    if (!shown?.found || movedFor.current === shown.n) return;
    const n = shown.n;
    // A frame later: Settings scrolls a newly opened section to the top in
    // its own effect, which runs after this one.
    const frame = requestAnimationFrame(() => {
      movedFor.current = n;
      const row = focusedRow.current;
      row?.scrollIntoView?.({ block: "center" });
      // Download or Resume when the row offers it; never Remove, which one
      // stray Enter would run. Otherwise the row itself.
      const target = row?.querySelector<HTMLElement>("[data-fetch]") ?? row;
      target?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [shown]);

  const seqRef = useRef(0);
  const show = (next: LibraryView) => {
    setView(next);
    setStatus(next.status);
    if (!next.status.running && !next.status.job) {
      setLineupBusy(false);
      setLineupStarted(false);
      setCancelError(null);
    }
  };
  const run = async (act: () => Promise<LibraryView>): Promise<boolean> => {
    const seq = ++seqRef.current;
    setError(null);
    try {
      const next = await act();
      if (seq === seqRef.current) show(next);
      return true;
    } catch (err) {
      if (seq === seqRef.current) {
        setError(errorText(err));
        setLineupBusy(false);
        setLineupStarted(false);
      }
      return false;
    }
  };
  const runRow = async (id: string, act: () => Promise<LibraryView>): Promise<boolean> => {
    if (busyIdsRef.current.has(id)) return false;
    busyIdsRef.current.add(id);
    setBusyIds((prev) => (prev.includes(id) ? prev : [...prev, id]));
    try {
      return await run(act);
    } finally {
      busyIdsRef.current.delete(id);
      setBusyIds((prev) => prev.filter((item) => item !== id));
    }
  };
  const removeRow = async (id: string): Promise<boolean> => {
    const ok = await runRow(id, () => removeLibraryModel(id));
    if (ok) onChanged?.();
    return ok;
  };
  const startLineup = () => {
    if (!view?.lineup?.ids.length || lineupBusy) return;
    setLineupBusy(true);
    setLineupStarted(true);
    setError(null);
    setCancelError(null);
    void run(() => downloadModels(view.lineup!.ids));
  };
  const cancelDownloads = (place: string) => {
    if (canceling) return;
    setCanceling(true);
    setCancelError(null);
    void Promise.resolve(cancelModelDownloads())
      .catch((err: unknown) => {
        setCancelError({ place, message: errorText(err) });
      })
      .finally(() => {
        setCanceling(false);
      });
  };

  const reload = () => {
    const seq = ++seqRef.current;
    setError(null);
    void getModelLibrary().then(
      (next) => {
        if (seq === seqRef.current) show(next);
      },
      (err: unknown) => {
        if (seq === seqRef.current) setError(errorText(err));
      },
    );
  };

  const changedRef = useRef(onChanged);
  useEffect(() => {
    changedRef.current = onChanged;
  }, [onChanged]);

  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    const initSeq = ++seqRef.current;
    getModelLibrary().then(
      (next) => {
        if (!dropped && initSeq === seqRef.current) show(next);
      },
      (err: unknown) => {
        if (!dropped && initSeq === seqRef.current) setError(errorText(err));
      },
    );
    void onModelLibraryEvent((next) => {
      if (dropped) return;
      setStatus(next);
      if (!next.running && !next.job) {
        setLineupBusy(false);
        setLineupStarted(false);
        setCancelError(null);
      }
      // The worker stopped: rows changed on disk, so read them again.
      if (!next.running) {
        changedRef.current?.();
        const seq = ++seqRef.current;
        getModelLibrary().then(
          (fresh) => {
            if (!dropped && seq === seqRef.current) show(fresh);
          },
          () => undefined,
        );
      }
    }).then(
      (un) => {
        if (dropped) un();
        else stop = un;
      },
      () => undefined,
    );
    return () => {
      dropped = true;
      stop?.();
    };
  }, []);

  if (!view || !status) {
    return (
      <div className="local-library" aria-label="Download models">
        <h3>Download models</h3>
        <p className="note">{error ?? "Checking which models fit this PC…"}</p>
        {error && (
          <div className="card-buttons">
            <button type="button" className="quiet" onClick={reload}>
              Try again
            </button>
          </div>
        )}
      </div>
    );
  }
  const open = view.tabs.find((t) => t.label === tab) ?? view.tabs[0];
  const isTooSlowHidden = (row: LibraryRow) =>
    row.bucket === "tooSlow" &&
    !row.needsEngine &&
    row.state !== "downloading" &&
    row.state !== "inUse" &&
    row.state !== "downloaded" &&
    !(shown?.found === true && shown.id === row.id);
  const hiddenTooSlowCount = open.rows.filter(isTooSlowHidden).length;
  const visibleRows = showAll ? open.rows : open.rows.filter((row) => !isTooSlowHidden(row));
  const rowShowsActiveJob = Boolean(
    status.job &&
      visibleRows.some((row) => row.state === "downloading" && row.id === status.job?.id),
  );
  const lineup = view.lineup;
  const jobActive = Boolean(status.job) || lineupBusy;
  /** Where the one progress bar and Cancel go while a download runs: the
   * active row when this tab shows it, else the lineup card, else a queue
   * card of its own, so Cancel is always on the page. */
  const hfJobHere = hfFetching && status.job?.id.startsWith("hf:") === true;
  const barPlace: "row" | "lineup" | "queue" | "hf" | null = !jobActive
    ? null
    : hfJobHere
      ? "hf"
      : rowShowsActiveJob
      ? "row"
        : lineup
          ? "lineup"
          : "queue";
  const progressLine = status.job
    ? status.job.line.replace(/^Downloading\s+/i, "Downloading ")
    : "Starting lineup download…";
  const queueBar = (place: string, label: string, className?: string) => (
    <>
      <DownloadCancelBar
        line={progressLine}
        pct={status.job?.pct ?? 0}
        label={label}
        className={className}
        onCancel={() => cancelDownloads(place)}
        cancelLabel={canceling ? "Canceling…" : "Cancel"}
      />
      {status.job && (
        <p className="note">
          {status.queued > 0 ? `${status.queued} more after this one.` : "Last one in the queue."}
        </p>
      )}
      {cancelError?.place === place && (
        <p className="note error" role="status">
          {cleanErrorText(cancelError.message)}
        </p>
      )}
    </>
  );

  const action = (row: LibraryRow) => {
    const failed = status.errors[row.id];
    const rowBusy = busyIds.includes(row.id);
    if (row.state === "notSafe" || failed?.notSafe) {
      if (failed?.alternative) {
        const alt = failed.alternative;
        return (
          <button
            type="button"
            className="quiet"
            data-fetch
            disabled={rowBusy}
            onClick={() => void runRow(row.id, () => downloadModels([alt.id]))}
          >
            Switch to {alt.name}
          </button>
        );
      }
      return null;
    }
    const remove = () =>
      confirmRemove?.kind === "row" && confirmRemove.id === row.id ? (
        <ConfirmRow
          question={confirmRemove.question}
          action="Remove"
          busy={rowBusy}
          onConfirm={() => {
            void removeRow(row.id).then((ok) => {
              if (ok) setConfirmRemove(null);
            });
          }}
          onCancel={() => setConfirmRemove(null)}
        />
      ) : (
        <button
          type="button"
          className="quiet"
          disabled={rowBusy}
          onClick={() =>
            setConfirmRemove({
              kind: "row",
              id: row.id,
              question: removeRowQuestion(row),
            })
          }
        >
          Remove {row.name}
        </button>
      );
    switch (row.state) {
      case "download":
      case "resume": {
        const fetchButton = (
          <button
            type="button"
            className="quiet"
            data-fetch
            disabled={rowBusy}
            onClick={() => void runRow(row.id, () => downloadModels([row.id]))}
          >
            {row.state === "resume" ? `Resume ${row.name}` : `Download ${row.name}`}
          </button>
        );
        if (!row.needsEngine) return fetchButton;
        if (confirmRemove?.kind === "row" && confirmRemove.id === row.id) return remove();
        return (
          <div className="card-buttons">
            {fetchButton}
            {remove()}
          </div>
        );
      }
      case "downloaded":
        return remove();
      case "downloading":
        return barPlace === "row" && status.job?.id === row.id
          ? queueBar(row.id, `${row.name} download progress`, "local-draft-progress")
          : null;
      case "queued":
        return <p className="note">Queued.</p>;
      case "inUse":
        return (
          <>
            <p className="note">In use.</p>
            {remove()}
          </>
        );
      case "wontRun":
        return null;
    }
  };

  const hfQueryText = hfQuery.trim();
  const searchHf = async () => {
    if (!hfQueryText || hfBusy) return;
    setHfBusy(true);
    setHfResults(null);
    setHfError(null);
    setHfNote(null);
    setHfRepo(null);
    setHfFiles([]);
    try {
      setHfResults({ query: hfQueryText, hits: await searchHfGguf(hfQueryText) });
    } catch (err) {
      setHfError(errorText(err));
    } finally {
      setHfBusy(false);
    }
  };

  const openHfRepo = async (repo: string) => {
    setHfBusy(true);
    setHfError(null);
    setHfNote(null);
    setHfRepo(repo);
    try {
      setHfFiles(await listHfGgufFiles(repo));
    } catch (err) {
      setHfError(errorText(err));
      setHfFiles([]);
    } finally {
      setHfBusy(false);
    }
  };

  // One call fetches a whole split quant and publishes its parts together.
  const downloadHf = async (repo: string, paths: string[]) => {
    const [first] = paths;
    if (!first) return;
    setHfBusy(true);
    setHfFetching(true);
    setHfError(null);
    setHfNote("Starting download…");
    let live = true;
    const unlisten = await onHfDownloadEvent((line) => {
      if (live) setHfNote(line);
    }).catch(() => undefined);
    try {
      const said = await downloadHfGguf(repo, first);
      live = false;
      setHfNote(said);
      reload();
    } catch (err) {
      live = false;
      setHfNote(null);
      setHfError(errorText(err));
    } finally {
      unlisten?.();
      setHfFetching(false);
      setHfBusy(false);
    }
  };

  // The coding slot draws its own row, with its size, fit and button.
  const roles = lineup
    ? lineupRoleLines(lineup).filter((role) => !role.startsWith("Coding:"))
    : [];
  const coding = view.coding;
  const codingRow = coding?.on ? coding.row : null;
  const codingAction = (row: LibraryRow) => {
    const busy = busyIds.includes(row.id);
    if (row.state === "downloaded") {
      return (
        <button
          type="button"
          className="quiet"
          aria-label={`Remove ${row.name} from the coding slot`}
          disabled={busy}
          onClick={() => void removeRow(row.id)}
        >
          Remove
        </button>
      );
    }
    if (status.job?.id === row.id) return <span className="note">Downloading {status.job.pct}%</span>;
    if (row.state === "queued") return <span className="note">Queued</span>;
    if (row.state === "inUse") return <span className="note">In use</span>;
    if (row.state !== "download" && row.state !== "resume") return null;
    return (
      <button
        type="button"
        className="quiet"
        aria-label={`Download ${row.name} for the coding slot`}
        disabled={busy}
        onClick={() => void runRow(row.id, () => downloadModels([row.id]))}
      >
        {row.state === "resume" ? "Resume" : "Download"}
      </button>
    );
  };
  const lineupDone = Boolean(lineup && lineup.ids.length === 0);
  /** The lineup was started here and its queue still runs. */
  const lineupRunning = jobActive && (lineupBusy || lineupStarted);
  const lineupDownloading = barPlace === "lineup" || lineupRunning;
  const allRows = view.tabs.flatMap((t) => t.rows);
  const roleLabel = (role: string): { text: string; className: string; retryId?: string } => {
    const name = lineupRoleName(role);
    const row = allRows.find((r) => r.name === name);
    const failed = row ? status.errors[row.id] : undefined;
    if (failed) {
      if (failed.notSafe) {
        return {
          text: `${role.split(" (")[0]} (not safe, skipped)`,
          className: "lineup-role-needed",
        };
      }
      return {
        text: `${role.split(" (")[0]} (failed: ${cleanErrorText(failed.message)})`,
        className: "lineup-role-needed",
        retryId: row?.id,
      };
    }
    if (row?.state === "downloading" && status.job) {
      return {
        text: `${role.split(":")[0]}: ${name} (downloading ${status.job.pct}%)`,
        className: "lineup-role-busy",
      };
    }
    if (row?.state === "queued") {
      return {
        text: `${role.split(":")[0]}: ${name} (queued)`,
        className: "lineup-role-busy",
      };
    }
    const downloaded =
      role.includes("(downloaded)") || row?.state === "downloaded" || row?.state === "inUse" || row?.needsEngine;
    return {
      text: role,
      className: downloaded ? "lineup-role-downloaded" : "lineup-role-needed",
    };
  };

  return (
    <div className="local-library" aria-label="Download models">
      <h3>Download models</h3>
      {shown && !shown.found && <p className="note">That model isn't in this app's model list.</p>}
      {lineup && (
        <section className="local-library-lineup" aria-label="Best lineup for this PC">
          <h4>Best lineup for this PC</h4>
          <p className="note">{lineupSummary(lineup.line)}</p>
          {lineup.reason && <p className="note">{lineup.reason}</p>}
          {(roles.length > 0 || codingRow) && (
            <ul className="local-library-lineup-roles" aria-label="Lineup roles">
              {roles.map((role) => {
                const shownRole = roleLabel(role);
                return (
                  <li key={role} className={shownRole.className}>
                    {shownRole.text}
                    {shownRole.retryId && (
                      <>
                        {" "}
                        <button
                          type="button"
                          className="quiet"
                          onClick={() => void run(() => downloadModels([shownRole.retryId!]))}
                        >
                          Retry
                        </button>
                      </>
                    )}
                  </li>
                );
              })}
              {codingRow && (
                <li
                  className={`local-library-coding ${
                    codingRow.state === "downloaded" || codingRow.state === "inUse"
                      ? "lineup-role-downloaded"
                      : "lineup-role-needed"
                  }`}
                >
                  <span className="local-library-coding-name">Coding: {codingRow.name}</span>
                  {coding?.size && <span className="note">{coding.size}</span>}
                  {codingRow.bucket && (
                    <span className={`badge local-bucket-${codingRow.bucket}`}>
                      {bucketLabel(codingRow.bucket)}
                    </span>
                  )}
                  {codingAction(codingRow)}
                  {status.errors[codingRow.id] && (
                    <span className="note error" role="status">
                      {cleanErrorText(status.errors[codingRow.id].message)}
                    </span>
                  )}
                </li>
              )}
            </ul>
          )}
          {coding && (
            <div className="local-library-coding-switch">
              <Toggle
                checked={coding.on}
                disabled={busyIds.includes(CODING_SWITCH)}
                describedBy="local-coding-hint"
                onChange={(on) => void runRow(CODING_SWITCH, () => setLocalCoding(on))}
              >
                Include a dedicated local coding model
              </Toggle>
              <p className="note" id="local-coding-hint">
                {coding.note ?? CODING_HINT}
              </p>
            </div>
          )}
          <div className="local-library-lineup-actions">
            {barPlace === "lineup" ? (
              queueBar("lineup", "Lineup download progress")
            ) : lineupRunning ? (
              <button type="button" className="quiet" disabled>
                Downloading lineup…
              </button>
            ) : lineup.ids.length > 0 ? (
              <button type="button" onClick={startLineup}>
                Download lineup
              </button>
            ) : (
              <button type="button" className="quiet" disabled>
                Lineup up to date
              </button>
            )}
          </div>
          {lineupDone && !lineupDownloading && view.everything && (
            <div className="local-library-lineup-next" aria-label="Next after lineup">
              <div className="local-library-lineup-actions">
                <button
                  type="button"
                  className="quiet"
                  disabled={Boolean(view.everything.blocked) || view.everything.ids.length === 0}
                  title={view.everything.blocked ?? undefined}
                  onClick={() => void run(() => downloadModels(view.everything?.ids ?? []))}
                >
                  Download everything that fits ({view.everything.line})
                </button>
                {view.everything.freeDisk && (
                  <p className="note">{view.everything.freeDisk}</p>
                )}
              </div>
              {view.everything.blocked && (
                <p className="note" role="status">
                  {view.everything.blocked}
                </p>
              )}
              {status.message && (
                <p className="note" role="status">
                  {status.message}
                </p>
              )}
            </div>
          )}
        </section>
      )}
      {barPlace === "queue" && (
        <section className="local-library-lineup" aria-label="Download queue">
          <h4>Downloading</h4>
          <div className="local-library-lineup-actions">
            {queueBar("queue", "Download progress")}
          </div>
        </section>
      )}
      <div
        className="local-library-tabs"
        role="tablist"
        aria-label="Model kinds"
        onKeyDown={onTabListKeyDown}
      >
        {view.tabs.map((t) => (
          <button
            key={t.label}
            type="button"
            role="tab"
            tabIndex={t.label === open.label ? 0 : -1}
            aria-selected={t.label === open.label}
            className={t.label === open.label ? "" : "quiet"}
            onClick={(e) => {
              setTab(t.label);
              e.currentTarget.scrollIntoView?.({ block: "nearest", inline: "nearest" });
            }}
          >
            {t.label} ({t.rows.length})
          </button>
        ))}
      </div>
      <ul aria-label={`${open.label} models`}>
        {visibleRows.map((row) => {
          const failed = status.errors[row.id];
          const focused = shown?.found === true && shown.id === row.id;
          return (
            <li
              key={row.id}
              ref={focused ? focusedRow : undefined}
              tabIndex={focused ? -1 : undefined}
              aria-label={row.name}
              aria-current={focused ? "true" : undefined}
              className="local-library-row"
            >
              <p>
                <span className="local-library-job">{row.useCase}</span>
                {row.bucket && (
                  <span className={`badge local-bucket-${row.bucket}`}>{bucketLabel(row.bucket)}</span>
                )}
                {(row.state === "notSafe" || failed?.notSafe) && (
                  <span className="badge warn">Not safe, skipped</span>
                )}
                {row.line}
              </p>
              <p className="note">{row.about}</p>
              {action(row)}
              {failed && (
                <div className="local-library-row-error" role="alert">
                  {failed.notSafe ? (
                    <>
                      <p className="note error">{cleanErrorText(failed.message)}</p>
                      {failed.alternative && (
                        <p className="note">Suggested alternative: {failed.alternative.line}</p>
                      )}
                      {failed.snippet && (
                        <details className="local-library-error-details">
                          <summary>Details</summary>
                          <pre className="local-library-snippet">{failed.snippet}</pre>
                        </details>
                      )}
                    </>
                  ) : (
                    <>
                      <p className="note error">{cleanErrorText(failed.message)}</p>
                      <p className="note">{failed.detail}</p>
                    </>
                  )}
                </div>
              )}
            </li>
          );
        })}
      </ul>
      {hiddenTooSlowCount > 0 && (
        <div className="local-library-show-all">
          <button type="button" className="quiet" onClick={() => setShowAll((v) => !v)}>
            {showAll ? "Hide too-slow models" : "Show all models"}
          </button>
        </div>
      )}
      {open.empty && <p className="note">{open.empty}</p>}
      {(view.notices?.length ?? 0) > 0 && (
        <section className="local-library-notices" aria-label="Recent model changes">
          <ul>
            {view.notices?.map((line) => (
              <li key={line} className="note">
                {line}
              </li>
            ))}
          </ul>
        </section>
      )}
      {view.retired.length > 0 && (
        <section className="local-library-retired" aria-label="Older downloads">
          <h4>Older downloads</h4>
          <p className="note">
            These files came from an older catalog. Each row now downloads a different build, so
            these no longer run.
          </p>
          <ul>
            {view.retired.map((old) => (
              <li key={old.file}>
                <span>
                  {old.file} ({sizeLabel(old.mb)}, was {old.replacedBy})
                </span>
                {confirmRemove?.kind === "retired" && confirmRemove.id === old.file ? (
                  <ConfirmRow
                    question={confirmRemove.question}
                    action="Remove"
                    busy={busyIds.includes(old.file)}
                    onConfirm={() => {
                      void runRow(old.file, () => removeRetiredModel(old.file)).then((ok) => {
                        if (ok) setConfirmRemove(null);
                      });
                    }}
                    onCancel={() => setConfirmRemove(null)}
                  />
                ) : (
                  <button
                    type="button"
                    className="quiet"
                    aria-label={`Remove ${old.file}`}
                    disabled={busyIds.includes(old.file)}
                    onClick={() =>
                      setConfirmRemove({
                        kind: "retired",
                        id: old.file,
                        question: `Remove ${old.file}? ${sizeLabel(old.mb)}.`,
                      })
                    }
                  >
                    Remove
                  </button>
                )}
              </li>
            ))}
          </ul>
        </section>
      )}
      <details className="settings-advanced">
        <summary>Advanced: more models from Hugging Face</summary>
        <div className="hf-browse" aria-label="Search Hugging Face">
          <p className="note">{HF_NOTE}</p>
          <div className="hf-browse-search">
            <input
              type="search"
              aria-label="Search Hugging Face for models"
              placeholder="Search models"
              value={hfQuery}
              onChange={(e) => setHfQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.nativeEvent.isComposing) void searchHf();
              }}
            />
            <button
              type="button"
              className="quiet"
              disabled={hfBusy || !hfQueryText}
              onClick={() => void searchHf()}
            >
              Search
            </button>
          </div>
          {hfResults?.hits.length === 0 && <p className="note">{hfNoHits(hfResults.query)}</p>}
          {hfResults && hfResults.hits.length > 0 && (
            <ul aria-label="Hugging Face results">
              {hfResults.hits.map((hit) => (
                <li key={hit.repo} className="local-library-row">
                  <p>{hit.repo}</p>
                  <p className="note">
                    {hit.downloads.toLocaleString()} downloads
                    {hit.gated ? " · gated" : ""}
                  </p>
                  <button
                    type="button"
                    className="quiet"
                    disabled={hfBusy}
                    onClick={() => void openHfRepo(hit.repo)}
                  >
                    Show files
                  </button>
                </li>
              ))}
            </ul>
          )}
          {hfRepo && (
            <div className="hf-browse-files" aria-label={`Files in ${hfRepo}`}>
              <h4>{hfRepo}</h4>
              {hfFiles.length === 0 ? (
                <p className="note">{hfBusy ? "Reading files…" : HF_NO_FILES}</p>
              ) : (
                <ul>
                  {hfFiles.map((file) => (
                    <li key={file.paths.join("|")} className="local-library-row">
                      <p>
                        {file.label} · {file.size}{" "}
                        <span className={`badge hf-fit-${file.fitKind}`}>{file.fit}</span>
                      </p>
                      <button
                        type="button"
                        className="quiet"
                        aria-label={`Download ${file.label}`}
                        disabled={hfBusy || file.fitKind === "no"}
                        onClick={() => void downloadHf(hfRepo, file.paths)}
                      >
                        Download
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}
          {barPlace === "hf" ? (
            queueBar("hf", "Hugging Face download progress")
          ) : (hfError || hfNote) && (
            <p className={hfError ? "note error" : "note"} role="status">
              {hfError ? cleanErrorText(hfError) : hfNote}
            </p>
          )}
        </div>
      </details>
      {status.message && !(lineupDone && view.everything) && (
        <p className="note" role="status">
          {status.message}
        </p>
      )}
      {error && (
        <p className="note error" role="status">
          {cleanErrorText(error)}
        </p>
      )}
    </div>
  );
}

function sizeLabel(mb: number): string {
  return mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${mb} MB`;
}
