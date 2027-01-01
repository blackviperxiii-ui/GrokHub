import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { AutoTuneCard, articulatedWords, geometryHints, measuredWords, pickedWords } from "./AutoTuneCard";
import type { ModelAnalysis, SettingState, TuneGoal, TuneReport } from "./sessionApi";

const CUBE: ModelAnalysis = {
  sizeMm: [20.4, 20, 119.6], fitsBed: true, bodies: 1, overhangs: { steepestDeg: 0, unsupportedAreaMm2: 0 },
  stance: { heightToBase: 1 }, thin: { thinnestWallMm: null }, joints: { printInPlace: false },
};
const PRESET: SettingState[] = [
  { key: "walls", label: "Walls", group: "strength", value: 2, source: "preset" },
  { key: "infill", label: "Infill", group: "strength", value: 15, source: "preset" },
];
const TUNED: SettingState[] = [
  { key: "walls", label: "Walls", group: "strength", value: 6, source: "user", recommended: { value: 4, why: "Four walls carry the load." } },
  { key: "infill", label: "Infill", group: "strength", value: 25, source: "ai", why: "The lid needs it.", preset: 15 },
  { key: "layerHeight", label: "Layer height", group: "quality", value: 0.16, source: "ai", why: "Thin layers hide the steps.", preset: 0.2 },
];
const REPORT: TuneReport = { applied: [], keptUser: [], adjusted: [] };

type Props = Parameters<typeof AutoTuneCard>[0];

function card(change: Partial<Props> = {}) {
  const onTune = vi.fn<(goal: TuneGoal) => void>();
  const view = render(
    <AutoTuneCard settings={PRESET} hasModel analysis={CUBE} tuned={null} tuning={false} goal="balanced" syncing={false} onTune={onTune} {...change} />,
  );
  const region = screen.getByRole("region", { name: "AI Auto-Tune" });
  const lines = () => [...region.querySelectorAll(".auto-tune-summary > p")].map((p) => p.textContent);
  return { ...view, onTune, region, lines, go: within(region).getByRole("button", { name: /Auto-Tune for Best Print|Measuring your model…/ }) };
}

