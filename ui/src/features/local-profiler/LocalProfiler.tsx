import { useEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
import { inShell } from "../../transport";
import { startPoll } from "../poll/startPoll";
import {
  PROGRESS_POLL_MS,
  getProfiler,
  gigabytes,
  rate,
  resetProfiler,
  runProfiler,
  stopProfiler,
  type ProfilerMode,
  type ProfilerPhase,
  type ProfilerView,
  type Progress,
  type SavedPreset,
  type Timing,
} from "./api";
import "./local-profiler.css";

const ACTIONS: { mode: ProfilerMode; label: string; primary?: boolean }[] = [
  { mode: "tune", label: "Tune for this computer", primary: true },
  { mode: "bench", label: "Bench this model" },
  { mode: "compare", label: "Compare backends" },
];

interface Props {
  enabled: boolean;
  /** A new value reads the saved results again. */
  revision?: string;
  onChanged?: () => void;
}

const WIZARD: { phase: ProfilerPhase; label: string }[] = [
  { phase: "detecting", label: "Hardware" },
  { phase: "calibrating", label: "Calibrate" },
  { phase: "timing", label: "Try presets" },
  { phase: "saving", label: "Save" },
];

function hardwareLine(hw: NonNullable<ProfilerView["hardware"]>): string {
  const parts = [hw.device];
  if (hw.vramMb > 0) parts.push(`${gigabytes(hw.vramMb)} VRAM`);
  if (hw.ramMb > 0) parts.push(`${gigabytes(hw.ramMb)} RAM`);
  if (hw.cores > 0) parts.push(`${hw.cores} cores`);
  return parts.join(" · ");
}

function crashLine(count: number): string {
  return count === 1 ? "1 crash in the last 10 min" : `${count} crashes in the last 10 min`;
}

function ProgressBlock({ progress, onStop, stopping }: { progress: Progress; onStop: () => void; stopping: boolean }) {
  const pct = progress.steps > 0 ? Math.round((progress.step / progress.steps) * 100) : 0;
  const at = WIZARD.findIndex((w) => w.phase === progress.phase);
  return (
    <div className="local-profiler-progress">
      {progress.mode === "tune" && (
        <ol className="local-profiler-wizard" aria-label="Tuning steps">
          {WIZARD.map((w, i) => (
            <li
              key={w.phase}
              className={i < at ? "done" : i === at ? "now" : undefined}
              aria-current={i === at ? "step" : undefined}
            >
              {w.label}
            </li>
          ))}
        </ol>
      )}
      <p className="local-profiler-status" role="status">
        {progress.label}
        {progress.steps > 1 ? ` (${progress.step} of ${progress.steps})` : ""}
      </p>
      <div
        className="local-profiler-bar"
        role="progressbar"
        aria-label="Measurement progress"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={pct}
      >
        <span style={{ width: `${pct}%` }} />
      </div>
      <button type="button" className="quiet" disabled={stopping} onClick={onStop}>
        {stopping ? "Stopping…" : "Stop"}
      </button>
    </div>
  );
}

function deviceOn(device: string, backend: string): string {
  return device === backend ? backend : `${device} on ${backend}`;
}

function Saved({ saved, busy, onReset }: { saved: SavedPreset; busy: boolean; onReset: () => void }) {
  const gain = Math.round(saved.gainPct);
  return (
    <div className="local-profiler-saved" role="group" aria-label="Saved preset">
      <div className="local-profiler-row">
        <strong>Using {saved.label}</strong>
        <span className="local-profiler-muted">
          {gain > 0 ? `${gain}% faster replies` : "Nothing beat the default"}
        </span>
      </div>
      <p className="local-profiler-muted">
        {deviceOn(saved.device, saved.backend)} · {rate(saved.decodeTokS)}
      </p>
      {saved.trials.length > 0 && (
        <ul className="local-profiler-list" aria-label="Presets tried">
          {saved.trials.map((t) => (
            <li key={t.preset} className={t.preset === saved.label ? "local-profiler-best" : undefined}>
              <span>
                {t.preset}
                {t.prefillTokS !== null && <span className="local-profiler-sub">Prompt {rate(t.prefillTokS)}</span>}
              </span>
              <span className="local-profiler-num">{t.decodeTokS === null ? "Didn't run" : rate(t.decodeTokS)}</span>
            </li>
          ))}
        </ul>
      )}
      <details className="local-profiler-more">
        <summary>Launch settings</summary>
        <code className="local-profiler-argv">{saved.goldenArgv.join(" ")}</code>
      </details>
      <button type="button" className="quiet" disabled={busy} onClick={onReset}>
        Use default settings
      </button>
    </div>
  );
}

function Comparison({ rows }: { rows: Timing[] }) {
  const top = Math.max(...rows.map((r) => r.decodeTokS), 1e-9);
  return (
    <div className="local-profiler-section" role="group" aria-label="Backend comparison">
      <h4>Backends</h4>
      <ul className="local-profiler-list local-profiler-compare">
        {rows.map((r, i) => (
          <li key={r.backend} className={i === 0 ? "local-profiler-best" : undefined}>
            <span>{r.backend}</span>
            <span className="local-profiler-meter" aria-hidden="true">
              <span style={{ width: `${Math.round((r.decodeTokS / top) * 100)}%` }} />
            </span>
            <span className="local-profiler-num">{rate(r.decodeTokS)}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

export function LocalProfiler({ enabled, revision, onChanged }: Props) {
  const [view, setView] = useState<ProfilerView | null>(null);
  const [pending, setPending] = useState<ProfilerMode | "reset" | null>(null);
  const [stopping, setStopping] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const generation = useRef(0);

  useEffect(() => {
    if (!inShell()) return;
    let live = true;
    const mine = generation.current;
    getProfiler()
      .then((next) => {
        if (live && mine === generation.current) setView(next);
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [enabled, revision]);

  const running = (pending !== null && pending !== "reset") || Boolean(view?.progress);

  useEffect(() => {
    if (!running) return;
    let live = true;
    let busy = false;
    const stop = startPoll(
      () => {
        if (busy) return;
        busy = true;
        const mine = generation.current;
        getProfiler()
          .then((next) => {
            if (live && next && mine === generation.current) {
              setView(next);
              if (!next.progress) setStopping(false);
            }
          })
          .catch(() => undefined)
          .finally(() => {
            busy = false;
          });
      },
      { intervalMs: PROGRESS_POLL_MS },
    );
    return () => {
      live = false;
      stop();
    };
  }, [running]);

  if (!view) return null;

  const act = async (what: ProfilerMode | "reset", job: () => Promise<ProfilerView | null>) => {
    generation.current += 1;
    setPending(what);
    setProblem(null);
    setStopping(false);
    try {
      const next = await job();
      generation.current += 1;
      if (next) setView(next);
    } catch (err) {
      generation.current += 1;
      setProblem(errorText(err, "Couldn't measure the model."));
      const next = await getProfiler().catch(() => null);
      if (next) setView(next);
    } finally {
      setPending(null);
      setStopping(false);
      onChanged?.();
    }
  };

  const stop = () => {
    setStopping(true);
    stopProfiler().catch((err: unknown) => {
      setStopping(false);
      setProblem(errorText(err, "Couldn't stop the measurement."));
    });
  };

  const busy = pending !== null || Boolean(view.progress);
  const progress: Progress | null =
    view.progress ??
    (pending !== null && pending !== "reset"
      ? { mode: pending, phase: "detecting", step: 0, steps: 0, label: "Starting" }
      : null);
  const why = !enabled
    ? "Turn on Use Local AI on this computer to measure the model."
    : !view.model
      ? "Set up a local engine and model to measure it."
      : null;
  const latest = view.history.find((t) => t.model === view.model);

  return (
    <section className="local-profiler" aria-label="Speed and tuning">
      <div className="local-profiler-row">
        <h3>Speed and tuning</h3>
        <span className={view.crashesPer10Min > 0 ? "local-profiler-crashes bad" : "local-profiler-crashes"}>
          {crashLine(view.crashesPer10Min)}
        </span>
      </div>
      {view.hardware && <p className="local-profiler-muted">{hardwareLine(view.hardware)}</p>}
      <p className="local-profiler-muted">
        {why ?? `Measures ${view.model} here and keeps the settings that answer fastest.`}
      </p>
      <div className="local-profiler-actions">
        {ACTIONS.map(({ mode, label, primary }) => {
          const single = mode === "compare" && view.backends.length < 2;
          return (
            <button
              key={mode}
              type="button"
              className={primary ? "primary" : "quiet"}
              disabled={busy || why !== null || single}
              aria-busy={progress?.mode === mode}
              title={single ? "Only one backend runs here." : mode === "compare" ? view.backends.join(", ") : undefined}
              onClick={() => void act(mode, () => runProfiler(mode))}
            >
              {label}
            </button>
          );
        })}
      </div>
      {progress && <ProgressBlock progress={progress} onStop={stop} stopping={stopping} />}
      {problem && (
        <p className="note error" role="status">
          {problem}
        </p>
      )}
      {latest && (!view.saved || (latest.source === "bench" && latest.atMs > view.saved.atMs)) && (
        <p className="local-profiler-latest" role="status">
          Latest: {rate(latest.decodeTokS)} on {latest.backend}
          {latest.prefillTokS ? `, reading prompts at ${rate(latest.prefillTokS)}` : ""}
        </p>
      )}
      {view.saved && (
        <Saved saved={view.saved} busy={busy} onReset={() => void act("reset", resetProfiler)} />
      )}
      {view.comparison.length > 1 && <Comparison rows={view.comparison} />}
      {(view.history.length > 0 || view.calibration.length > 0) && (
        <details className="local-profiler-more">
          <summary>Recent benches and calibration</summary>
          {view.history.length > 0 && (
            <ul className="local-profiler-list" aria-label="Bench history">
              {view.history.map((t, i) => (
                <li key={`${t.atMs}-${i}`}>
                  <span>
                    {t.model} · {t.preset ?? t.backend}
                    <time className="local-profiler-muted" dateTime={new Date(t.atMs).toISOString()}>
                      {new Date(t.atMs).toLocaleString(undefined, { dateStyle: "short", timeStyle: "short" })}
                    </time>
                  </span>
                  <span className="local-profiler-num">{rate(t.decodeTokS)}</span>
                </li>
              ))}
            </ul>
          )}
          {view.calibration.length > 0 && (
            <ul className="local-profiler-list" aria-label="Calibration">
              {view.calibration.map((c) => (
                <li key={c.backend}>
                  <span>
                    Calibrated {deviceOn(c.device, c.backend)}
                  </span>
                  <span className="local-profiler-num">
                    {rate(c.decodeTokS)}
                    {c.scale !== null ? ` · ${Math.round(c.scale * 100)}% of estimate` : ""}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </details>
      )}
    </section>
  );
}
