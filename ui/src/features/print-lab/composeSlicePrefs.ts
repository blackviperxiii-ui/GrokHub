import type { Purpose, SliceOverrides } from "./sliceApi";
import { OVERRIDE_FIELDS, type OverrideDraft, type PresetId } from "./slotMapping";

/** Purpose floors layered over chip overrides. Matches print3d Purpose::at_least. */
const PURPOSE_FLOORS: Record<Purpose, { walls?: number; infill?: number }> = {
  standard: {},
  decorative: {},
  functional: { walls: 6, infill: 30 },
  articulated: { infill: 30 },
};

/** Default supports after chip then Purpose (and print-in-place) constraints. */
export function defaultSupportsFor(purpose: Purpose, pip: boolean): boolean {
  return purpose !== "articulated" && !pip;
}

/** Raise chip override numbers that sit under Purpose floors. Leaves unset keys alone. */
export function clampOverridesForPurpose(overrides: SliceOverrides, purpose: Purpose): SliceOverrides {
  const floors = PURPOSE_FLOORS[purpose];
  const next: SliceOverrides = { ...overrides };
  if (floors.walls !== undefined && next.walls !== undefined && next.walls < floors.walls) {
    next.walls = floors.walls;
  }
  if (floors.infill !== undefined && next.infill !== undefined && next.infill < floors.infill) {
    next.infill = floors.infill;
  }
  return next;
}

/**
 * Resolved supports when the person has not overridden the checkbox.
 * Chip preference applies first; Purpose / PIP safety then forces supports off.
 */
export function resolveSupports(args: {
  purpose: Purpose;
  pip: boolean;
  /** Explicit checkbox; null follows the composed default. */
  supports: boolean | null;
  /** What the priority chip would prefer when supports follow defaults. */
  chipWantsSupports?: boolean;
}): boolean {
  if (args.supports !== null) return args.supports;
  if (!defaultSupportsFor(args.purpose, args.pip)) return false;
  return args.chipWantsSupports ?? true;
}

/** Non-blocking notes when a priority chip fights Purpose safety constraints. */
export function purposeConstraintNotes(preset: PresetId | null, purpose: Purpose, pip: boolean): string[] {
  if (preset === null) return [];
  const notes: string[] = [];
  const supportsLocked = purpose === "articulated" || pip;
  if (supportsLocked && (preset === "support" || preset === "speed")) {
    if (purpose === "articulated") notes.push("Supports stay off for Articulated");
    else notes.push("Supports stay off for print-in-place");
  }
  if (purpose === "functional" && preset === "speed") {
    notes.push("Strength stays at Functional floors");
  }
  if (purpose === "articulated" && preset === "speed") {
    notes.push("Infill stays at least 30% for Articulated");
  }
  return notes;
}

/** Chip originals under Purpose floors. Always start from the chip, never from the draft. */
export function resolveChipOverrides(chip: SliceOverrides, purpose: Purpose): SliceOverrides {
  return clampOverridesForPurpose(chip, purpose);
}

/**
 * Write only the chip's own keys into the draft. Leaves manual edits, Auto-Tune
 * values, and invalid typed text on every other field alone.
 */
export function patchDraftWithChipOverrides(
  draft: OverrideDraft,
  chip: SliceOverrides,
  resolved: SliceOverrides,
): OverrideDraft {
  const values = { ...draft.values };
  for (const { key } of OVERRIDE_FIELDS) {
    if (!Object.prototype.hasOwnProperty.call(chip, key)) continue;
    const value = resolved[key];
    if (typeof value === "number") values[key] = String(value);
    else delete values[key];
  }
  let supportStyle = draft.supportStyle;
  if (Object.prototype.hasOwnProperty.call(chip, "supportStyle")) {
    supportStyle = typeof resolved.supportStyle === "string" ? resolved.supportStyle : "";
  }
  return { values, supportStyle };
}

/** Chip adjustments then Purpose floors. Selections themselves are not changed here. */
export function composeChipAndPurpose(args: {
  preset: PresetId | null;
  purpose: Purpose;
  pip: boolean;
  overrides: SliceOverrides;
  supports: boolean | null;
  chipWantsSupports?: boolean;
}): {
  purpose: Purpose;
  preset: PresetId | null;
  overrides: SliceOverrides;
  supports: boolean;
  notes: string[];
} {
  return {
    purpose: args.purpose,
    preset: args.preset,
    overrides: resolveChipOverrides(args.overrides, args.purpose),
    supports: resolveSupports({
      purpose: args.purpose,
      pip: args.pip,
      supports: args.supports,
      chipWantsSupports: args.chipWantsSupports,
    }),
    notes: purposeConstraintNotes(args.preset, args.purpose, args.pip),
  };
}