describe("AutoTuneCard", () => {
  it("with nothing picked, says what a tune does and shows no measuring", () => {
    const { lines, go } = card({ settings: [], hasModel: false, analysis: undefined });
    expect(lines()).toEqual(["Auto-Tune measures the model and picks layers, walls, infill, supports and temperatures for it."]);
    expect(screen.queryByText("Measuring your model…")).toBeNull();
    expect(screen.queryByText("Measuring mesh…")).toBeNull();
    expect(go).toBeEnabled();
  });

  it("shows a measuring pill while the picked model has no measurements, and holds the tune until the app has caught up", () => {
    const { lines, go, rerender, onTune } = card({ analysis: undefined, syncing: true });
    expect(lines()).toEqual([
      "Measuring your model…",
      "Auto-Tune is ready once your model is measured. Everything else works meanwhile.",
    ]);
    expect(screen.getByText("Measuring your model…")).toHaveClass("studio-pill");
    expect(screen.getByText("Measuring your model…")).toHaveAttribute("data-tone", "busy");
    expect(screen.queryByText("Measuring mesh…")).toBeNull();
    expect(go).toBeDisabled();

    // The app answered without the measurements, which a tune takes itself.
    rerender(<AutoTuneCard settings={PRESET} hasModel analysis={null} tuned={null} tuning={false} goal="balanced" syncing={false} onTune={onTune} />);
    expect(lines()).toEqual([
      "Measuring your model…",
      "Auto-Tune measures the model and picks layers, walls, infill, supports and temperatures for it.",
    ]);
    expect(go).toBeEnabled();

    rerender(<AutoTuneCard settings={PRESET} hasModel analysis={CUBE} tuned={null} tuning={false} goal="balanced" syncing={false} onTune={onTune} />);
    expect(screen.queryByText("Measuring your model…")).toBeNull();
    expect(lines()[0]).toBe("Your model: 20 × 20 × 120 mm and nothing that needs supports.");
  });

  it("does not repeat the measuring label when tuning and measuring happen together", () => {
    card({ analysis: undefined, tuning: true, syncing: false });
    expect(screen.getAllByText("Measuring your model…")).toHaveLength(1);
    expect(screen.queryByText("Measuring mesh…")).toBeNull();
  });

  it("tells syncing the presets apart from measuring the model", () => {
    const { lines, go } = card({ syncing: true });
    expect(lines()).toEqual(["Your model: 20 × 20 × 120 mm and nothing that needs supports.", "Syncing the plate and presets…"]);
    expect(screen.queryByText("Measuring your model…")).toBeNull();
    expect(go).toBeDisabled();
  });

  it("says why a model couldn't be measured as a non-blocking alert banner, in place of the pill", () => {
    const { region, lines, go } = card({ analysis: null, analysisError: "This model has no shape to measure." });
    expect(within(region).getByRole("alert")).toHaveTextContent(
      "Model geometry couldn't be measured: This model has no shape to measure. Auto-Tune used material & goal defaults only.",
    );
    expect(lines()).toEqual([
      "Auto-Tune measures the model and picks layers, walls, infill, supports and temperatures for it.",
    ]);
    expect(screen.queryByText("Measuring your model…")).toBeNull();
    expect(go).toBeEnabled();
  });

  it("tuned, counts the AI's settings for the goal and the ones the person kept", () => {
    const { lines } = card({ settings: TUNED, tuned: REPORT, goal: "strength" });
    expect(lines()).toEqual([
      "Your model: 20 × 20 × 120 mm and nothing that needs supports.",
      "The AI picked 2 settings for a strong part. The setting you chose yourself stays as you left it.",
    ]);
  });

  it("tuned with nothing to change, says the setup already suits the goal", () => {
    const { lines } = card({ tuned: REPORT, goal: "quality" });
    expect(lines()[1]).toBe("This setup already suits the best finish. Nothing had to change.");
  });

  it("lists what past prints taught, and puts skipped/adjusted items in a collapsed disclosure", async () => {
    const user = userEvent.setup();
    const { lines, region } = card({
      settings: TUNED,
      tuned: {
        ...REPORT,
        learned: ["Stardust PLA had stringing on a recent print, so this tune allows for it."],
        adjusted: ["Layer height went from 0.12 to 0.16 mm, the thinnest this nozzle prints.", "Supports stay on for the 62° overhang."],
      },
    });
    expect(lines().slice(2)).toEqual([
      "Stardust PLA had stringing on a recent print, so this tune allows for it.",
    ]);
    expect(within(region).getByText(/^Stardust PLA/)).toHaveClass("auto-tune-learned");
    const details = region.querySelector<HTMLDetailsElement>("details.auto-tune-skipped")!;
    expect(details).not.toHaveAttribute("open");
    await user.click(within(details).getByText("Skipped & adjusted settings (2)"));
    expect(details).toHaveAttribute("open");
    expect(within(details).getByText(/^Supports stay on/)).toBeVisible();
  });

  it("tunes for the goal on one click, and from the keyboard", async () => {
    const user = userEvent.setup();
    const { go, onTune } = card({ goal: "speed" });
    await user.click(go);
    expect(onTune).toHaveBeenCalledTimes(1);
    expect(onTune).toHaveBeenLastCalledWith("speed");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("alertdialog")).toBeNull();

    await user.tab();
    await user.tab({ shift: true });
    expect(go).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(onTune).toHaveBeenCalledTimes(2);
  });

  it("can't be started twice: not while it tunes, and not while the one-click run tunes for it", async () => {
    const user = userEvent.setup();
    const { go, onTune, rerender } = card({ tuning: true });
    expect(go).toHaveTextContent("Measuring your model…");
    expect(go).toBeDisabled();
    await user.click(go);
    rerender(<AutoTuneCard settings={PRESET} hasModel analysis={CUBE} tuned={null} tuning={false} running goal="balanced" syncing={false} onTune={onTune} />);
    expect(go).toHaveTextContent("Auto-Tune for Best Print");
    expect(go).toBeDisabled();
    await user.click(go);
    expect(onTune).not.toHaveBeenCalled();
  });

  it("is a named region whose button is described by a polite live summary, with no second live region inside", () => {
    const { region, go } = card({ analysis: undefined, syncing: true });
    const summary = region.querySelector(".auto-tune-summary")!;
    expect(summary).toHaveAttribute("aria-live", "polite");
    expect(go).toHaveAttribute("type", "button");
    expect(go.getAttribute("aria-describedby")).toBe(summary.id);
    expect(go).toHaveAccessibleDescription(
      "Measuring your model… Auto-Tune is ready once your model is measured. Everything else works meanwhile.",
    );
    // The pill is read once, by the summary that holds it.
    expect(summary.querySelector("[role='status'], [role='alert'], [aria-live]")).toBeNull();
    expect(go.querySelector("svg")).toHaveAttribute("aria-hidden", "true");
  });

  it("puts the changes and warnings it is given after the summary", () => {
    const { region } = card({ children: <section aria-label="Changed settings"><button type="button">Undo all</button></section> });
    const notes = within(region).getByRole("region", { name: "Changed settings" });
    expect(region.querySelector(".auto-tune-summary")!.compareDocumentPosition(notes) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(region.querySelector(".auto-tune-summary")).not.toContainElement(notes);
  });

  it("offers an inline Repair copy button with no confirmation popup when mesh edges need repair", async () => {
    const user = userEvent.setup();
    const onRepair = vi.fn();
    const broken: ModelAnalysis = { ...CUBE, meshIssues: { openEdges: 2, nonManifoldEdges: 1 } };
    const { region, rerender, onTune } = card({ analysis: broken, onRepair });
    const button = within(region).getByRole("button", { name: "Repair copy" });
    await user.click(button);
    expect(onRepair).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("alertdialog")).toBeNull();

    rerender(
      <AutoTuneCard settings={PRESET} hasModel analysis={broken} tuned={null} tuning={false} goal="balanced" syncing={false}
        onTune={onTune} onRepair={onRepair} repairing />,
    );
    const busy = within(region).getByRole("button", { name: "Repairing copy…" });
    expect(busy).toBeDisabled();

    rerender(
      <AutoTuneCard settings={PRESET} hasModel analysis={broken} tuned={null} tuning={false} goal="balanced" syncing={false}
        onTune={onTune} onRepair={onRepair} repairError="The repaired mesh isn't watertight." />,
    );
    const alert = within(region).getByRole("alert");
    expect(alert).toHaveClass("error");
    expect(alert).toHaveTextContent("The repaired mesh isn't watertight.");
    expect(region.querySelector(".auto-tune-summary")).not.toContainElement(alert);
  });

  it("hides the Repair copy button when the mesh has no open or non-manifold edges", () => {
    const clean: ModelAnalysis = { ...CUBE, meshIssues: { openEdges: 0, nonManifoldEdges: 0 } };
    const { region } = card({ analysis: clean, onRepair: vi.fn() });
    expect(within(region).queryByRole("button", { name: "Repair copy" })).toBeNull();
  });

  it("shows Vision Guard learned notes inline and keeps raft/no-analysis skips collapsed after changes", async () => {
    const user = userEvent.setup();
    const { region } = card({
      settings: TUNED,
      tuned: {
        ...REPORT,
        learned: [
          "Test Spool had spaghetti (detected by Vision Guard) on a recent print, so this tune allows for it.",
        ],
        adjusted: [
          "Skipped Elephant foot compensation: a raft is enabled, so first-layer elephant-foot compensation has no effect.",
          "Part cooling fan stayed at most 40% (active profile and material fan band) instead of 70% for poor overhangs.",
        ],
      },
      children: <section aria-label="Changed settings"><p>Suggested changes</p></section>,
    });
    const visionNote = within(region).getByText(/detected by Vision Guard/);
    expect(visionNote).toHaveClass("auto-tune-learned");
    const changes = within(region).getByRole("region", { name: "Changed settings" });
    const details = region.querySelector<HTMLDetailsElement>("details.auto-tune-skipped")!;
    expect(details).not.toHaveAttribute("open");
    expect(changes.compareDocumentPosition(details) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await user.click(within(details).getByText("Skipped & adjusted settings (2)"));
    expect(within(details).getByText(/raft is enabled/)).toBeVisible();
    expect(within(details).getByText(/at most 40%/)).toBeVisible();
  });
});

