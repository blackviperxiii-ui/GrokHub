import type { Purpose, SliceOverrides, SupportStyle } from "./sliceApi";
import type { SettingState } from "./sessionApi";
import { OVERRIDE_FIELDS, readOverrides, type OverrideDraft, type OverrideKey, type PresetId } from "./slotMapping";

export type TrackedFieldKey = OverrideKey | "supportStyle";
export type FieldOrigin = "auto" | "edited" | "cleared";
export type FieldTracking = Record<TrackedFieldKey, FieldOrigin>;

export const TRACKED_FIELDS: readonly TrackedFieldKey[] = [
  "layerHeight",
  "walls",
  "infill",
  "outerWallSpeed",
  "supportStyle",
];

export const INITIAL_FIELD_TRACKING: FieldTracking = {
  layerHeight: "auto",
  walls: "auto",
  infill: "auto",
  outerWallSpeed: "auto",
  supportStyle: "auto",
};

export const ALL_CLEARED_TRACKING: FieldTracking = {
  layerHeight: "cleared",
  walls: "cleared",
  infill: "cleared",
  outerWallSpeed: "cleared",
  supportStyle: "cleared",
};

export function isSupportStyle(value: unknown): value is SupportStyle {
  return value === "normal" || value === "tree" || value === "organic";
}

export function releaseTrackedFields(tracking: FieldTracking, keys: readonly string[]): FieldTracking {
  const next: FieldTracking = { ...tracking };
  for (const key of TRACKED_FIELDS) {
    if (keys.includes(key)) next[key] = "auto";
  }
  return next;
}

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
 * Write only the chip's own automatic keys into the draft. Leaves user-edited,
 * user-cleared, manual, Auto-Tune, and invalid typed text on every other field alone.
 */
export function patchDraftWithChipOverrides(
  draft: OverrideDraft,
  chip: SliceOverrides,
  resolved: SliceOverrides,
  tracking?: Partial<FieldTracking>,
): OverrideDraft {
  const values = { ...draft.values };
  for (const { key } of OVERRIDE_FIELDS) {
    if (!Object.prototype.hasOwnProperty.call(chip, key)) continue;
    if (tracking?.[key] === "edited" || tracking?.[key] === "cleared") continue;
    const value = resolved[key];
    if (typeof value === "number") values[key] = String(value);
    else delete values[key];
  }
  let supportStyle = draft.supportStyle;
  if (
    Object.prototype.hasOwnProperty.call(chip, "supportStyle")
    && tracking?.supportStyle !== "edited"
    && tracking?.supportStyle !== "cleared"
  ) {
    supportStyle = isSupportStyle(resolved.supportStyle) ? resolved.supportStyle : "";
  }
  return { values, supportStyle };
}

/**
 * Update `presetSettings` on a Purpose change: cleared keys stay absent,
 * user-edited keys stay untouched (never raised to a Purpose floor), and
 * untouched chip keys recompute from the chip's originals.
 */
export function patchPresetSettingsWithChipOverrides(
  current: SliceOverrides,
  chip: SliceOverrides,
  resolved: SliceOverrides,
  tracking?: Partial<FieldTracking>,
): SliceOverrides {
  const next: SliceOverrides = { ...current };
  for (const key of TRACKED_FIELDS) {
    const origin = tracking?.[key];
    if (origin === "cleared") {
      delete next[key];
      continue;
    }
    if (origin === "edited") continue;
    if (!Object.prototype.hasOwnProperty.call(chip, key)) continue;
    if (key === "supportStyle") {
      if (isSupportStyle(resolved.supportStyle)) next.supportStyle = resolved.supportStyle;
      else delete next.supportStyle;
    } else {
      const value = resolved[key];
      if (typeof value === "number") next[key] = value;
      else delete next[key];
    }
  }
  return next;
}

/**
 * Reconcile a live synced session with the local draft and field tracking.
 * Promotes `auto` -> `edited` when the session reports `source: "user"` (e.g.
 * from Print Lab Chat or pins), never marks `ai` as user-edited, never restores
 * cleared fields, and preserves invalid typed text.
 */
export function adoptTrackedDraft(args: {
  shown: OverrideDraft;
  settings: SettingState[];
  presetSettings: SliceOverrides;
  tracking: FieldTracking;
  nozzle: number;
}): { draft: OverrideDraft; tracking: FieldTracking; trackingChanged: boolean } {
  const { shown, settings, presetSettings, tracking, nozzle } = args;
  const settingOf = (key: string) => settings.find((s) => s.key === key);
  const nextTracking: FieldTracking = { ...tracking };
  let trackingChanged = false;
  for (const key of TRACKED_FIELDS) {
    if (nextTracking[key] === "auto" && settingOf(key)?.source === "user") {
      nextTracking[key] = "edited";
      trackingChanged = true;
    }
  }

  const wrong = readOverrides(shown, nozzle).invalid;
  const values: OverrideDraft["values"] = {};
  for (const { key } of OVERRIDE_FIELDS) {
    const origin = nextTracking[key];
    const typed = shown.values[key];
    const setting = settingOf(key);
    if (origin === "cleared") continue;
    if (typed && wrong.includes(key)) {
      values[key] = typed;
      continue;
    }
    if (origin === "edited") {
      if (setting?.source === "user" && typeof setting.value === "number") {
        values[key] = typed && Number(typed) === setting.value ? typed : String(setting.value);
      } else if (typed !== undefined && typed !== "") {
        values[key] = typed;
      }
      continue;
    }
    const changed = setting && setting.source !== "preset" ? setting.value : null;
    const resolved = typeof changed === "number" ? changed : presetSettings[key];
    if (typeof resolved === "number") {
      values[key] = typed && Number(typed) === resolved ? typed : String(resolved);
    }
  }

  let supportStyle: SupportStyle | "";
  const supportOrigin = nextTracking.supportStyle;
  const supportSetting = settingOf("supportStyle");
  if (supportOrigin === "cleared") {
    supportStyle = "";
  } else if (supportOrigin === "edited") {
    if (supportSetting?.source === "user" && isSupportStyle(supportSetting.value)) {
      supportStyle = supportSetting.value;
    } else {
      supportStyle = shown.supportStyle;
    }
  } else {
    const changed = supportSetting && supportSetting.source !== "preset" ? supportSetting.value : null;
    supportStyle = isSupportStyle(changed) ? changed : (presetSettings.supportStyle ?? "");
  }

  return { draft: { values, supportStyle }, tracking: nextTracking, trackingChanged };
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
