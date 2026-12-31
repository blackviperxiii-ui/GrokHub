import { call, subscribe } from "../../transport";
import type { PlacedModel, Purpose, SliceOverrides } from "./sliceApi";
import type { WasteReduction } from "./sendApi";

/** Where TPU feeds from, since the CFS can't take it. */
export const SIDE_SPOOL = "Side spool";

export type SettingValue = boolean | number | string | { z: number; filament: number }[];

/** What is picked on the Slicer tab before any single setting is changed. */
export interface SessionSelection {
  model: string | null;
  plate: PlacedModel[];
  /** Which plate of a multi-plate 3MF Auto-Tune measures (0-based). */
  selectedPlate?: number | null;
  machine: string;
  /** The saved printer that matches, so its spools can be looked up. */
  printer: string | null;
  process: string;
  preset: string | null;
  /** What that Print Lab preset sets on top of the process. */
  presetSettings: SliceOverrides;
  purpose: Purpose;
  supports: boolean;
  brim: boolean;
  waste: WasteReduction;
  filaments: { spoolId?: string; name: string; pressureAdvance: number | null; slot: string | null; loaded: string | null; color: string | null }[];
  /** Whether the person picked the slots. */
  keepSlots: boolean;
}

export interface SettingState {
  key: string;
  label: string;
  group: string;
  value: SettingValue | null;
  source: "preset" | "ai" | "user";
  why?: string;
  preset?: SettingValue;
  /** The AI's value under one the person set. */
  recommended?: { value: SettingValue; why: string };
  /** Display unit for numeric settings (for example `mm`, `%`, `mm/s`). */
  unit?: string;
  /** Per-filament effective values when they differ across slots. */
  perFilament?: (SettingValue | null)[];
}

export interface SafetyFinding {
  rule: string;
  severity: "block" | "warn";
  settings: string[];
  message: string;
  fix?: { label: string; settings: Record<string, SettingValue | null>; sideSpool?: number[] };
}

export interface Orientation {
  /** Direction in the measured pose to put on the bed. */
  normal: [number, number, number];
  turnOnBed?: boolean;
  reductionPct: number;
}

/** What the app measured on the plate. */
export interface ModelAnalysis {
  sizeMm: [number, number, number];
  fitsBed: boolean | null;
  fitsBedRotated?: boolean | null;
  bodies: number;
  floatingBodies?: number;
  overhangs: { steepestDeg: number; unsupportedAreaMm2: number; orientation?: Orientation };
  bridges?: { count: number; longestMm: number };
  stance: { heightToBase: number };
  thin: { thinnestWallMm: number | null; thinnestPinMm?: number | null };
  meshIssues?: { openEdges: number; nonManifoldEdges: number };
  joints: {
    printInPlace: boolean;
    tightestGapMm?: number | null;
    bedIslands?: number;
    smallestLayer1GapMm?: number | null;
    articulated?: boolean;
  };
}

/** What the printer and nozzle can do. */
export interface PrinterCapabilities {
  hasCfs: boolean;
  hasCalibrationToggle: boolean;
  hasChamberTemp: boolean;
  hasAuxFan: boolean;
  /** Softest Shore A this printer accepts without a soft-TPU warning. */
  softTpuMinShoreA?: number | null;
}

/** What a setting takes. */
export type SettingKind =
  | { type: "number"; min: number; max: number; whole: boolean; unit: string }
  | { type: "toggle" }
  | { type: "choice"; choices: { value: string; label: string }[] }
  | { type: "bands" };

export interface SettingGroup {
  group: string;
  label: string;
  settings: { key: string; label: string; kind: SettingKind }[];
}

export type TuneGoal = "balanced" | "quality" | "speed" | "strength" | "articulated";

/** What one Auto-Tune did. */
export interface TuneReport {
  applied: { key: string; label: string; why: string }[];
  /** Settings left as the person set them. */
  keptUser: { key: string; label: string }[];
  adjusted: string[];
  /** What past prints with these filaments taught. */
  learned?: string[];
}

export interface SlicerSession {
  pins?: string[];
  invalidPins?: Record<string, string>;
  saveError?: string | null;
  recall?: { notes: string[]; skipped: string[]; measuredPa: boolean };
  /** Goes up with every change. */
  revision: number;
  machine: string;
  filaments: SessionSelection["filaments"];
  settings: SettingState[];
  warnings: SafetyFinding[];
  capabilities?: PrinterCapabilities;
  analysis?: ModelAnalysis;
  analysisError?: string;
}

export interface SessionReply {
  state: SlicerSession;
  /** Settings a new printer couldn't keep. */
  notes?: string[];
  /** What an edit made unsafe. */
  warnings?: SafetyFinding[];
  tuned?: TuneReport;
}

export function sessionSync(selection: SessionSelection): Promise<SessionReply> {
  return call<SessionReply>("print_lab_session_sync", { selection });
}

/** `null` lets go of a setting. */
export function sessionEdit(edits: Record<string, SettingValue | null>, pin?: string): Promise<SessionReply> {
  return call<SessionReply>("print_lab_session_edit", { edits, pin });
}

/** Measure the plate and put the AI's settings in. What the person set stays. */
export function sessionTune(goal: TuneGoal): Promise<SessionReply> {
  return call<SessionReply>("print_lab_session_tune", { goal });
}

/** Says which tab is open, so the AI knows what the person looks at. */
export function sessionTab(tab: string): Promise<void> {
  return call<void>("print_lab_session_tab", { tab });
}

/** Says which model is picked while the Slicer tab is closed, so the AI tunes that one. */
export function sessionModel(model: string): Promise<void> {
  return call<void>("print_lab_session_model", { model });
}

/** Undo some settings, or all of them, back to the AI's value or the preset's. */
export function sessionRevert(keys: string[] | null, to: "ai" | "preset"): Promise<SessionReply> {
  return call<SessionReply>("print_lab_session_revert", { keys, to });
}

/** Make the change a warning suggests. */
export function sessionFix(rule: string): Promise<SessionReply> {
  return call<SessionReply>("print_lab_session_fix", { rule });
}

/** Hear about every change by the person or the AI. */
export function onSessionChange(handler: (state: SlicerSession) => void): Promise<() => void> {
  return subscribe<SlicerSession>("print-lab://slicer-session", handler);
}
