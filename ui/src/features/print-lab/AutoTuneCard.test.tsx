import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { AutoTuneCard, articulatedWords, measuredWords } from "./AutoTuneCard";
import type { ModelAnalysis, SettingState, TuneReport } from "./sessionApi";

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

const STRINGY = "Stardust had stringing on 2 recent prints, so this tune allows for it.";
const SEEN = "Glow PETG had spaghetti on a recent print (seen by Vision Guard), so this tune allows for it.";

function card(tuned: TuneReport) {
  return render(
    <AutoTuneCard settings={[]} tuned={tuned} tuning={false} goal="balanced" waiting={null} onTune={vi.fn()} />,
  );
}

describe("Auto-Tune learned notes", () => {
  it("gives each filament one line, and badges the one Vision Guard saw", () => {
    const { container } = card({
      applied: [], keptUser: [], adjusted: [], learned: [STRINGY, SEEN], learnedByVision: [SEEN],
    });
    const lines = [...container.querySelectorAll(".auto-tune-learned")];
    expect(lines.map((line) => line.textContent)).toEqual([STRINGY, `Vision Guard${SEEN}`]);
    expect(screen.getAllByText("Vision Guard")).toHaveLength(1);
    expect(screen.getByText("Vision Guard")).toHaveAttribute(
      "title",
      "Vision Guard saw this, and you haven’t answered yet. Agree with it or clear it in Print History.",
    );
  });

  it("shows no badge on what the person said themselves", () => {
    const { container } = card({ applied: [], keptUser: [], adjusted: [], learned: [STRINGY] });
    expect(container.querySelectorAll(".auto-tune-learned")).toHaveLength(1);
    expect(screen.queryByText("Vision Guard")).not.toBeInTheDocument();
  });
});
