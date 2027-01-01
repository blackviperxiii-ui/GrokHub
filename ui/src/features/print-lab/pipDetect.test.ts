import { describe, expect, it } from "vitest";
import { geometrySuggestsPip, isPip, namesSuggestPip } from "./pipDetect";
import type { ModelAnalysis } from "./sessionApi";

function cube(): ModelAnalysis {
  return {
    sizeMm: [20, 20, 20],
    fitsBed: true,
    bodies: 1,
    floatingBodies: 0,
    overhangs: { steepestDeg: 0, unsupportedAreaMm2: 0 },
    stance: { heightToBase: 1 },
    thin: { thinnestWallMm: null },
    joints: { printInPlace: false, articulated: false, bedIslands: 1, smallestLayer1GapMm: null },
  };
}

describe("pipDetect", () => {
  it("matches fidget and print-in-place names", () => {
    expect(namesSuggestPip(["starfish fidget.3mf"])).toBe(true);
    expect(namesSuggestPip(["print-in-place hinge"])).toBe(true);
    expect(namesSuggestPip(["cube.stl"])).toBe(false);
    expect(namesSuggestPip(["pipeline bracket"])).toBe(false);
  });

  it("matches multi-island geometry and leaves a cube alone", () => {
    const multi = cube();
    multi.joints = { ...multi.joints, bedIslands: 3 };
    expect(geometrySuggestsPip(multi)).toBe(true);
    expect(geometrySuggestsPip(cube())).toBe(false);
    expect(isPip(["cube.stl"], cube())).toBe(false);
  });
});