describe("what the card says", () => {
  it("names everything measured that matters for the print using backend thresholds without doubling facts in hints", () => {
    expect(measuredWords({
      sizeMm: [300, 120.5, 40], fitsBed: false, bodies: 3, overhangs: { steepestDeg: 61.6, unsupportedAreaMm2: 30 },
      stance: { heightToBase: 5 }, thin: { thinnestWallMm: 0.84 }, joints: { printInPlace: false },
    })).toBe("Your model: 300 × 121 × 40 mm, too big for this printer, 3 separate pieces, overhangs up to 62° that hang in the air, tall on a narrow base and walls as thin as 0.8 mm.");
    // Values below backend thresholds (<= 25 mm², < 5 ratio, >= nozzle * 3) stay quiet.
    expect(measuredWords({
      sizeMm: [40, 40, 40], fitsBed: true, bodies: 1, overhangs: { steepestDeg: 60, unsupportedAreaMm2: 25 },
      stance: { heightToBase: 4.9 }, thin: { thinnestWallMm: 1.2 }, joints: { printInPlace: false },
    }, 0.4)).toBe("Your model: 40 × 40 × 40 mm and nothing that needs supports.");
    // 0.6 mm nozzle raises thin-wall threshold to 1.8 mm.
    expect(measuredWords({
      sizeMm: [40, 40, 40], fitsBed: true, bodies: 1, overhangs: { steepestDeg: 0, unsupportedAreaMm2: 0 },
      stance: { heightToBase: 1 }, thin: { thinnestWallMm: 1.5 }, joints: { printInPlace: false },
    }, 0.6)).toBe("Your model: 40 × 40 × 40 mm, nothing that needs supports and walls as thin as 1.5 mm.");
    expect(measuredWords({ ...CUBE, bodies: 4, joints: { printInPlace: true } }))
      .toBe("Your model: 20 × 20 × 120 mm, joints that print in place and nothing that needs supports.");
    const fixtures: ModelAnalysis[] = [
      { ...CUBE, floatingBodies: 1 },
      { ...CUBE, floatingBodies: 2 },
      { ...CUBE, meshIssues: { openEdges: 2, nonManifoldEdges: 0 } },
      { ...CUBE, meshIssues: { openEdges: 0, nonManifoldEdges: 3 } },
      {
        ...CUBE,
        floatingBodies: 2,
        bridges: { count: 1, longestMm: 18 },
        thin: { thinnestWallMm: null, thinnestPinMm: 0.9 },
        meshIssues: { openEdges: 1, nonManifoldEdges: 1 },
        joints: { printInPlace: true, tightestGapMm: 0.29 },
      },
    ];
    for (const fixture of fixtures) {
      const summary = measuredWords(fixture);
      const hints = geometryHints(fixture);
      expect(summary).not.toMatch(/need repair/i);
      for (const hint of hints) {
        expect(hint.text).not.toMatch(/floating above the bed|sits? above the bed|open or non-manifold edges/i);
        expect(summary.toLowerCase()).not.toContain(hint.text.toLowerCase());
      }
      if (fixture.bridges?.longestMm) {
        expect(summary).toContain(`bridges up to ${Math.round(fixture.bridges.longestMm)} mm`);
        expect(hints.find((h) => h.kind === "long-bridge")?.text).not.toContain(`${Math.round(fixture.bridges.longestMm)} mm`);
      }
      if (fixture.thin.thinnestPinMm != null) {
        expect(summary).toContain(`pins as thin as ${fixture.thin.thinnestPinMm.toFixed(1)} mm`);
        expect(hints.find((h) => h.kind === "thin-pin")?.text).not.toContain(`${fixture.thin.thinnestPinMm.toFixed(1)} mm`);
      }
    }
    expect(measuredWords({ ...CUBE, meshIssues: { openEdges: 2, nonManifoldEdges: 0 } })).toContain("open edges");
    expect(measuredWords({ ...CUBE, meshIssues: { openEdges: 0, nonManifoldEdges: 3 } })).toContain("non-manifold edges");
    expect(measuredWords({ ...CUBE, meshIssues: { openEdges: 1, nonManifoldEdges: 1 } })).toContain("open and non-manifold edges");
    expect(geometryHints({
      ...CUBE,
      floatingBodies: 2,
      bridges: { count: 1, longestMm: 18 },
      thin: { thinnestWallMm: null, thinnestPinMm: 0.9 },
      meshIssues: { openEdges: 1, nonManifoldEdges: 1 },
      joints: { printInPlace: true, tightestGapMm: 0.29 },
    })).toEqual([
      { kind: "floating", text: "Drop those pieces onto the bed or add supports." },
      { kind: "repair", text: "Save a repaired copy before slicing." },
      { kind: "thin-pin", text: "Outer wall slows on narrow tips to keep them from melting." },
      { kind: "long-bridge", text: "Overhang slowdown and bridge cooling stay on for long spans." },
      { kind: "tight-gap", text: "Print-in-place gap is 0.29 mm (under 0.30 mm) — parts may fuse." },
    ]);
  });

  it("counts one and many, with and without a tune", () => {
    const ai = (n: number): SettingState[] => Array.from({ length: n }, (_, i) => ({ key: `k${i}`, label: `K${i}`, group: "g", value: i, source: "ai" as const }));
    const own = (n: number): SettingState[] => Array.from({ length: n }, (_, i) => ({ key: `u${i}`, label: `U${i}`, group: "g", value: i, source: "user" as const }));
    expect(pickedWords(ai(1), null, "balanced")).toBe("The AI picked 1 setting.");
    expect(pickedWords(ai(3), REPORT, "speed")).toBe("The AI picked 3 settings for a fast print.");
    expect(pickedWords([...ai(1), ...own(2)], REPORT, "balanced"))
      .toBe("The AI picked 1 setting for a balanced print. The 2 settings you chose yourself stay as you left them.");
    expect(pickedWords(own(1), null, "balanced"))
      .toBe("Auto-Tune measures the model and picks layers, walls, infill, supports and temperatures for it. The setting you chose yourself stays as you left it.");
  });
});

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
      "This model has 4 parts that need to move, so the brim and supports stay off. The smallest first-layer gap is 1.5 mm. A brim or supports would fill those gaps and glue them together.",
    );
    expect(articulatedWords(star, [{ ...brimOff[0]!, value: "outer", source: "user" }])).toBe(
      "This model has 4 parts that need to move. The smallest first-layer gap is 1.5 mm. A brim can fill those gaps and glue them together.",
    );
    expect(articulatedWords(star, brimOff)).not.toMatch(/minimum/i);
  });

  it("shows the summary line on the card", () => {
    render(
      <AutoTuneCard settings={brimOff} hasModel analysis={star} tuned={null} tuning={false} goal="quality" syncing={false} onTune={vi.fn()} />,
    );
    expect(screen.getByText(/This model has 4 parts that need to move, so the brim and supports stay off/)).toBeVisible();
  });
});

