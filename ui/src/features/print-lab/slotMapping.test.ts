import { describe, expect, it } from "vitest";
import type { SendSlot } from "./sendApi";
import { plannedSlot } from "./SendPanel";
import { applyPreset, assignSlots, calibratesByDefault, chooseSlot, draftOf, nozzleOf, readOverrides, slotNames, turnsCalibrationOff } from "./slotMapping";

const PROCESSES = [
  "0.08mm HueForge @K2", "0.12mm Detail @K2", "0.16mm Optimal @K2", "0.20mm Standard @K2",
  "0.20mm Strength @K2", "0.24mm Draft @K2", "0.28mm SuperDraft @K2",
];
const STANDARD = "0.20mm Standard @K2";

describe("slot mapping", () => {
  it("names CFS slots and extruders", () => {
    expect(slotNames("cfs", 1)).toEqual(["A1", "A2", "A3", "A4"]);
    expect(slotNames("cfs", 5).slice(4)).toEqual(["B1", "B2", "B3", "B4"]);
    expect(slotNames("extruders", 2)).toEqual(["Extruder 1", "Extruder 2", "Extruder 3", "Extruder 4"]);
  });

  it("gives each filament its own slot and swaps on a clash", () => {
    expect(assignSlots("cfs", [null, "A1", "Z9"])).toEqual(["A2", "A1", "A3"]);
    expect(chooseSlot("cfs", ["A1", "A2"], 0, "A2")).toEqual(["A2", "A1"]);
    expect(chooseSlot("cfs", ["A1", "A2"], 1, "A4")).toEqual(["A1", "A4"]);
    expect(assignSlots("cfs", [null, null, "A1"], [true, false, true])).toEqual(["Side spool", "A2", "A1"]);
    expect(chooseSlot("cfs", ["Side spool", "A1"], 0, "A1")).toEqual(["A1", "A2"]);
  });

  it("finds the printer's slot for a planned one", () => {
    const slot = (slotId: number): SendSlot => ({
      boxId: 1, slotId, label: `A${slotId + 1}`, tCode: `T1${slotId}`, state: "manual",
      mark: "", material: "PLA", name: "", color: null, percent: null, selected: false,
    });
    const slots = [slot(0), slot(1), slot(2), slot(3)];
    expect(plannedSlot(slots, "A3")?.slotId).toBe(2);
    expect(plannedSlot(slots, "Extruder 2")?.slotId).toBe(1);
    expect(plannedSlot(slots, "B1")).toBeUndefined();
    expect(plannedSlot(slots.slice(1), "Extruder 2")?.label).toBe("A2");
    expect(plannedSlot(slots.slice(1), "Extruder 1")).toBeUndefined();
  });

  it("turns calibration off whenever the checkbox shows it off", () => {
    expect(turnsCalibrationOff(["PLA"], false, null)).toBe(false);
    expect(turnsCalibrationOff(["PLA"], false, false)).toBe(true);
    expect(turnsCalibrationOff(["TPU"], false, null)).toBe(false);
    expect(turnsCalibrationOff(["PLA", "TPU"], false, null)).toBe(true);
    expect(turnsCalibrationOff(["PLA", "PLA"], true, null)).toBe(true);
  });
});

describe("presets and overrides", () => {
  it("picks a process and settings for each preset", () => {
    expect(applyPreset("quality", PROCESSES, STANDARD)).toMatchObject({
      process: "0.12mm Detail @K2", purpose: "decorative", overrides: {}, qualitySpeedCap: true,
    });
    expect(applyPreset("speed", PROCESSES, STANDARD)).toMatchObject({ process: "0.24mm Draft @K2", supports: true, overrides: { walls: 2, infill: 10 } });
    expect(applyPreset("speed", PROCESSES, STANDARD, { pip: true })).toMatchObject({ process: "0.24mm Draft @K2", supports: false, overrides: { walls: 2, infill: 10 } });
    expect(applyPreset("strong", PROCESSES, STANDARD)).toMatchObject({
      process: "0.20mm Strength @K2", purpose: "functional", overrides: { walls: 6, infill: 30 },
    });
    expect(applyPreset("support", PROCESSES, STANDARD)).toMatchObject({ process: STANDARD, supports: true, overrides: { supportStyle: "tree" } });
    expect(applyPreset("support", PROCESSES, STANDARD, { pip: true })).toMatchObject({ supports: false });
    expect(applyPreset("calibration", PROCESSES, STANDARD)).toMatchObject({ process: STANDARD, calibration: true, overrides: {} });
    expect(applyPreset("speed", ["Custom"], "Custom").process).toBe("Custom");
  });

  it("calibrates by default except for TPU or a measured pressure advance", () => {
    expect(calibratesByDefault(["PLA", "PETG", "ABS", "Reflex", "Output"], false)).toBe(true);
    for (const name of ["eSUN TPU-95A", "TPE", "Generic FLEX", "PEBA", "Soft 85A", "Soft 95a"]) {
      expect(calibratesByDefault([name], false)).toBe(false);
    }
    expect(calibratesByDefault(["PLA", "tpu"], false)).toBe(false);
    expect(calibratesByDefault(["PLA"], true)).toBe(false);
  });

  it("reads only filled overrides and flags bad ones", () => {
    expect(nozzleOf("Creality K2 Plus 0.6 nozzle")).toBe(0.6);
    expect(readOverrides(draftOf({}), 0.4)).toEqual({ overrides: {}, invalid: [] });
    expect(readOverrides({ values: { layerHeight: "0.16", walls: "3", infill: "" }, supportStyle: "normal" }, 0.4))
      .toEqual({ overrides: { layerHeight: 0.16, walls: 3, supportStyle: "normal" }, invalid: [] });
    expect(readOverrides({ values: { layerHeight: "0.5", walls: "2.5", infill: "101" }, supportStyle: "" }, 0.4).invalid)
      .toEqual(["layerHeight", "walls", "infill"]);
  });
});
