import { useEffect, useState } from "react";
import type { SavedFile } from "../../api";
import { copyText } from "../clipboard/copyText";
import { inShell } from "../../transport";
import { documentIsVisible } from "../poll/startPoll";
import { formatRate, formatTtft } from "./api";
import {
  HISTORY_POLL_MS,
  compare,
  exportLocal,
  getLocalHistory,
  latestSource,
  loadBaseline,
  median,
  pinBaseline,
  revealExport,
  runsOf,
  saveBaseline,
  sourceLabel,
  type Baseline,
  type Delta,
  type ExportKind,
  type History,
  type ModelRuns,
  type Run,
  type RunSource,
} from "./history";
import "./local-metrics.css";

const WIDTH = 120;
const HEIGHT = 28;
const SHOWN_MODELS = 6;

function sparkline(values: number[]): string {
  const lo = Math.min(...values);
  const span = Math.max(...values) - lo;
  const y = (v: number) => (span === 0 ? HEIGHT / 2 : HEIGHT - 2 - ((v - lo) / span) * (HEIGHT - 4));
  if (values.length === 1) return `M0 ${y(values[0]).toFixed(1)}L${WIDTH} ${y(values[0]).toFixed(1)}`;
  return values
    .map((v, i) => `${i ? "L" : "M"}${((i / (values.length - 1)) * WIDTH).toFixed(1)} ${y(v).toFixed(1)}`)
    .join("");
}

function plural(n: number, source: RunSource): string {
  if (n !== 1) return `${n} ${sourceLabel(source)}`;
  return source === "chat" ? "1 chat reply" : "1 speed test";
}

function ModelRow({ entry }: { entry: ModelRuns }) {
  const source = latestSource(entry.runs);
  const runs = runsOf(entry.runs, source);
  const values = runs.map((r) => r.decodeTps);
  const latest = values[values.length - 1] ?? null;
  const label = `${entry.model}: ${plural(runs.length, source)}, latest ${formatRate(latest)}`;
  return (
    <li className="local-history-row">
      <span className="local-history-name" title={entry.model}>
        {entry.model}
      </span>
      <svg className="local-history-spark" viewBox={`0 0 ${WIDTH} ${HEIGHT}`} preserveAspectRatio="none" role="img" aria-label={label}>
        <path className="local-metrics-line local-metrics-line--vram" d={sparkline(values)} vectorEffect="non-scaling-stroke" />
      </svg>
      <span className="local-history-value" title={`Median of the last ${plural(runs.length, source)}`}>
        {formatRate(latest)}
        <span className="local-metrics-phase"> · median {formatRate(median(values))}</span>
      </span>
    </li>
  );
}

function DeltaRow({
  label,
  delta,
  format,
  lowerIsBetter = false,
}: {
  label: string;
  delta: Delta;
  format: (v: number | null) => string;
  lowerIsBetter?: boolean;
}) {
  if (delta.before === null && delta.after === null) return null;
  const pct = delta.pct === null ? null : Math.round(delta.pct);
  const tone = pct === null || pct === 0 ? "" : (pct < 0) === lowerIsBetter ? " local-history-better" : " local-history-worse";
  return (
    <div className="local-metrics-stat">
      <dt>{label}</dt>
      <dd>
        {format(delta.before)} → {format(delta.after)}
        {pct !== null && (
          <span className={`local-history-delta${tone}`}>
            {" "}
            {pct > 0 ? "+" : ""}
            {pct}%
          </span>
        )}
      </dd>
    </div>
  );
}

const SOURCES: RunSource[] = ["chat", "speedTest"];

