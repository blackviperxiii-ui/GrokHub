import { useEffect, useEffectEvent, useId, useRef, useState } from "react";
import { errorText } from "../../errorText";
import { PRODUCT_NAME } from "../../brand";
import { DownloadProgress } from "../../Progress";
import { ExternalLink } from "../../ui";
import { usePoll } from "../poll/usePoll";
import { fileSize } from "../print-lab/modelText";
import {
  browseEnginePath,
  cancelEngine,
  installEngine,
  listEngines,
  redetectEngines,
  removeEngine,
  setDefaultEngine,
  setEnginePath,
  type EngineId,
  type EngineJob,
  type SlicerEngine,
} from "./api";
import "./SlicerEngines.css";

export const JOB_POLL_MS = 700;

type Act = (id: EngineId, job: () => Promise<SlicerEngine[]>) => Promise<boolean>;

/** Settings → Your PC → Slicer engines: which slicers Print Lab can use, each
 * a separate program from its own makers, and which one is the default. */
export function SlicerEngines() {
  const [engines, setEngines] = useState<SlicerEngine[] | null>(null);
  const [error, setError] = useState<{ id: EngineId | null; text: string } | null>(null);
  const [looking, setLooking] = useState(false);
  const [busy, setBusy] = useState<EngineId | null>(null);
  // A slow answer never replaces one that was asked for later.
  const asked = useRef(0);
  const shown = useRef(0);
  const checking = useRef(false);

  async function show(job: () => Promise<SlicerEngine[]>) {
    const turn = ++asked.current;
    const next = await job();
    if (turn > shown.current) {
      shown.current = turn;
      setEngines(next);
      if (!checking.current && next.some((e) => e.origin && !e.health && e.job?.state !== "running")) {
        void look(false);
      }
    }
    return turn === shown.current;
  }

  async function look(again: boolean) {
    checking.current = true;
    setLooking(true);
    if (again) setError(null);
    try {
      // The user may have changed something meanwhile; then its list is old.
      if (!(await show(() => redetectEngines(again)))) await show(listEngines);
    } catch (err) {
      setError({ id: null, text: errorText(err) });
    } finally {
      checking.current = false;
      setLooking(false);
    }
  }

  function open() {
    show(listEngines).catch((err: unknown) => setError({ id: null, text: errorText(err) }));
  }

  const act: Act = async (id, job) => {
    setBusy(id);
    setError(null);
    try {
      // A file window can stay open past later answers; then its list is old.
      if (!(await show(job))) await show(listEngines);
      return true;
    } catch (err) {
      setError({ id, text: errorText(err) });
      return false;
    } finally {
      setBusy(null);
    }
  };

  const onOpen = useEffectEvent(open);
  useEffect(() => onOpen(), []);
  const running = engines?.some((e) => e.job?.state === "running") ?? false;
  usePoll(() => void show(listEngines).catch(() => {}), { intervalMs: JOB_POLL_MS, enabled: running });

  if (!engines) {
    return (
      <div className="slicer-engines" role="group" aria-label="Slicer engines">
        <p className="note">{error?.text ?? "Looking for slicers…"}</p>
        {error && (
          <div className="card-buttons">
            <button
              type="button"
              className="quiet"
              onClick={() => {
                setError(null);
                open();
              }}
            >
              Try again
            </button>
          </div>
        )}
      </div>
    );
  }

  return (
    <div className="slicer-engines" role="group" aria-label="Slicer engines">
      <div className="slicer-engines-head">
        <p className="note">
          A slicer turns a 3D model into a file your printer can print. Each one is a separate program, downloaded from
          its own makers. Print Lab slices with the one you make the default. Creality Print, Bambu Studio and OrcaSlicer
          can print with several filaments; PrusaSlicer and CuraEngine take one.
        </p>
        <button type="button" className="quiet" disabled={looking} onClick={() => void look(true)}>
          {looking ? "Looking…" : "Re-detect"}
        </button>
      </div>
      {error?.id === null && (
        <p className="status status--error" role="alert">
          {error.text}
        </p>
      )}
      <div className="settings-cards">
        {engines.map((engine) => (
          <EngineCard
            key={engine.id}
            engine={engine}
            busy={busy === engine.id}
            error={error?.id === engine.id ? error.text : null}
            act={act}
          />
        ))}
      </div>
    </div>
  );
}

const ORIGIN_TEXT = {
  custom: "The path you chose",
  managed: `Installed by ${PRODUCT_NAME}`,
  found: "Found on this computer",
} as const;