describe("Auto-Tune orientation", () => {
  const model: ModelAnalysis = {
    ...star, bodies: 1, joints: { printInPlace: false },
    overhangs: {
      steepestDeg: 90, unsupportedAreaMm2: 500,
      orientation: { normal: [0, 0, 1], reductionPct: 40 },
    },
  };
  const props = { settings: [], tuned: null, tuning: false, goal: "balanced" as const, hasModel: true, syncing: false, onTune: vi.fn() };
  it("only changes the pose on request, with a single-click undo", async () => {
    const user = userEvent.setup();
    const orient = vi.fn();
    const undo = vi.fn();
    const view = render(<AutoTuneCard {...props} analysis={model} onOrient={orient} />);
    expect(orient).not.toHaveBeenCalled();
    const chip = screen.getByRole("button", { name: "Orient for fewer supports" });
    expect(chip).toHaveAccessibleDescription("40% less unsupported area");
    await user.click(chip);
    expect(orient).toHaveBeenCalledOnce();
    view.rerender(<AutoTuneCard {...props} onUndoOrientation={undo} />);
    await user.click(screen.getByRole("button", { name: "Undo orientation" }));
    expect(undo).toHaveBeenCalledOnce();
  });

  it("never suggests turning a joint, an optimal model or an unverified pose", () => {
    const orient = vi.fn();
    const view = render(<AutoTuneCard {...props} analysis={model} />);
    const chip = () => screen.queryByRole("button", { name: "Orient for fewer supports" });
    expect(chip()).toBeNull();
    for (const analysis of [
      { ...model, joints: { printInPlace: true } },
      { ...model, joints: star.joints },
      { ...model, overhangs: star.overhangs },
      { ...model, overhangs: { ...model.overhangs, unsupportedAreaMm2: 100 } },
      { ...model, overhangs: { ...model.overhangs, orientation: { ...model.overhangs.orientation!, reductionPct: 39.99 } } },
    ]) {
      view.rerender(<AutoTuneCard {...props} analysis={analysis} onOrient={orient} />);
      expect(chip()).toBeNull();
    }
  });
});
