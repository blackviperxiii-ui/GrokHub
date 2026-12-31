import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { SafetyWarning, SessionNotes } from "./SessionNotes";
import type { SafetyFinding, SettingState } from "./sessionApi";
const STAGE_SETTINGS: SettingState[] = [
  {
    key: "walls",
    label: "Walls",
    group: "strength",
    unit: "",
    preset: 2,
    rulesValue: 3,
    aiReviewValue: 4,
    aiReviewWhy: "Thin pins need extra shell strength.",
    value: 4,
    source: "ai",
    pinned: true,
  },
  {
    key: "infill",
    label: "Infill",
    group: "strength",
    unit: "%",
    preset: 15,
    rulesValue: 20,
    value: 20,
    source: "ai",
    why: "Functional goal adds infill.",
  },
  {
    key: "layerHeight",
    label: "Layer height",
    group: "quality",
    unit: "mm",
    preset: 0.2,
    rulesValue: 0.2,
    value: 0.16,
    source: "user",
  },
  {
    key: "supports",
    label: "Supports",
    group: "supports",
    unit: "",
    preset: true,
    rulesValue: false,
    value: false,
    source: "ai",
    why: "No overhangs require support.",
  },
];

describe("SessionNotes Preset -> Rules -> AI review diff", () => {
  it("shows Rules and AI review stages, unchanged marker, Set by you, Pinned, and Show all expander", async () => {
    const user = userEvent.setup();
    const onRevert = vi.fn();
    render(
      <SessionNotes
        settings={STAGE_SETTINGS}
        warnings={[]}
        notes={[]}
        error={null}
        onRevert={onRevert}
        onFix={vi.fn()}
      />,
    );

    const region = screen.getByRole("region", { name: "Changed settings" });
    expect(within(region).getAllByRole("listitem")).toHaveLength(3);
    expect(within(region).getByText("Pinned")).toBeVisible();
    expect(within(region).getAllByText("unchanged").length).toBeGreaterThanOrEqual(1);
    expect(within(region).getAllByText("Set by you.").length).toBeGreaterThanOrEqual(1);
    expect(within(region).getAllByText("Rules").length).toBeGreaterThanOrEqual(1);
    expect(within(region).getAllByText("AI review").length).toBeGreaterThanOrEqual(1);

    await user.click(screen.getByRole("button", { name: "Show all 4 changes" }));
    expect(within(region).getAllByRole("listitem")).toHaveLength(4);

    await user.click(screen.getByRole("button", { name: "Undo Walls" }));
    expect(onRevert).toHaveBeenCalledWith(["walls"], "preset");
  });
});

const PRESET: SettingState = { key: "speed", label: "Speed", group: "speed", value: 200, source: "preset" };
const AI: SettingState[] = [
  { key: "layerHeight", label: "Layer height", group: "quality", value: 0.16, source: "ai", why: "Thin layers hide the steps.", preset: 0.2 },
  { key: "infill", label: "Infill", group: "strength", value: 25, source: "ai", why: "The lid needs it.", preset: 15 },
  { key: "supports", label: "Supports", group: "support", value: true, source: "ai", why: "The arm hangs in the air.", preset: false },
  { key: "brimType", label: "Brim", group: "support", value: "outer", source: "ai", why: "A tall part needs to hold on.", preset: "none" },
  { key: "nozzleTemp", label: "Nozzle temperature", group: "temperature", value: 215, source: "ai", why: "Cooler strings less.", preset: 220 },
];
const OVERRIDDEN: SettingState = {
  key: "walls", label: "Walls", group: "strength", value: 6, source: "user", preset: 2, recommended: { value: 4, why: "Four walls carry the load." },
};
const OWN: SettingState = { key: "primeTower", label: "Prime tower", group: "multicolor", value: false, source: "user", preset: true };
const TOO_HOT: SafetyFinding = {
  rule: "nozzle-over-max", severity: "block", settings: ["nozzleTemp"], message: "300 °C is over what this filament takes.",
  fix: { label: "Use 230 °C", settings: { nozzleTemp: 230 } },
};
const NO_FIX: SafetyFinding = { rule: "tall-no-brim", severity: "warn", settings: ["brimType"], message: "A part this tall can come loose without a brim." };

type Props = Parameters<typeof SessionNotes>[0];

function notes(change: Partial<Props> = {}) {
  const onRevert = vi.fn<Props["onRevert"]>();
  const onFix = vi.fn<Props["onFix"]>();
  const view = render(<SessionNotes settings={[PRESET]} warnings={[]} notes={[]} error={null} onRevert={onRevert} onFix={onFix} {...change} />);
  const rows = () => screen.queryAllByRole("listitem").map((li) => li.querySelector(":scope > span")!.textContent);
  return { ...view, user: userEvent.setup(), onRevert, onFix, rows };
}

