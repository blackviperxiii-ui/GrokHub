import { describe, expect, it } from "vitest";
import {
  ALL_CLEARED_TRACKING,
  INITIAL_FIELD_TRACKING,
  adoptTrackedDraft,
  clampOverridesForPurpose,
  composeChipAndPurpose,
  defaultSupportsFor,
  patchDraftWithChipOverrides,
  patchPresetSettingsWithChipOverrides,
  purposeConstraintNotes,
  releaseTrackedFields,
  resolveChipOverrides,
  resolveSupports,
} from "./composeSlicePrefs";
import { applyPreset, draftOf } from "./slotMapping";

const PROCESSES = ["0.12mm Detail @K2", "0.20mm Standard @K2", "0.24mm Draft @K2", "0.20mm Strength @K2"];
const STANDARD = "0.20mm Standard @K2";

describe("composeChipAndPurpose", () => {
  it("keeps chip then purpose: Speed overrides under Articulated raise infill and leave supports off", () => {
    const chip = applyPreset("speed", PROCESSES, STANDARD);
    const composed = composeChipAndPurpose({
      preset: "speed",
      purpose: "articulated",
      pip: false,
      overrides: chip.overrides,
      supports: null,
      chipWantsSupports: chip.supports,
    });
    expect(composed.preset).toBe("speed");
    expect(composed.purpose).toBe("articulated");
    expect(composed.supports).toBe(false);
    expect(composed.overrides).toMatchObject({ walls: 2, infill: 30 });
    expect(composed.notes).toContain("Supports stay off for Articulated");
    expect(composed.notes).toContain("Infill stays at least 30% for Articulated");
  });

  it("keeps purpose then chip: Articulated survives Support and keeps supports off", () => {
    const chip = applyPreset("support", PROCESSES, STANDARD);
    const composed = composeChipAndPurpose({
      preset: "support",
      purpose: "articulated",
      pip: false,
      overrides: chip.overrides,
      supports: null,
      chipWantsSupports: true,
    });
    expect(composed.preset).toBe("support");
    expect(composed.purpose).toBe("articulated");
    expect(composed.supports).toBe(false);
    expect(composed.overrides.supportStyle).toBe("tree");
    expect(composed.notes).toEqual(["Supports stay off for Articulated"]);
  });

  it("Support + Articulated conflict keeps supports off", () => {
    expect(resolveSupports({
      purpose: "articulated",
      pip: false,
      supports: null,
      chipWantsSupports: true,
    })).toBe(false);
    expect(purposeConstraintNotes("support", "articulated", false)).toEqual([
      "Supports stay off for Articulated",
    ]);
  });

  it("Speed + Articulated keeps supports off while still applying speed walls within floors", () => {
    const chip = applyPreset("speed", PROCESSES, STANDARD);
    expect(chip.overrides).toMatchObject({ walls: 2, infill: 10 });
    const overrides = clampOverridesForPurpose(chip.overrides, "articulated");
    expect(overrides).toMatchObject({ walls: 2, infill: 30 });
    expect(defaultSupportsFor("articulated", false)).toBe(false);
  });

  it("switching purpose keeps the chip selection and re-clamps overrides", () => {
    const chip = applyPreset("speed", PROCESSES, STANDARD);
    const withArticulated = composeChipAndPurpose({
      preset: "speed",
      purpose: "articulated",
      pip: false,
      overrides: chip.overrides,
      supports: null,
    });
    const withFunctional = composeChipAndPurpose({
      preset: withArticulated.preset,
      purpose: "functional",
      pip: false,
      overrides: chip.overrides,
      supports: null,
    });
    expect(withFunctional.preset).toBe("speed");
    expect(withFunctional.purpose).toBe("functional");
    expect(withFunctional.overrides).toMatchObject({ walls: 6, infill: 30 });
    expect(withFunctional.supports).toBe(true);
    expect(withFunctional.notes).toContain("Strength stays at Functional floors");
  });

  it("leaving a stricter Purpose recomputes from chip originals", () => {
    const chip = applyPreset("speed", PROCESSES, STANDARD);
    expect(resolveChipOverrides(chip.overrides, "functional")).toMatchObject({ walls: 6, infill: 30 });
    expect(resolveChipOverrides(chip.overrides, "standard")).toMatchObject({ walls: 2, infill: 10 });
  });

  it("Strong and Quality own their wall/infill/speed settings under Purpose floors", () => {
    const strong = applyPreset("strong", PROCESSES, STANDARD);
    expect(strong.overrides).toMatchObject({ walls: 6, infill: 30 });
    expect(resolveChipOverrides(strong.overrides, "standard")).toMatchObject({ walls: 6, infill: 30 });
    expect(resolveChipOverrides(strong.overrides, "articulated")).toMatchObject({ walls: 6, infill: 30 });

    const quality = applyPreset("quality", PROCESSES, STANDARD);
    expect(quality.overrides).toEqual({});
    expect(quality.qualitySpeedCap).toBe(true);
    expect(resolveChipOverrides(quality.overrides, "functional")).toEqual({});
  });

  it("patches only chip keys and leaves manual, Auto-Tune, and invalid draft fields alone", () => {
    const chip = applyPreset("speed", PROCESSES, STANDARD);
    const draft = {
      ...draftOf({ walls: 2, infill: 10, layerHeight: 0.16 }),
      values: {
        walls: "2",
        infill: "10",
        layerHeight: "0.16",
        outerWallSpeed: "12x",
      },
    };
    const raised = resolveChipOverrides(chip.overrides, "functional");
    const patched = patchDraftWithChipOverrides(draft, chip.overrides, raised);
    expect(patched.values).toEqual({
      walls: "6",
      infill: "30",
      layerHeight: "0.16",
      outerWallSpeed: "12x",
    });
    const restored = resolveChipOverrides(chip.overrides, "standard");
    const back = patchDraftWithChipOverrides(patched, chip.overrides, restored);
    expect(back.values).toEqual({
      walls: "2",
      infill: "10",
      layerHeight: "0.16",
      outerWallSpeed: "12x",
    });
  });

  it("skips edited and cleared numeric and supportStyle fields when patching draft and presetSettings", () => {
    const speedChip = applyPreset("speed", PROCESSES, STANDARD);
    const resolved = resolveChipOverrides(speedChip.overrides, "functional");
    const tracking = { ...INITIAL_FIELD_TRACKING, walls: "edited" as const, infill: "cleared" as const };

    const draft = patchDraftWithChipOverrides(
      { values: { walls: "4" }, supportStyle: "" },
      speedChip.overrides,
      resolved,
      tracking,
    );
    expect(draft.values).toEqual({ walls: "4" });

    const presetSettings = patchPresetSettingsWithChipOverrides(
      { walls: 4, infill: 10 },
      speedChip.overrides,
      resolved,
      tracking,
    );
    expect(presetSettings).toEqual({ walls: 4 });

    const supportChip = applyPreset("support", PROCESSES, STANDARD);
    const supportDraft = patchDraftWithChipOverrides(
      { values: {}, supportStyle: "organic" },
      supportChip.overrides,
      supportChip.overrides,
      { supportStyle: "edited" },
    );
    expect(supportDraft.supportStyle).toBe("organic");

    const clearedSupport = patchDraftWithChipOverrides(
      { values: {}, supportStyle: "" },
      supportChip.overrides,
      supportChip.overrides,
      { supportStyle: "cleared" },
    );
    expect(clearedSupport.supportStyle).toBe("");
    expect(patchPresetSettingsWithChipOverrides(
      { supportStyle: "tree" },
      supportChip.overrides,
      supportChip.overrides,
      { supportStyle: "cleared" },
    )).toEqual({});
  });

  it("releases only reverted fields back to auto", () => {
    const released = releaseTrackedFields(ALL_CLEARED_TRACKING, ["walls", "supportStyle", "nozzleTemp"]);
    expect(released).toEqual({
      layerHeight: "cleared",
      walls: "auto",
      infill: "cleared",
      outerWallSpeed: "cleared",
      supportStyle: "auto",
    });
  });

  it("adoptTrackedDraft preserves clears and invalid text, promotes user source, and ignores ai source for tracking", () => {
    const result = adoptTrackedDraft({
      shown: { values: { outerWallSpeed: "999", walls: "4" }, supportStyle: "organic" },
      settings: [
        { key: "walls", label: "Walls", group: "strength", value: 4, source: "user" },
        { key: "infill", label: "Infill", group: "strength", value: 25, source: "ai" },
        { key: "layerHeight", label: "Layer height", group: "quality", value: 0.12, source: "user" },
        { key: "supportStyle", label: "Support style", group: "supports", value: "organic", source: "user" },
      ],
      presetSettings: { infill: 10, supportStyle: "tree" },
      tracking: {
        layerHeight: "cleared",
        walls: "auto",
        infill: "auto",
        outerWallSpeed: "edited",
        supportStyle: "edited",
      },
      nozzle: 0.4,
    });
    expect(result.trackingChanged).toBe(true);
    expect(result.tracking).toEqual({
      layerHeight: "cleared",
      walls: "edited",
      infill: "auto",
      outerWallSpeed: "edited",
      supportStyle: "edited",
    });
    expect(result.draft).toEqual({
      values: {
        walls: "4",
        infill: "25",
        outerWallSpeed: "999",
      },
      supportStyle: "organic",
    });
  });

  it("adoptTrackedDraft keeps cleared fields across ordinary sync but adopts explicit later changes", () => {
    const baseTracking = {
      ...INITIAL_FIELD_TRACKING,
      walls: "cleared" as const,
      infill: "cleared" as const,
      supportStyle: "cleared" as const,
    };

    // Ordinary sync with preset defaults, unchanged AI value, and user->ai fallback stays cleared.
    const ordinary = adoptTrackedDraft({
      shown: { values: {}, supportStyle: "" },
      previousSettings: [
        { key: "walls", label: "Walls", group: "strength", value: 4, source: "user" },
        { key: "infill", label: "Infill", group: "strength", value: 25, source: "ai" },
        { key: "supportStyle", label: "Support style", group: "supports", value: null, source: "preset" },
      ],
      settings: [
        { key: "walls", label: "Walls", group: "strength", value: 3, source: "ai" },
        { key: "infill", label: "Infill", group: "strength", value: 25, source: "ai" },
        { key: "supportStyle", label: "Support style", group: "supports", value: null, source: "preset" },
      ],
      presetSettings: {},
      tracking: baseTracking,
      nozzle: 0.4,
    });
    expect(ordinary.tracking).toEqual(baseTracking);
    expect(ordinary.draft).toEqual({ values: {}, supportStyle: "" });

    // Explicit releaseKeys adopts newly applied AI proposal and pin values.
    const released = adoptTrackedDraft({
      shown: { values: {}, supportStyle: "" },
      settings: [
        { key: "walls", label: "Walls", group: "strength", value: 5, source: "ai" },
        { key: "infill", label: "Infill", group: "strength", value: 35, source: "user", pinned: true },
        { key: "supportStyle", label: "Support style", group: "supports", value: "organic", source: "ai" },
      ],
      presetSettings: {},
      tracking: baseTracking,
      nozzle: 0.4,
      releaseKeys: ["walls", "infill", "supportStyle"],
    });
    expect(released.trackingChanged).toBe(true);
    expect(released.tracking).toEqual({
      ...INITIAL_FIELD_TRACKING,
      walls: "auto",
      infill: "edited",
      supportStyle: "auto",
    });
    expect(released.draft).toEqual({
      values: { walls: "5", infill: "35" },
      supportStyle: "organic",
    });

    // adoptClearedNonPreset (Auto-Tune) adopts non-preset values on cleared fields.
    const tuned = adoptTrackedDraft({
      shown: { values: {}, supportStyle: "" },
      settings: [
        { key: "walls", label: "Walls", group: "strength", value: 4, source: "ai" },
        { key: "infill", label: "Infill", group: "strength", value: 15, source: "preset" },
      ],
      presetSettings: {},
      tracking: { ...INITIAL_FIELD_TRACKING, walls: "cleared", infill: "cleared" },
      nozzle: 0.4,
      adoptClearedNonPreset: true,
    });
    expect(tuned.tracking.walls).toBe("auto");
    expect(tuned.tracking.infill).toBe("cleared");
    expect(tuned.draft.values).toEqual({ walls: "4" });

    // Transition compared to previousSettings (preset->ai, preset->user, ai->new ai, user->user pin) adopts.
    const transitioned = adoptTrackedDraft({
      shown: { values: {}, supportStyle: "" },
      previousSettings: [
        { key: "layerHeight", label: "Layer height", group: "quality", value: 0.2, source: "preset" },
        { key: "walls", label: "Walls", group: "strength", value: 2, source: "preset" },
        { key: "infill", label: "Infill", group: "strength", value: 15, source: "ai" },
        { key: "outerWallSpeed", label: "Outer wall speed", group: "speed", value: 80, source: "user", pinned: false },
      ],
      settings: [
        { key: "layerHeight", label: "Layer height", group: "quality", value: 0.12, source: "ai" },
        { key: "walls", label: "Walls", group: "strength", value: 6, source: "user", pinned: true },
        { key: "infill", label: "Infill", group: "strength", value: 30, source: "ai" },
        { key: "outerWallSpeed", label: "Outer wall speed", group: "speed", value: 80, source: "user", pinned: true },
      ],
      presetSettings: {},
      tracking: {
        layerHeight: "cleared",
        walls: "cleared",
        infill: "cleared",
        outerWallSpeed: "cleared",
        supportStyle: "auto",
      },
      nozzle: 0.4,
    });
    expect(transitioned.tracking).toEqual({
      layerHeight: "auto",
      walls: "edited",
      infill: "auto",
      outerWallSpeed: "edited",
      supportStyle: "auto",
    });
    expect(transitioned.draft.values).toEqual({
      layerHeight: "0.12",
      walls: "6",
      infill: "30",
      outerWallSpeed: "80",
    });
  });

  it("adoptTrackedDraft releases edited tracking when session source stops being user", () => {
    const result = adoptTrackedDraft({
      shown: {
        values: { walls: "6", infill: "40", outerWallSpeed: "999" },
        supportStyle: "organic",
      },
      settings: [
        { key: "walls", label: "Walls", group: "strength", value: 3, source: "ai" },
        { key: "infill", label: "Infill", group: "strength", value: 15, source: "preset" },
        { key: "outerWallSpeed", label: "Outer wall speed", group: "speed", value: 100, source: "preset" },
        { key: "supportStyle", label: "Support style", group: "supports", value: "tree", source: "ai" },
      ],
      presetSettings: {},
      tracking: {
        layerHeight: "auto",
        walls: "edited",
        infill: "edited",
        outerWallSpeed: "edited",
        supportStyle: "edited",
      },
      nozzle: 0.4,
    });
    expect(result.trackingChanged).toBe(true);
    expect(result.tracking).toEqual({
      layerHeight: "auto",
      walls: "auto",
      infill: "auto",
      outerWallSpeed: "edited",
      supportStyle: "auto",
    });
    expect(result.draft).toEqual({
      values: {
        walls: "3",
        outerWallSpeed: "999",
      },
      supportStyle: "tree",
    });
  });

  it("print-in-place keeps supports off when Support is selected", () => {
    const composed = composeChipAndPurpose({
      preset: "support",
      purpose: "standard",
      pip: true,
      overrides: { supportStyle: "tree" },
      supports: null,
      chipWantsSupports: true,
    });
    expect(composed.supports).toBe(false);
    expect(composed.purpose).toBe("standard");
    expect(composed.notes).toEqual(["Supports stay off for print-in-place"]);
  });

  it("manual supports override still wins over Purpose default", () => {
    expect(resolveSupports({
      purpose: "articulated",
      pip: false,
      supports: true,
      chipWantsSupports: false,
    })).toBe(true);
  });
});
