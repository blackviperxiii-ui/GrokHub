import { call } from "../../transport";

export type ProfilerMode = "bench" | "compare" | "tune";
export type ProfilerPhase = "detecting" | "calibrating" | "timing" | "saving";
export type TimingSource = "first_load" | "bench" | "compare" | "tune";

export interface Timing {
  atMs: number;
  model: string;
  device: string;
  backend: string;
  decodeTokS: number;
  prefillTokS: number | null;
  source: TimingSource;
  preset?: string;
}

export interface Calibration {
  device: string;
  backend: string;
  model: string;
  decodeTokS: number;
  prefillTokS: number | null;
  scale: number | null;
  atMs: number;
}

export interface Trial {
  preset: string;
  decodeTokS: number | null;
  prefillTokS: number | null;
}

export interface SavedPreset {
  label: string;
  model: string;
  device: string;
  backend: string;
  decodeTokS: number;
  prefillTokS: number | null;
  gainPct: number;
  trials: Trial[];
  goldenArgv: string[];
  atMs: number;
}

export interface Progress {
  mode: ProfilerMode;
  phase: ProfilerPhase;
  step: number;
  steps: number;
  label: string;
}

export interface ProfilerView {
  model: string | null;
  hardware: { device: string; vramMb: number; ramMb: number; cores: number } | null;
  backends: string[];
  history: Timing[];
  comparison: Timing[];
  calibration: Calibration[];
  saved: SavedPreset | null;
  crashesPer10Min: number;
  progress: Progress | null;
}

export const PROGRESS_POLL_MS = 800;

function checked(view: ProfilerView | null | undefined): ProfilerView | null {
  if (
    !view ||
    !Array.isArray(view.backends) ||
    !Array.isArray(view.history) ||
    !Array.isArray(view.comparison) ||
    !Array.isArray(view.calibration)
  ) {
    return null;
  }
  return view;
}

export async function getProfiler(): Promise<ProfilerView | null> {
  return checked(await call<ProfilerView | null>("get_local_profiler"));
}

export async function runProfiler(mode: ProfilerMode): Promise<ProfilerView | null> {
  return checked(await call<ProfilerView | null>("run_local_profiler", { mode }));
}

export async function stopProfiler(): Promise<void> {
  await call<void>("stop_local_profiler");
}

export async function resetProfiler(): Promise<ProfilerView | null> {
  return checked(await call<ProfilerView | null>("reset_local_profiler"));
}

export function rate(tps: number | null | undefined): string {
  if (typeof tps !== "number" || !Number.isFinite(tps) || tps <= 0) return "—";
  return `${tps >= 100 ? Math.round(tps) : tps.toFixed(1)} tok/s`;
}

export function gigabytes(mb: number): string {
  const gb = mb / 1024;
  return `${gb >= 10 ? Math.round(gb) : Number(gb.toFixed(1))} GB`;
}