describe("SessionNotes", () => {
  it("shows nothing while every setting is the preset's", () => {
    const { container } = notes();
    expect(container).toBeEmptyDOMElement();
  });

  it("lists what the AI changed from the preset with inline diff and reason, and leaves preset values out", () => {
    const { rows } = notes({ settings: [PRESET, ...AI.slice(0, 2)] });
    expect(screen.getByRole("region", { name: "Changed settings" })).toBeVisible();
    expect(rows()).toEqual(["Layer height 0.2 → 0.16 Thin layers hide the steps.", "Infill 15 → 25 The lid needs it."]);
    expect(screen.queryByText(/Speed/)).toBeNull();
  });

  it("writes on, off, color changes and the slicer's own value in words", () => {
    const { rows } = notes({
      settings: [
        { key: "supports", label: "Supports", group: "support", value: true, source: "ai", why: "The arm hangs." },
        OWN,
        { key: "colorChanges", label: "Color changes", group: "multicolor", value: [{ z: 5, filament: 2 }, { z: 10, filament: 3 }], source: "ai", why: "Stripes." },
      ],
    });
    expect(rows()).toEqual([
      "Supports on The arm hangs.",
      "Prime tower off Set by you.",
      "Color changes filament 2 from 5 mm, filament 3 from 10 mm Stripes.",
    ]);
  });

  it("writes the slicer's own value and an empty list in words", () => {
    const { rows } = notes({
      settings: [
        { key: "seam", label: "Seam", group: "quality", value: null, source: "user" },
        { key: "colorChanges", label: "Color changes", group: "multicolor", value: [], source: "user" },
      ],
    });
    expect(rows()).toEqual(["Seam the slicer's own Set by you.", "Color changes none Set by you."]);
  });

  it("shows three changes, and the rest behind a toggle that says how many there are", async () => {
    const { user, rows } = notes({ settings: AI });
    expect(rows()).toHaveLength(3);
    const more = screen.getByRole("button", { name: "Show all 5 changes" });
    expect(more).toHaveAttribute("aria-expanded", "false");

    await user.click(more);
    expect(rows()).toEqual([
      "Layer height 0.2 → 0.16 Thin layers hide the steps.", "Infill 15 → 25 The lid needs it.", "Supports off → on The arm hangs in the air.",
      "Brim none → outer A tall part needs to hold on.", "Nozzle temperature 220 → 215 Cooler strings less.",
    ]);
    const fewer = screen.getByRole("button", { name: "Show fewer" });
    expect(fewer).toBe(more);
    expect(fewer).toHaveAttribute("aria-expanded", "true");
    // Opening it keeps the keyboard where it was.
    expect(fewer).toHaveFocus();

    await user.keyboard("{Enter}");
    expect(rows()).toHaveLength(3);
    expect(more).toHaveAttribute("aria-expanded", "false");
  });

  it("has no toggle for three changes or fewer, and no Undo all for one", () => {
    const { rerender, onRevert, onFix } = notes({ settings: AI.slice(0, 3) });
    expect(screen.queryByRole("button", { name: /^Show/ })).toBeNull();
    expect(screen.getByRole("button", { name: "Undo all" })).toBeVisible();
    rerender(<SessionNotes settings={AI.slice(0, 1)} warnings={[]} notes={[]} error={null} onRevert={onRevert} onFix={onFix} />);
    expect(screen.queryByRole("button", { name: "Undo all" })).toBeNull();
    expect(screen.getByRole("button", { name: "Undo Layer height" })).toBeVisible();
  });

  it("undoes one AI setting back to the preset, in one click", async () => {
    const { user, onRevert } = notes({ settings: AI });
    await user.click(screen.getByRole("button", { name: "Undo Infill" }));
    expect(onRevert).toHaveBeenCalledTimes(1);
    expect(onRevert).toHaveBeenCalledWith(["infill"], "preset");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows AI suggestion and one-click Use AI on user overrides alongside Undo", async () => {
    const { user, onRevert, rows } = notes({ settings: [OVERRIDDEN, OWN] });
    expect(rows()).toEqual(["Walls 6 Set by you. AI suggests 4.", "Prime tower off Set by you."]);
    await user.click(screen.getByRole("button", { name: "Use AI (4) for Walls" }));
    expect(onRevert).toHaveBeenLastCalledWith(["walls"], "ai");
    expect(screen.queryByRole("dialog")).toBeNull();
    await user.click(screen.getByRole("button", { name: "Undo Walls" }));
    expect(onRevert).toHaveBeenLastCalledWith(["walls"], "ai");
    await user.click(screen.getByRole("button", { name: "Undo Prime tower" }));
    expect(onRevert).toHaveBeenLastCalledWith(["primeTower"], "preset");
    expect(onRevert).toHaveBeenCalledTimes(3);
  });

  it("sorts blocking warnings ahead of warnings", () => {
    notes({ warnings: [NO_FIX, TOO_HOT] });
    const items = screen.getAllByText(/is over what this filament takes|can come loose without a brim/);
    expect(items[0]).toHaveTextContent("300 °C is over what this filament takes.");
    expect(items[1]).toHaveTextContent("A part this tall can come loose without a brim.");
  });

  it("undoes everything back to the preset with Undo all, without asking", async () => {
    const { user, onRevert } = notes({ settings: [...AI, OVERRIDDEN] });
    await user.click(screen.getByRole("button", { name: "Undo all" }));
    expect(onRevert).toHaveBeenCalledTimes(1);
    expect(onRevert).toHaveBeenCalledWith(null, "preset");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("fixes a safety warning in one click, and shows one without a fix as words only", async () => {
    const { user, onFix, onRevert } = notes({ warnings: [TOO_HOT, NO_FIX] });
    const hot = screen.getByText("300 °C is over what this filament takes.").closest<HTMLElement>(".slice-warning")!;
    expect(hot).toHaveAttribute("data-severity", "block");
    await user.click(within(hot).getByRole("button", { name: "Use 230 °C" }));
    expect(onFix).toHaveBeenCalledTimes(1);
    expect(onFix).toHaveBeenCalledWith("nozzle-over-max");
    expect(onRevert).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog")).toBeNull();

    const loose = screen.getByText("A part this tall can come loose without a brim.").closest<HTMLElement>(".slice-warning")!;
    expect(loose).toHaveAttribute("data-severity", "warn");
    expect(within(loose).queryByRole("button")).toBeNull();
    // Warnings alone bring no list and no Undo.
    expect(screen.queryByRole("list")).toBeNull();
    expect(screen.queryByRole("button", { name: /Undo/ })).toBeNull();
  });

  it("says a failed change as an alert, and what a new printer couldn't keep as notes", () => {
    notes({ error: "The printer's preset can't be read.", notes: ["Chamber temperature was left out: this printer has no heated chamber."] });
    expect(screen.getByRole("alert")).toHaveTextContent("The printer's preset can't be read.");
    expect(screen.getByText("Chamber temperature was left out: this printer has no heated chamber.")).toHaveClass("slice-note");
    expect(screen.queryByRole("list")).toBeNull();
  });

  it("reaches every button with Tab, in reading order, and each one is a plain button", async () => {
    const { user } = notes({ settings: AI, warnings: [TOO_HOT] });
    const names: string[] = [];
    for (let i = 0; i < 6; i += 1) {
      await user.tab();
      const at = document.activeElement as HTMLElement;
      expect(at.tagName).toBe("BUTTON");
      expect(at).toHaveAttribute("type", "button");
      names.push(at.getAttribute("aria-label") ?? at.textContent ?? "");
    }
    expect(names).toEqual(["Use 230 °C", "Undo Layer height", "Undo Infill", "Undo Supports", "Show all 5 changes", "Undo all"]);
  });

  it("formats plain units and renders blocking warnings ahead of notes and changed settings", () => {
    const { rows } = notes({
      warnings: [NO_FIX, TOO_HOT],
      notes: ["Skipped Elephant foot compensation: a raft is enabled."],
      settings: [
        { key: "elephantFoot", label: "Elephant foot compensation", group: "fit", value: 0.25, preset: 0.1, unit: "mm", source: "ai", why: "Joint gap is 0.25 mm." },
        { key: "partFan", label: "Part cooling fan", group: "temperature", value: 40, unit: "%", source: "user", recommended: { value: 40, why: "Capped at 40%." } },
        { key: "outerWallSpeed", label: "Outer wall speed", group: "speed", value: 80, preset: 200, unit: "mm/s", source: "ai", why: "Slower overhangs." },
      ],
    });
    expect(rows()).toEqual([
      "Elephant foot compensation 0.1 mm → 0.25 mm Joint gap is 0.25 mm.",
      "Part cooling fan 40% Set by you. AI suggests 40%.",
      "Outer wall speed 200 mm/s → 80 mm/s Slower overhangs.",
    ]);
    const block = screen.getByText("300 °C is over what this filament takes.");
    const note = screen.getByText("Skipped Elephant foot compensation: a raft is enabled.");
    const list = screen.getByRole("list");
    expect(block.compareDocumentPosition(note) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(note.compareDocumentPosition(list) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });
});

describe("SafetyWarning", () => {
  it("is the same one-click fix wherever it is shown", async () => {
    const user = userEvent.setup();
    const onFix = vi.fn<(rule: string) => void>();
    render(<SafetyWarning finding={TOO_HOT} onFix={onFix} />);
    await user.keyboard("{Tab}{Enter}");
    expect(onFix).toHaveBeenCalledWith("nozzle-over-max");
  });
});
