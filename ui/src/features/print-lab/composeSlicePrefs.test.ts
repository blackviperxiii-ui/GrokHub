import { describe, expect, it } from "vitest";
import {
  clampOverridesForPurpose,
  composeChipAndPurpose,
  defaultSupportsFor,
  purposeConstraintNotes,
  resolveSupports,
} from "./composeSlicePrefs";
import { applyPreset } from "./slotMapping";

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
