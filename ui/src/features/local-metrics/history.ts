import type { SavedFile } from "../../api";
import { call } from "../../transport";

export type RunSource = "chat" | "speedTest";

export interface Run {
  seq: number;
  tsMs: number;
  source: RunSource;
  decodeTps: number;
  prefillTps: number | null;
  ttftMs: number | null;
  backend: string | null;
}

export interface ModelRuns {
  model: string;
  runs: Run[];
}

export interface History {
  models: ModelRuns[];
  exportable: boolean;
  perSource: number;
}

export const HISTORY_POLL_MS = 5000;
/** Runs on each side of a comparison. */
export const AB_RUNS = 5;
const BASELINE_KEY = "local-metrics-baseline";

export async function getLocalHistory(): Promise<History | null> {
  try {
    const h = await call<History | null>("get_local_history");
    return h && Array.isArray(h.models) ? h : null;
  } catch {
    return null;
  }
}

export type ExportKind = "zip" | "csv";

export function exportLocal(kind: ExportKind): Promise<SavedFile> {
  switch (kind) {
    case "zip":
      return call<SavedFile>("export_local_diagnostics");
    case "csv":
      return call<SavedFile>("export_local_benches");
    default: {
      const never: never = kind;
      return never;
    }
  }
}

export function revealExport(token: string): Promise<void> {
  return call<void>("reveal_saved", { token });
}

export function sourceLabel(source: RunSource): string {
  switch (source) {
    case "chat":
      return "chat replies";
    case "speedTest":
      return "speed tests";
    default: {
      const never: never = source;
      return never;
    }
  }
}

/** The kind of run this model last made. */
export function latestSource(runs: Run[]): RunSource {
  return runs[runs.length - 1]?.source ?? "chat";
}

export function runsOf(runs: Run[], source: RunSource): Run[] {
  return runs.filter((r) => r.source === source);
}

export function median(values: (number | null)[]): number | null {
  const sorted = values.filter((v): v is number => v !== null && Number.isFinite(v)).sort((a, b) => a - b);
  if (sorted.length === 0) return null;
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

export interface Baseline {
  model: string;
  source: RunSource;
  runs: Run[];
}

export function pinBaseline(model: string, source: RunSource, runs: Run[]): Baseline {
  return { model, source, runs: runsOf(runs, source).slice(-AB_RUNS) };
}

export function loadBaseline(): Baseline | null {
  try {
    const b = JSON.parse(window.localStorage.getItem(BASELINE_KEY) ?? "null") as Baseline | null;
    return b && typeof b.model === "string" && Array.isArray(b.runs) && b.runs.length > 0 ? b : null;
  } catch {
    return null;
  }
}

export function saveBaseline(b: Baseline | null) {
  try {
    if (b) window.localStorage.setItem(BASELINE_KEY, JSON.stringify(b));
    else window.localStorage.removeItem(BASELINE_KEY);
  } catch {
    // The comparison still holds for this visit.
  }
}

export interface Delta {
  before: number | null;
  after: number | null;
  pct: number | null;
}

export interface Comparison {
  count: number;
  decode: Delta;
  prefill: Delta;
  ttft: Delta;
  backendBefore: string | null;
  backendAfter: string | null;
}

type Metric = "decodeTps" | "prefillTps" | "ttftMs";

function delta(before: Run[], after: Run[], key: Metric): Delta {
  const a = median(before.map((r) => r[key]));
  const b = median(after.map((r) => r[key]));
  return { before: a, after: b, pct: a && b !== null ? ((b - a) / a) * 100 : null };
}

/** The runs made on the same model and source since the baseline, against it. */
export function compare(base: Baseline, runs: Run[]): Comparison {
  const last = base.runs[base.runs.length - 1];
  const after = runsOf(runs, base.source)
    .filter((r) => r.tsMs > last.tsMs || (r.tsMs === last.tsMs && r.seq > last.seq))
    .slice(-AB_RUNS);
  return {
    count: after.length,
    decode: delta(base.runs, after, "decodeTps"),
    prefill: delta(base.runs, after, "prefillTps"),
    ttft: delta(base.runs, after, "ttftMs"),
    backendBefore: last.backend,
    backendAfter: after[after.length - 1]?.backend ?? null,
  };
}