function EngineCard({
  engine,
  busy,
  error,
  act,
}: {
  engine: SlicerEngine;
  busy: boolean;
  error: string | null;
  act: Act;
}) {
  const heading = useId();
  const { id, name, origin, health, refusal, job } = engine;
  const running = job?.state === "running" ? job : null;
  const failed = error ?? (job?.state === "failed" ? job.message : null);
  const broken = origin !== null && (refusal !== null || health?.ok === false);
  const version = engine.offeredVersion ? ` ${engine.offeredVersion}` : "";
  const canInstall = engine.canInstall && (!origin || (broken && origin !== "managed"));

  return (
    <section className="slicer-engine" aria-labelledby={heading}>
      <div className="slicer-engine-title">
        <h3 id={heading}>{name}</h3>
        {engine.default && <span className="badge slicer-engine-default">Default</span>}
        <span className={`badge${broken ? " warn" : ""}`}>
          {!origin ? "Not installed" : refusal ? "Can't use" : broken ? "Didn't start" : "Installed"}
        </span>
      </div>

      <dl className="slicer-engine-facts">
        <dt>Version</dt>
        <dd>{origin ? (engine.version ?? "Unknown") : "None"}</dd>
        <dt>Size</dt>
        <dd>{engine.size === null ? (origin ? "Unknown" : "None") : fileSize(engine.size)}</dd>
        <dt>Licence</dt>
        <dd>
          {engine.licence} · <ExternalLink href={engine.sourceUrl}>Source code</ExternalLink>
        </dd>
        {origin && (
          <>
            <dt>{ORIGIN_TEXT[origin]}</dt>
            <dd className="slicer-engine-path">{engine.path}</dd>
          </>
        )}
      </dl>

      {refusal && <p className="note">{refusal}</p>}
      {!refusal && broken && health?.detail && <p className="note">It said: {health.detail}</p>}
      {!origin && !engine.canInstall && (
        <p className="note">Its makers have no download for this computer. You can still choose a copy you have.</p>
      )}
      {running && <JobLine name={name} job={running} />}
      {failed && (
        <p className="status status--error" role="alert">
          {failed}
        </p>
      )}

      <div className="slicer-engine-actions">
        {running?.canCancel && (
          <button type="button" disabled={busy} onClick={() => void act(id, () => cancelEngine(id))}>
            Cancel
          </button>
        )}
        {!running && canInstall && (
          <button
            type="button"
            className="primary"
            aria-label={`Install ${name}`}
            disabled={busy}
            onClick={() => void act(id, () => installEngine(id))}
          >
            Install{version}
          </button>
        )}
        {!running && engine.update && (
          <button
            type="button"
            className="primary"
            aria-label={`Update ${name}`}
            disabled={busy}
            onClick={() => void act(id, () => installEngine(id))}
          >
            Update to{version}
          </button>
        )}
        {!running && origin === "managed" && !engine.offeredVersion && (
          <button
            type="button"
            aria-label={`Update ${name}`}
            disabled={busy}
            onClick={() => void act(id, () => installEngine(id))}
          >
            Update
          </button>
        )}
        {!engine.default && (
          <button
            type="button"
            aria-label={`Use ${name} as default`}
            disabled={busy}
            onClick={() => void act(id, () => setDefaultEngine(id))}
          >
            Use as default
          </button>
        )}
        {!running && origin === "managed" && (
          <button
            type="button"
            className="quiet"
            aria-label={`Remove ${name}`}
            disabled={busy}
            onClick={() => void act(id, () => removeEngine(id))}
          >
            Remove
          </button>
        )}
      </div>

      <CustomPath engine={engine} busy={busy} act={act} />
    </section>
  );
}

const STEP_TEXT = {
  resolving: "Looking up the download…",
  verifying: "Checking the download…",
  unpacking: "Unpacking…",
  checking: "Starting it once to check it…",
  removing: "Removing…",
} as const;

function JobLine({ name, job }: { name: string; job: Extract<EngineJob, { state: "running" }> }) {
  if (job.step !== "downloading") {
    return (
      <p className="note" role="status">
        {STEP_TEXT[job.step]}
      </p>
    );
  }
  if (!job.total) {
    return (
      <p className="note" role="status">
        Downloading…
      </p>
    );
  }
  return (
    <DownloadProgress
      line={`${fileSize(job.done)} of ${fileSize(job.total)}`}
      pct={(job.done / job.total) * 100}
      label={`${name} download`}
    />
  );
}

function CustomPath({ engine, busy, act }: { engine: SlicerEngine; busy: boolean; act: Act }) {
  const { id, name, customPath } = engine;
  const [draft, setDraft] = useState<string | null>(null);
  const value = draft ?? customPath ?? "";

  async function save(job: () => Promise<SlicerEngine[]>) {
    if (await act(id, job)) setDraft(null);
  }

  return (
    <details className="slicer-engine-custom" open={engine.customMissing || undefined}>
      <summary>Use a copy you already have</summary>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          void save(() => setEnginePath(id, value));
        }}
      >
        <input
          type="text"
          aria-label={`Path to ${name}`}
          placeholder="Full path to the program"
          spellCheck={false}
          autoComplete="off"
          value={value}
          onChange={(event) => setDraft(event.target.value)}
        />
        {engine.customMissing && <p className="note">There is no file at this path any more.</p>}
        <div className="slicer-engine-actions">
          <button type="submit" disabled={busy || !value.trim() || value === customPath}>
            Save path
          </button>
          <button type="button" className="quiet" disabled={busy} onClick={() => void save(() => browseEnginePath(id))}>
            Browse…
          </button>
          {customPath && (
            <button
              type="button"
              className="quiet"
              disabled={busy}
              onClick={() => void save(() => setEnginePath(id, ""))}
            >
              Clear path
            </button>
          )}
        </div>
      </form>
    </details>
  );
}
