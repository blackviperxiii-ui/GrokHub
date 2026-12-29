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
  machine: string;
  process: string;
  preset: string | null;
  /** What that Print Lab preset sets on top of the process. */
  presetSettings: SliceOverrides;
  purpose: Purpose;
  supports: boolean;
  brim: boolean;
  waste: WasteReduction;
  filaments: { name: string; pressureAdvance: number | null; slot: string | null; loaded: string | null }[];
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
}

export interface SafetyFinding {
  rule: string;
  severity: "block" | "warn";
  settings: string[];
  message: string;
  fix?: { label: string; settings: Record<string, SettingValue | null>; sideSpool?: number[] };
}

export interface SlicerSession {
  /** Goes up with every change. */
  revision: number;
  machine: string;
  filaments: SessionSelection["filaments"];
  settings: SettingState[];
  warnings: SafetyFinding[];
  analysisError?: string;
}

export interface SessionReply {
  state: SlicerSession;
  /** Settings a new printer couldn't keep. */
  notes?: string[];
  /** What an edit made unsafe. */
  warnings?: SafetyFinding[];
}

export function sessionSync(selection: SessionSelection): Promise<SessionReply> {
  return call<SessionReply>("print_lab_session_sync", { selection });
}

/** `null` lets go of a setting. */
export function sessionEdit(edits: Record<string, SettingValue | null>): Promise<SessionReply> {
  return call<SessionReply>("print_lab_session_edit", { edits });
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