function ABHelper({ models }: { models: ModelRuns[] }) {
  const [base, setBase] = useState<Baseline | null>(loadBaseline);
  const [picked, setPicked] = useState<{ model: string; source: RunSource } | null>(null);
  const entry = models.find((m) => m.model === (base?.model ?? picked?.model)) ?? (base ? null : models[0]);
  const runs: Run[] = entry?.runs ?? [];
  const sources = SOURCES.filter((s) => runs.some((r) => r.source === s));
  const source = picked && entry?.model === picked.model && sources.includes(picked.source) ? picked.source : latestSource(runs);

  function set(next: Baseline | null) {
    saveBaseline(next);
    setBase(next);
  }

  if (base) {
    const result = compare(base, runs);
    return (
      <div className="local-history-ab" role="group" aria-label="A/B comparison">
        <div className="local-metrics-head">
          <span>A/B comparison: {base.model}</span>
          <button type="button" className="quiet" onClick={() => set(null)}>
            Clear baseline
          </button>
        </div>
        {result.count === 0 ? (
          <p className="note">
            Baseline saved from {plural(base.runs.length, base.source)} (A). Change a setting, then run{" "}
            {base.source === "chat" ? "a few chat replies" : "the speed test again"} for B.
          </p>
        ) : (
          <>
            <p className="note">
              A: {plural(base.runs.length, base.source)}
              {result.backendBefore ? ` on ${result.backendBefore}` : ""}. B: {plural(result.count, base.source)}
              {result.backendAfter ? ` on ${result.backendAfter}` : ""}. Medians shown.
            </p>
            <dl className="local-metrics-stats local-history-deltas">
              <DeltaRow label="Decode" delta={result.decode} format={formatRate} />
              <DeltaRow label="Prefill" delta={result.prefill} format={formatRate} />
              <DeltaRow label="TTFT" delta={result.ttft} format={formatTtft} lowerIsBetter />
            </dl>
          </>
        )}
      </div>
    );
  }

  if (!entry) return null;
  return (
    <div className="local-history-ab" role="group" aria-label="A/B comparison">
      <p className="note">A/B comparison: save the current runs as baseline A before you change a setting.</p>
      <div className="local-running-actions">
        {models.length > 1 && (
          <select
            aria-label="Comparison model"
            value={entry.model}
            onChange={(e) => {
              const next = models.find((m) => m.model === e.target.value);
              if (next) setPicked({ model: next.model, source: latestSource(next.runs) });
            }}
          >
            {models.map((m) => (
              <option key={m.model} value={m.model}>
                {m.model}
              </option>
            ))}
          </select>
        )}
        {sources.length > 1 && (
          <select
            aria-label="Comparison runs"
            value={source}
            onChange={(e) => setPicked({ model: entry.model, source: e.target.value as RunSource })}
          >
            {sources.map((s) => (
              <option key={s} value={s}>
                {sourceLabel(s)}
              </option>
            ))}
          </select>
        )}
        <button type="button" className="quiet" onClick={() => set(pinBaseline(entry.model, source, runs))}>
          Save baseline A
        </button>
      </div>
    </div>
  );
}

function Saved({ saved }: { saved: SavedFile }) {
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  async function act(step: () => Promise<void>) {
    setError(null);
    setCopied(false);
    try {
      await step();
    } catch (err) {
      setError(message(err));
    }
  }
  async function copy() {
    if (!(await copyText(saved.path))) throw new Error("Couldn't copy the path.");
    setCopied(true);
  }
  return (
    <div className="local-history-saved" role="status" aria-label={saved.line}>
      <p className="note" title={saved.path}>
        {saved.line}
      </p>
      <div className="local-running-actions">
        <button type="button" className="quiet" onClick={() => void act(() => revealExport(saved.token))}>
          {saved.revealLabel}
        </button>
        <button type="button" className="quiet" onClick={() => void act(copy)}>
          {copied ? "Copied" : "Copy path"}
        </button>
      </div>
      {error && (
        <p className="note" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** Speed history per model, an A/B comparison, and the local exports. */
export function LocalHistoryPanel() {
  const [history, setHistory] = useState<History | null>(null);
  const [busy, setBusy] = useState<ExportKind | null>(null);
  const [saved, setSaved] = useState<SavedFile | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!inShell()) return;
    let stopped = false;
    let timer: number | undefined;
    const read = async () => {
      if (documentIsVisible()) {
        const next = await getLocalHistory();
        if (stopped) return;
        if (next) setHistory(next);
      }
      timer = window.setTimeout(() => void read(), HISTORY_POLL_MS);
    };
    void read();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, []);

  if (!history) return null;

  async function run(kind: ExportKind) {
    setBusy(kind);
    setSaved(null);
    setError(null);
    try {
      setSaved(await exportLocal(kind));
    } catch (err) {
      setError(message(err));
    } finally {
      setBusy(null);
    }
  }

  const models = history.models.filter((m) => m.runs.length > 0);
  return (
    <section className="local-metrics local-history" aria-label="Local model history and exports">
      <div className="local-metrics-head">
        <span>Speed history</span>
        <span className="local-metrics-phase">Last {history.perSource} runs per model</span>
      </div>
      {models.length === 0 ? (
        <p className="note">Chat with the local model or run the speed test to start a history.</p>
      ) : (
        <ul className="local-history-list">
          {models.slice(0, SHOWN_MODELS).map((m) => (
            <ModelRow key={m.model} entry={m} />
          ))}
        </ul>
      )}
      <ABHelper models={models} />
      <div className="local-running-actions">
        <button
          type="button"
          className="quiet"
          title="Launch settings, Local Doctor, the last server log and versions. Keys are removed."
          disabled={busy !== null}
          onClick={() => void run("zip")}
        >
          {busy === "zip" ? "Exporting…" : "Export diagnostics (.zip)"}
        </button>
        <button
          type="button"
          className="quiet"
          title="Saved benchmarks and speed history"
          disabled={busy !== null || !history.exportable}
          onClick={() => void run("csv")}
        >
          {busy === "csv" ? "Exporting…" : "Export benchmarks (.csv)"}
        </button>
      </div>
      {error && (
        <p className="note" role="alert">
          {error}
        </p>
      )}
      {saved && <Saved key={saved.token} saved={saved} />}
    </section>
  );
}
