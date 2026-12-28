import { useEffect, useState } from "react";
import { call, inShell } from "../../transport";
import { documentIsVisible } from "../poll/startPoll";

export interface Memory {
  usedMb: number;
  totalMb: number;
}

export type Phase = "idle" | "prefill" | "decode";

export interface Speed {
  phase: Phase;
  prefillTps: number | null;
  decodeTps: number | null;
  ttftMs: number | null;
  request: number;
  ageMs: number | null;
}

export interface Usage {
  ram: Memory | null;
  vram: Memory | null;
  gpuPct: number | null;
  reader: "nvidia-smi" | "sysfs" | "rocm-smi" | "dxgi" | "apple-unified" | null;
}

export interface Point {
  vramPct: number | null;
  ramPct: number | null;
  gpuPct: number | null;
}

export interface LocalMetrics {
  speed: Speed;
  usage: Usage;
  history: Point[];
  processing: number;
}

/** Gap after each read ends, so reads stay at or under one a second. */
export const METRICS_POLL_MS = 1000;

async function fetchMetrics(): Promise<LocalMetrics | null> {
  try {
    const snap = await call<LocalMetrics | null>("get_local_metrics");
    return snap?.speed && snap.usage && Array.isArray(snap.history) ? snap : null;
  } catch {
    return null;
  }
}

let pending: Promise<LocalMetrics | null> | null = null;
let last: { at: number; snap: LocalMetrics | null } | null = null;

/** Every view shares one read, at most one a second. */
export function getLocalMetrics(): Promise<LocalMetrics | null> {
  if (pending) return pending;
  if (last && Date.now() - last.at < METRICS_POLL_MS) return Promise.resolve(last.snap);
  pending = fetchMetrics().then((snap) => {
    last = { at: Date.now(), snap };
    pending = null;
    return snap;
  });
  return pending;
}

export function resetLocalMetrics() {
  pending = null;
  last = null;
}

/** Reads the local model's metrics one call at a time while mounted. */
export function useLocalMetrics(): LocalMetrics | null {
  const [snap, setSnap] = useState<LocalMetrics | null>(null);

  useEffect(() => {
    if (!inShell()) return;
    let stopped = false;
    let timer: number | undefined;
    const read = async () => {
      if (documentIsVisible()) {
        const next = await getLocalMetrics();
        if (stopped) return;
        setSnap(next);
      }
      timer = window.setTimeout(() => void read(), METRICS_POLL_MS);
    };
    void read();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, []);

  return snap;
}

export function formatRate(tps: number | null): string {
  if (tps === null || !Number.isFinite(tps)) return "—";
  return `${tps >= 100 ? Math.round(tps) : tps.toFixed(1)} tok/s`;
}

export function formatTtft(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms)) return "—";
  return ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(2)} s`;
}

export function formatMemory(m: Memory): string {
  const gb = (mb: number) => (mb / 1024).toFixed(1);
  return `${gb(m.usedMb)} / ${gb(m.totalMb)} GB`;
}
