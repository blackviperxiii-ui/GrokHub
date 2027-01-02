import { FILAMENT_COLORS } from "./gcodeAnalysis";
import { SIDE_SPOOL } from "./sessionApi";
import type { FilamentOption, Purpose, SliceOverrides, SupportStyle } from "./sliceApi";

export type SlotSystem = "cfs" | "extruders";

export const SLOT_SYSTEMS: { id: SlotSystem; label: string }[] = [
  { id: "cfs", label: "CFS slots" },
  { id: "extruders", label: "Multi-extruder" },
];

/** The colour that tells one of the job's filaments apart on the plate. */
export function filamentColor(index: number): string {
  return FILAMENT_COLORS[index % FILAMENT_COLORS.length];
}

/** The name of a CFS slot, such as `A1`, from its box and place counted from 0. */
export function slotLabel(unitIndex: number, slotId: number): string {
  const letter = unitIndex < 26 ? String.fromCharCode(65 + unitIndex) : `Box ${unitIndex + 1} `;
  return `${letter}${slotId + 1}`;
}

/** The CFS slot a slot name stands for on a CFS printer: `Extruder 5` is `B1`. */
export function cfsSlot(slot: string): string {
  const found = /^Extruder (\d+)$/.exec(slot);
  const index = found ? Number(found[1]) - 1 : -1;
  return index < 0 ? slot : slotLabel(Math.floor(index / 4), index % 4);
}

/** The slots a printer of this kind offers for `count` filaments. */
export function slotNames(system: SlotSystem, count: number): string[] {
  switch (system) {
    case "cfs": {
      const boxes = Math.max(1, Math.ceil(count / 4));
      return Array.from({ length: boxes * 4 }, (_, i) => slotLabel(Math.floor(i / 4), i % 4));
    }
    case "extruders":
      return Array.from({ length: Math.max(4, count) }, (_, i) => `Extruder ${i + 1}`);
    default: {
      const never: never = system;
      return never;
    }
  }
}

/** Whether a material is too soft for a CFS. */
export function isSoft(material: string): boolean {
  return material.split(/[^\p{L}\p{N}]+/u).some((token) => /^(TPU|TPE|FLEX|PEBA|NINJAFLEX|7[0-9]A|8[0-9]A|9[0-8]A)$/i.test(token));
}

/** Each filament's slot: the one chosen for it, or the next free one. A soft
 * one goes to the side spool unless the person chose a slot for it. Leave
 * `soft` out for a printer without a CFS. `names` are the slots there are. */
export function assignSlots(system: SlotSystem, chosen: (string | null)[], soft: boolean[] = [], names = slotNames(system, chosen.length)): string[] {
  const taken = new Set<string>();
  const kept = chosen.map((slot, i) => {
    if (slot === SIDE_SPOOL || (slot === null && soft[i])) return SIDE_SPOOL;
    if (slot === null || !names.includes(slot) || taken.has(slot)) return null;
    taken.add(slot);
    return slot;
  });
  return kept.map((slot) => {
    if (slot !== null) return slot;
    const free = names.find((name) => !taken.has(name)) ?? names[0];
    taken.add(free);
    return free;
  });
}

/** Give one filament a slot, swapping with the filament that had it. */
export function chooseSlot(system: SlotSystem, chosen: (string | null)[], index: number, slot: string, names = slotNames(system, chosen.length)): string[] {
  const slots: (string | null)[] = assignSlots(system, chosen, [], names);
  const other = slot === SIDE_SPOOL ? -1 : slots.indexOf(slot);
  if (other >= 0) slots[other] = slots[index] === SIDE_SPOOL ? null : slots[index];
  slots[index] = slot;
  return assignSlots(system, slots, [], names);
}

/** Whether the printer calibrates before the print unless told otherwise. */
export function calibratesByDefault(materials: string[], measured: boolean): boolean {
  return !measured && !materials.some(isSoft);
}

/** Whether a slice has to turn calibration off. With several filaments the
 * slicer only looks at the ones used, so one that turns it off asks outright. */
export function turnsCalibrationOff(materials: string[], measured: boolean, chosen: boolean | null): boolean {
  if (calibratesByDefault(materials, measured)) return chosen === false;
  return materials.length > 1;
}

export function materialOf(options: FilamentOption[], name: string): string {
  return options.find((o) => o.name === name)?.material ?? "";
}

export type PresetId = "quality" | "speed" | "strong" | "support" | "calibration";

export interface SlicePreset {
  process: string;
  purpose: Purpose;
  supports: boolean;
  overrides: SliceOverrides;
  /** Cap outer wall speed at 80 mm/s in Rust without raising slower profiles. */
  qualitySpeedCap?: boolean;
  /** Null follows the material. */
  calibration: boolean | null;
}

