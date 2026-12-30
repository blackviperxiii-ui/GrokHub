import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { AutoTuneCard, articulatedWords, measuredWords } from "./AutoTuneCard";
import type { ModelAnalysis, SettingState } from "./sessionApi";

const star: ModelAnalysis = {
  sizeMm: [28, 28, 40],
  fitsBed: true,
  bodies: 4,
  overhangs: { steepestDeg: 0, unsupportedAreaMm2: 0 },
  stance: { heightToBase: 10 },
  thin: { thinnestWallMm: null },
  joints: { printInPlace: false, bedIslands: 4, smallestLayer1GapMm: 1.5, articulated: true },
};

const brimOff: SettingState[] = [{ key: "brimType", label: "Brim", group: "supports", value: "none", source: "ai" }];

describe("Auto-Tune articulated summary", () => {
  it("names the moving parts and the brim choice", () => {
    expect(measuredWords(star)).toContain("parts that need to move");
    expect(articulatedWords(star, brimOff)).toBe(
      "This model has 4 parts that need to move, so the brim stays off. The smallest first-layer gap is 1.5 mm. A brim would fill those gaps and glue them together.",
    );
    expect(articulatedWords(star, [{ ...brimOff[0]!, value: "outer", source: "user" }])).toBe(
      "This model has 4 parts that need to move. The smallest first-layer gap is 1.5 mm. A brim can fill those gaps and glue them together.",
    );
    expect(articulatedWords(star, brimOff)).not.toMatch(/minimum/i);
  });

  it("shows the summary line on the card", () => {
    render(
      <AutoTuneCard settings={brimOff} analysis={star} tuned={null} tuning={false} goal="quality" waiting={null} onTune={vi.fn()} />,
    );
    expect(screen.getByText(/This model has 4 parts that need to move, so the brim stays off/)).toBeVisible();
  });
});
