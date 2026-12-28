import { afterEach, describe, expect, it, vi } from "vitest";
import type { GcodeAnalysis, PreviewLayer } from "./gcodeAnalysis";
import { createAnalysisWorkerHandler } from "./gcodeWorker";
import { allLayers, progressAt, scrub } from "./layerScrubber";

const LAYERS: PreviewLayer[] = [
  { z: 0.2, start: 0, end: 3, seconds: 10 },
  { z: 0.4, start: 4, end: 7, seconds: 20 },
  { z: 0.6, start: 8, end: 9, seconds: 30 },
];

async function analyze(text: string): Promise<GcodeAnalysis> {
  const bufferPath = "node:buffer";
  const buffer = (await import(/* @vite-ignore */ bufferPath)) as { Blob: typeof Blob };
  vi.stubGlobal("Blob", buffer.Blob);
  return new Promise((resolve, reject) => {
    const handle = createAnalysisWorkerHandler((message) => {
      if (message.type === "done" && "analysis" in message) resolve(message.analysis as GcodeAnalysis);
      else if (message.type === "error") reject(new Error(message.error.message));
    });
    handle({ v: 1, type: "parse", id: 1, input: new Blob([text]), opts: { plate: 0, partialPreview: false } });
  });
}

afterEach(() => vi.unstubAllGlobals());

describe("layer scrubber", () => {
  it("moves the layer range and keeps it in bounds", () => {
    const all = allLayers(LAYERS);
    expect(all).toEqual({ lower: 0, upper: 2, move: 2 });
    const middle = scrub(LAYERS, all, { type: "upper", layer: 1 });
    expect(middle).toEqual({ lower: 0, upper: 1, move: 4 });
    expect(scrub(LAYERS, middle, { type: "lower", layer: 2 })).toEqual({ lower: 2, upper: 2, move: 2 });
    expect(scrub(LAYERS, middle, { type: "single" })).toEqual({ lower: 1, upper: 1, move: 4 });
    expect(scrub(LAYERS, { lower: 1, upper: 1, move: 4 }, { type: "step", by: -1 })).toEqual({ lower: 0, upper: 0, move: 4 });
    expect(scrub(LAYERS, { lower: 1, upper: 1, move: 4 }, { type: "step", by: 1 }).lower).toBe(2);
    expect(scrub(LAYERS, all, { type: "step", by: 1 })).toEqual(all);
    expect(scrub(LAYERS, middle, { type: "move", move: 99 }).move).toBe(4);
    expect(scrub(LAYERS, middle, { type: "all" })).toEqual(all);
  });

  it("counts time and filament per tool up to the scrubbed layer", async () => {
    const lines = ["; filament_type = PLA;PETG", "; filament_diameter = 1.75,1.75", "; filament_density = 1.24,1.24", "M83", "G90"];
    for (const [i, tool] of [0, 0, 1].entries()) {
      lines.push(";LAYER_CHANGE", `T${tool}`, `G1 Z${(i + 1) * 0.2} F600`, "G1 X0 Y0 F600", "G1 X10 Y0 E10 F600", "G1 X10 Y10 E10 F600");
    }
    const analysis = await analyze(lines.join("\n"));
    expect(analysis.layers).toHaveLength(3);
    const end = progressAt(analysis, allLayers(analysis.layers));
    expect([end.layer, end.layers]).toEqual([3, 3]);
    expect(end.seconds).toBe(analysis.totalSeconds);
    const gram = (20 * Math.PI * 0.875 ** 2 * 1.24) / 1000;
    expect(end.filaments.map((f) => f.tool)).toEqual([0, 1]);
    expect(end.filaments[0].grams).toBeCloseTo(2 * gram, 4);

    const first = progressAt(analysis, scrub(analysis.layers, allLayers(analysis.layers), { type: "upper", layer: 0 }));
    expect(first.layer).toBe(1);
    expect(first.seconds).toBeCloseTo(analysis.layers[0].seconds, 6);
    expect(first.filaments[0].grams).toBeCloseTo(gram, 4);
    expect(first.filaments[1].grams).toBe(0);
  });
});
