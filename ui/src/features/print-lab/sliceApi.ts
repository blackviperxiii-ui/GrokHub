import { call, subscribe } from "../../transport";
import type { WasteReduction } from "./sendApi";
import type { SettingGroup, SettingValue } from "./sessionApi";
import type { BuildVolume } from "./volume";

export interface SlicerCatalog {
  defaultMachine: string;
  /** The slicer chosen in Settings. */
  slicer: string;
  slicerInstalled: boolean;
  /** Why this computer can't get that slicer, and which one to pick. */
  slicerProblem: string | null;
  /** `machines` holds one exact preset name per nozzle. */
  printers: { model: string; machines: string[] }[];
  /** Every setting in its eight groups, with what each one takes. */
  settings?: SettingGroup[];
  /** Preset files the person added that couldn't be read, and why. */
  problems?: string[];
}

export interface FilamentOption {
  name: string;
  material: string;
  /** Whether this material starts with a brim. */
  brim: boolean;
}

/** What fits one printer and nozzle. `process` and `filament` are where the pickers start. */
export interface SlicerOptions {
  processes: string[];
  filaments: FilamentOption[];
  process: string | null;
  filament: string | null;
  volume?: BuildVolume | null;
  /** Whether every slot feeds from a CFS, whatever it is called. */
  hasCfs?: boolean;
}

export type Purpose = "standard" | "decorative" | "functional" | "articulated";

export type SupportStyle = "normal" | "tree" | "organic";

/** Settings changed by hand. One left out keeps the process's own. */
export interface SliceOverrides {
  layerHeight?: number;
  walls?: number;
  infill?: number;
  outerWallSpeed?: number;
  supportStyle?: SupportStyle;
  /** Every other setting, by its key. */
  [key: string]: SettingValue | undefined;
}

/** One model on the plate. `matrix` is a row-vector 3MF transform onto the bed. */
export interface PlacedModel {
  model: string;
  matrix: number[];
  /** From 1. Left out keeps what the file says. */
  filament?: number;
}

export interface SliceRequest {
  model: string;
  machine: string;
  process: string;
  printer?: string;
  filaments: { spoolId?: string; name: string; pressureAdvance: number | null }[];
  purpose: Purpose;
  supports: boolean;
  brim: boolean;
  waste?: WasteReduction;
  /** Download the slicer first when it is missing. */
  install: boolean;
  layout?: PlacedModel[];
  overrides?: SliceOverrides;
  /** Cap outer wall speed at 80 mm/s in Rust without raising slower profiles. */
  qualitySpeedCap?: boolean;
  /** The printer slot of each filament, in the same order. */
  slots?: string[];
  /** The material the printer reports in each of them, empty when unknown. */
  loaded?: string[];
  keepSlots?: boolean;
  skipCalibration?: boolean;
  /** Optional AI review id to link accepted decisions to the sliced job. */
  reviewId?: string;
}

export interface SettingRepair {
  key: string;
  label: string;
  oldValue: string;
  newValue: string;
  reason: string;
}

export type SliceState =
  | { state: "running"; percent: number | null; message: string }
  | {
      state: "done";
      /** The slicer's name. */
      slicer: string;
      saved: string;
      /** Where the saved file is on this computer. */
      path: string;
      predictionS: number | null;
      /** One count per plate. */
      layers: number[];
      totalGrams: number | null;
      /** In the currency of the filament presets' prices. */
      cost: number | null;
      filaments: {
        number: number;
        name: string | null;
        material: string | null;
        color: string | null;
        grams: number | null;
        lengthM: number | null;
        slot?: string;
      }[];
      calibration: boolean;
      keepSlots?: boolean;
      repairNote?: string;
      repairs?: SettingRepair[];
    }
  | { state: "failed"; error: string; details?: string }
  | { state: "stopped" };

export type SliceJob = { id: number; model: string } & SliceState;

export function slicerCatalog(): Promise<SlicerCatalog> {
  return call<SlicerCatalog>("print_lab_slicer_catalog");
}

export function slicerOptions(machine: string): Promise<SlicerOptions> {
  return call<SlicerOptions>("print_lab_slicer_options", { machine });
}

export function sliceStart(request: SliceRequest): Promise<SliceJob> {
  return call<SliceJob>("print_lab_slice_start", { request });
}

/** The newest slice since the app started, or null before the first one. */
export function sliceStatus(): Promise<SliceJob | null> {
  return call<SliceJob | null>("print_lab_slice_status");
}

/** Hear about the newest slice each time its progress or state changes. */
export function onSliceProgress(handler: (job: SliceJob) => void): Promise<() => void> {
  return subscribe<SliceJob>("print-lab://slice-progress", handler);
}

export function sliceCancel(id: number): Promise<void> {
  return call<void>("print_lab_slice_cancel", { id });
}
