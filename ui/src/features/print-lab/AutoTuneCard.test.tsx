import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { AutoTuneCard } from "./AutoTuneCard";
import type { TuneReport } from "./sessionApi";

const STRINGY = "Stardust had stringing on 2 recent prints, so this tune allows for it.";
const SEEN = "Glow PETG had spaghetti on a recent print (seen by Vision Guard), so this tune allows for it.";

function card(tuned: TuneReport) {
  return render(
    <AutoTuneCard settings={[]} tuned={tuned} tuning={false} goal="balanced" waiting={null} onTune={vi.fn()} />,
  );
}

describe("AutoTuneCard", () => {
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