export const PRESETS: { id: PresetId; label: string; hint: string }[] = [
  { id: "quality", label: "Quality", hint: "Thinner layers and slower visible walls." },
  { id: "speed", label: "Speed", hint: "Thicker layers, two walls and light infill." },
  { id: "strong", label: "Strong", hint: "Six walls and 30% infill." },
  { id: "support", label: "Support", hint: "Tree supports for overhangs." },
  { id: "calibration", label: "Calibration", hint: "Standard layers with the printer's calibration on." },
];

function layerOf(process: string): number | null {
  const found = /^(\d*\.?\d+)\s*mm/i.exec(process);
  return found ? Number(found[1]) : null;
}

/** The process nearest a layer height, preferring one whose name says `word`. */
function nearest(processes: string[], fallback: string, height: number, word: RegExp): string {
  const sized = processes.flatMap((name) => {
    const layer = layerOf(name);
    return layer === null ? [] : [{ name, layer }];
  });
  const named = sized.filter((p) => word.test(p.name));
  const pool = named.length > 0 ? named : sized.filter((p) => !/hueforge/i.test(p.name));
  const best = [...pool].sort((a, b) => Math.abs(a.layer - height) - Math.abs(b.layer - height))[0];
  return best?.name ?? fallback;
}

export function applyPreset(
  id: PresetId,
  processes: string[],
  standard: string,
  opts?: { pip?: boolean },
): SlicePreset {
  const base = standard || processes[0] || "";
  const layer = layerOf(base) ?? 0.2;
  const supports = opts?.pip ? false : true;
  const plain: SlicePreset = {
    process: base, purpose: "standard", supports, overrides: {}, qualitySpeedCap: false, calibration: null,
  };
  switch (id) {
    case "quality":
      // Thinner layers come from the detail process; slower walls are capped
      // in Rust (<= 80 mm/s) so slow printers are never sped up.
      return {
        ...plain,
        process: nearest(processes, base, layer * 0.6, /\b(detail|optimal|fine|high quality)\b/i),
        purpose: "decorative",
        qualitySpeedCap: true,
      };
    case "speed":
      return { ...plain, process: nearest(processes, base, layer * 1.2, /\b(draft|speed|fast)\b/i), overrides: { walls: 2, infill: 10 } };
    case "strong":
      // Own walls/infill so Strong still applies when Purpose stays independent.
      return {
        ...plain,
        process: nearest(processes, base, layer, /strength/i),
        purpose: "functional",
        overrides: { walls: 6, infill: 30 },
      };
    case "support":
      return { ...plain, supports: opts?.pip ? false : true, overrides: { supportStyle: "tree" } };
    case "calibration":
      return { ...plain, calibration: true };
    default: {
      const never: never = id;
      return never;
    }
  }
}

export type OverrideKey = "layerHeight" | "walls" | "infill" | "outerWallSpeed";

export const OVERRIDE_FIELDS: { key: OverrideKey; label: string; min: number; max: number; whole?: boolean }[] = [
  { key: "layerHeight", label: "Layer height (mm)", min: 0.04, max: 1 },
  { key: "walls", label: "Walls", min: 1, max: 20, whole: true },
  { key: "infill", label: "Infill (%)", min: 0, max: 100 },
  { key: "outerWallSpeed", label: "Outer wall speed (mm/s)", min: 5, max: 600 },
];

export interface OverrideDraft {
  values: Partial<Record<OverrideKey, string>>;
  supportStyle: SupportStyle | "";
}

export function draftOf(overrides: SliceOverrides): OverrideDraft {
  const values: OverrideDraft["values"] = {};
  for (const { key } of OVERRIDE_FIELDS) {
    const value = overrides[key];
    if (value !== undefined) values[key] = String(value);
  }
  return { values, supportStyle: overrides.supportStyle ?? "" };
}

/** The nozzle's width from a machine name such as `… 0.4 nozzle`. */
export function nozzleOf(machine: string): number {
  const found = /(\d*\.?\d+)\s*nozzle/i.exec(machine);
  return found ? Number(found[1]) : 0.4;
}

export function readOverrides(draft: OverrideDraft, nozzle: number): { overrides: SliceOverrides; invalid: OverrideKey[] } {
  const overrides: SliceOverrides = {};
  const invalid: OverrideKey[] = [];
  for (const field of OVERRIDE_FIELDS) {
    const text = draft.values[field.key]?.trim() ?? "";
    if (text === "") continue;
    const value = Number(text);
    const max = field.key === "layerHeight" ? nozzle : field.max;
    if (!Number.isFinite(value) || value < field.min || value > max || (field.whole && !Number.isInteger(value))) {
      invalid.push(field.key);
    } else {
      overrides[field.key] = value;
    }
  }
  if (draft.supportStyle) overrides.supportStyle = draft.supportStyle;
  return { overrides, invalid };
}
