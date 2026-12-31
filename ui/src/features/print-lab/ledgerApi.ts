import { call, callBytes } from "../../transport";

/** A CFS box and slot, by the printer's own numbers. `slotId` counts from 0. */
export interface SlotAt {
  boxId: number;
  slotId: number;
}

/** How a spool's RFID tag compares with the ledger. */
export type SpoolTag =
  /** Nothing on a printer weighs it; only counted prints do. */
  | { kind: "byHand" }
  /** Its slot holds something else now. `material` is empty for an empty slot. */
  | { kind: "moved"; material: string }
  | { kind: "percent"; percent: number }
  | { kind: "grams"; percent: number; grams: number; off: boolean };

export type RatingSource = "user" | "vision";

export type Outcome =
  | "great"
  | "stringing"
  | "adhesion"
  | "supportMarks"
  | "warping"
  | "fusedJoints"
  | "poorOverhangs"
  | "underExtrusion"
  | "overExtrusion"
  | "layerShift"
  | "spaghetti";

export const OUTCOMES: { id: Outcome; label: string }[] = [
  { id: "great", label: "Great" },
  { id: "stringing", label: "Stringing" },
  { id: "adhesion", label: "Adhesion issue" },
  { id: "supportMarks", label: "Support marks" },
  { id: "warping", label: "Warping" },
  { id: "fusedJoints", label: "Fused joints" },
  { id: "poorOverhangs", label: "Poor overhangs" },
  { id: "underExtrusion", label: "Under-extrusion" },
  { id: "overExtrusion", label: "Over-extrusion" },
  { id: "layerShift", label: "Layer shift" },
  { id: "spaghetti", label: "Spaghetti" },
];

/** Each edit replaces only one printer/nozzle pair. Empty values clear it. */
export interface Measurement {
  material: string;
  printer: string;
  nozzle: number;
  pressureAdvance?: number | null;
  flowRatio?: number | null;
  maxVolumetricSpeed?: number | null;
  shrinkagePct?: number | null;
  shrinkageZPct?: number | null;
}

export interface Calibration extends Measurement {
  measuredAtMs: number;
  paSource?: "userMeasured" | "calibrationTest" | "unknown" | null;
  sizeUnit?: "measuredPercent" | "unknown" | null;
}

export interface Spool {
  calibrations?: Calibration[];
  id: string;
  name: string;
  vendor: string;
  material: string;
  /** `#rrggbb`, or empty. */
  color: string;
  /** Filament left. */
  grams: number;
  /** Filament when full. */
  capacity: number | null;
  /** The saved printer it is on, or empty. */
  printer: string;
  slot: SlotAt | null;
  tag: SpoolTag;
  /** How often its recent prints ended up each way. */
  went?: { outcome: Outcome; times: number }[];
}

export interface Resin {
  id: string;
  name: string;
  vendor: string;
  kind: string;
  color: string;
  ml: number;
  capacity: number | null;
  printer: string;
}

export interface FilamentLedger {
  spools: Spool[];
  resins: Resin[];
}

/** A field left out keeps its saved value. No `id` adds a spool. */
export type SpoolEdit = Partial<Omit<Spool, "capacity" | "tag" | "went" | "calibrations">> & {
  capacity?: number;
  measurements?: Measurement[];
};
export type ResinEdit = Partial<Omit<Resin, "capacity">> & { capacity?: number };

export type JobEnd = "running" | "finished" | "stopped" | "failed" | "unfinished";

export interface FilamentUse {
  tool: number;
  material: string | null;
  color: string | null;
  /** `null` when the printer doesn't say. */
  grams: number | null;
  /** `slicer` is the slicer's own weight; the others are worked out. */
  from: "slicer" | "share" | "length";
  taken: { spool: string; grams: number; atMs: number } | null;
  /** The person chose the spool, or that none counts. */
  byHand: boolean;
}

export interface PastPrint {
  key: string;
  name: string;
  end: JobEnd;
  cause: string | null;
  /** Seconds since the Unix epoch, by the printer's clock. */
  started: number;
  ended: number | null;
  printSecs: number | null;
  spent: FilamentUse[];
  /** The exact sliced file can still be copied from the printer. */
  fileKept: boolean;
  /** How the person or Vision Guard said it turned out. */
  rating?: { outcome: Outcome; atMs: number; source?: RatingSource } | null;
}

export interface UntrackedSlot {
  slot: SlotAt;
  material: string;
  name: string;
  vendor: string;
  color: string | null;
  /** `null` without an RFID tag. */
  rfidPercent: number | null;
}

export interface PrintHistoryView {
  jobs: PastPrint[];
  totals: { jobs: number; printSecs: number; filamentMm: number } | null;
  untracked: UntrackedSlot[];
  /** Why the printer wasn't read; the jobs are then the ones saved before. */
  error: string | null;
}

export interface ClonedSlice {
  name: string;
  path: string;
  presets: {
    printer: string | null;
    process: string | null;
    filaments: string[];
    layerHeight: string | null;
  };
}

export function printLabFilament(): Promise<FilamentLedger> {
  return call<FilamentLedger>("print_lab_filament");
}

export function saveSpool({ measurements, ...spool }: SpoolEdit): Promise<void> {
  return call<void>("print_lab_save_spool", { spool, measurements });
}

export function removeSpool(id: string): Promise<void> {
  return call<void>("print_lab_remove_spool", { id });
}

export function saveResin(resin: ResinEdit): Promise<void> {
  return call<void>("print_lab_save_resin", { resin });
}

export function removeResin(id: string): Promise<void> {
  return call<void>("print_lab_remove_resin", { id });
}

/** Reads the printer and counts its new prints in the ledger. */
export function printHistory(printer: string): Promise<PrintHistoryView> {
  return call<PrintHistoryView>("print_lab_print_history", { printer });
}

/** Says which spool a print's filament came off, or with `null` that none counts. */
export function countPrint(printer: string, job: string, tool: number, spool: string | null): Promise<PastPrint[]> {
  return call<PastPrint[]>("print_lab_count_print", { printer, job, tool, spool });
}

/** Saves how a print turned out, or with `null` takes that back. */
export function ratePrint(printer: string, job: string, outcome: Outcome | null): Promise<PastPrint[]> {
  return call<PastPrint[]>("print_lab_rate_print", { printer, job, outcome });
}

export function cloneSlice(printer: string, job: string): Promise<ClonedSlice> {
  return call<ClonedSlice>("print_lab_clone_slice", { printer, job });
}

export function readClone(name: string): Promise<ArrayBuffer> {
  return callBytes("print_lab_read_clone", { name });
}
