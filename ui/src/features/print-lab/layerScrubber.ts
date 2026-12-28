import type { GcodeAnalysis, PreviewLayer } from "./gcodeAnalysis";

/** The layers shown, from 0, and how many moves of the top one. */
export interface Selection {
  lower: number;
  upper: number;
  move: number;
  /** Stepping carries this one layer along. */
  single?: boolean;
}

export type ScrubAction =
  | { type: "lower"; layer: number }
  | { type: "upper"; layer: number }
  | { type: "step"; by: number }
  | { type: "move"; move: number }
  | { type: "single" }
  | { type: "all" };

export function moveCount(layer: PreviewLayer | undefined): number {
  return layer && layer.start >= 0 ? layer.end - layer.start + 1 : 0;
}

export function allLayers(layers: PreviewLayer[]): Selection {
  const upper = Math.max(0, layers.length - 1);
  return { lower: 0, upper, move: moveCount(layers[upper]) };
}

export function scrub(layers: PreviewLayer[], now: Selection, action: ScrubAction): Selection {
  const clamp = (n: number) => Math.min(Math.max(0, Math.round(n)), Math.max(0, layers.length - 1));
  const toUpper = (layer: number): Selection => {
    const upper = clamp(layer);
    return { lower: Math.min(now.lower, upper), upper, move: moveCount(layers[upper]) };
  };
  switch (action.type) {
    case "lower": {
      const lower = clamp(action.layer);
      return lower > now.upper ? { lower, upper: lower, move: moveCount(layers[lower]) } : { lower, upper: now.upper, move: now.move };
    }
    case "upper":
      return toUpper(action.layer);
    case "step": {
      const next = toUpper(now.upper + action.by);
      return now.single ? { ...next, lower: next.upper, single: true } : next;
    }
    case "move":
      return { ...now, move: Math.min(Math.max(0, Math.round(action.move)), moveCount(layers[now.upper])) };
    case "single":
      return { lower: now.upper, upper: now.upper, move: moveCount(layers[now.upper]), single: true };
    case "all":
      return allLayers(layers);
    default: {
      const never: never = action;
      return never;
    }
  }
}

export interface Progress {
  layer: number;
  layers: number;
  seconds: number;
  totalSeconds: number;
  /** Grams of each filament used so far. */
  filaments: { tool: number; material: string; color: string; grams: number; total: number }[];
}

/** How far the print has come at the scrubber's place. */
export function progressAt(analysis: Pick<GcodeAnalysis, "layers" | "filaments" | "totalSeconds" | "usedByLayer">, at: Selection): Progress {
  const { layers, filaments, usedByLayer } = analysis;
  const layer = layers[at.upper];
  const moves = moveCount(layer);
  const share = moves === 0 ? 1 : Math.min(1, at.move / moves);
  let seconds = 0;
  for (let i = 0; i < at.upper; i++) seconds += layers[i]?.seconds ?? 0;
  seconds += (layer?.seconds ?? 0) * share;
  const done = at.upper === layers.length - 1 && share === 1;
  const n = filaments.length;
  return {
    layer: at.upper + 1,
    layers: layers.length,
    seconds: done ? analysis.totalSeconds : Math.min(seconds, analysis.totalSeconds),
    totalSeconds: analysis.totalSeconds,
    filaments: filaments.map((f, k) => {
      const before = at.upper > 0 ? (usedByLayer[(at.upper - 1) * n + k] ?? 0) : 0;
      const after = usedByLayer[at.upper * n + k] ?? before;
      return { tool: f.tool, material: f.material, color: f.color, grams: done ? f.total : before + (after - before) * share, total: f.total };
    }),
  };
}
