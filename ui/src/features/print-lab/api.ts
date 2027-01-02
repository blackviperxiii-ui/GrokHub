import { call, callBytes, sendBytes, subscribe } from "../../transport";
import type { PrintLabContextRequest } from "./contextView";

export interface FleetCard {
  name: string;
  link: string;
  lan: boolean;
  k2Plus: boolean;
}

export interface FleetView {
  printers: FleetCard[];
}

export interface TempView {
  now: number;
  target: number;
}

export interface SlotView {
  boxId: number;
  slotId: number;
  state: string;
  material: string;
  name: string;
  color: string | null;
  percent: number | null;
  selected: boolean;
}

export interface ExcludeObjectView {
  objects: string[];
  excluded: string[];
  current: string | null;
}

export interface BoxStatusView {
  state: string | null;
  activeSlot: string | null;
  temp: number | null;
  humidity: number | null;
  error: string | null;
}

export interface CfsBoxView {
  id: number;
  kind: string;
  temp: number | null;
  humidity: number | null;
  error: string | null;
}

export interface DiscoveredPrinter {
  name: string;
  ip: string;
  model: string | null;
  bucket: string | null;
  alreadySaved: boolean;
}

export interface FansView {
  part: number | null;
  aux: number | null;
  case: number | null;
}

export interface ControlCapabilitiesView {
  fanPercent: boolean;
  partFan: boolean;
  auxFan: boolean;
  caseFan: boolean;
  speed: boolean;
  flow: boolean;
}

export interface TelemetryView {
  name: string;
  reachable: boolean;
  error: string | null;
  /** The catalog model, such as `Creality K2 Plus`, or what the printer calls itself when unknown. */
  model: string | null;
  bucket: string | null;
  state: string | null;
  file: string | null;
  progressPct: number | null;
  etaSecs: number | null;
  layer: number | null;
  layers: number | null;
  nozzle: TempView | null;
  bed: TempView | null;
  chamber: TempView | null;
  thumbnail: string | null;
  slots: SlotView[];
  k2Plus: boolean;
  calibrationDefault: boolean;
  message?: string | null;
  excludeObject?: ExcludeObjectView | null;
  light?: boolean;
  fans?: FansView | null;
  speedPct?: number | null;
  flowPct?: number | null;
  capabilities?: ControlCapabilitiesView | null;
  boxStatus?: BoxStatusView | null;
  boxes?: CfsBoxView[];
  sampledAtMs?: number | null;
}

export interface ModelFile {
  /** Path relative to the Print Lab folder, with forward slashes. */
  name: string;
  format: string;
  size?: number;
  /** Milliseconds since the Unix epoch. */
  modified?: number;
  /** Parent model name for a split part. */
  splitOf?: string;
}

export function printLabFleet(): Promise<FleetView> {
  return call<FleetView>("print_lab_fleet");
}

export function printLabAddPrinter(name: string, address: string): Promise<FleetView> {
  return call<FleetView>("print_lab_add_printer", { name, address });
}

export function printLabRemovePrinter(name: string): Promise<FleetView> {
  return call<FleetView>("print_lab_remove_printer", { name });
}

export function printLabDiscoverPrinters(): Promise<DiscoveredPrinter[]> {
  return call<DiscoveredPrinter[]>("print_lab_discover_printers");
}

export function printLabTelemetry(name: string): Promise<TelemetryView> {
  return call<TelemetryView>("print_lab_telemetry", { name });
}

export function printLabModels(): Promise<ModelFile[]> {
  return call<ModelFile[]>("print_lab_models");
}

/** The largest model or slice Print Lab opens. */
export const MODEL_MAX_BYTES = 128 * 1024 * 1024;

/** A saved model's bytes, or the sample cube's (an STL) without a name. */
export function printLabPreview(name?: string): Promise<ArrayBuffer> {
  return callBytes("print_lab_preview", { name: name ?? null });
}

export function printLabBlenderPreviews(name?: string): Promise<unknown> {
  return call<unknown>("print_lab_blender_previews", { name: name ?? null });
}

export interface SplitPart {
  path: string;
  extents_mm: [number, number, number];
  fits: boolean;
}

export interface SplitOutcome {
  route: string;
  skipped: { route: string; reason: string }[];
  parts: SplitPart[];
  connectors: number;
  copilot: string | null;
  purchased: boolean;
}

/** `matrix` is the pose to split in, as `bedMatrix` gives it. */
export function printLabSplit(name: string, buildVolumeMm: [number, number, number], matrix?: number[]): Promise<SplitOutcome> {
  return call<SplitOutcome>("print_lab_split", { name, buildVolumeMm, ...(matrix ? { matrix } : {}) });
}

export interface MeshHealth {
  model: string;
  build_volume_mm: [number, number, number];
  inspection: {
    is_watertight: boolean;
    is_winding_consistent: boolean;
    surface_area_mm2: number;
    overhang_area_ratio: number;
    needs_supports: boolean;
    fits_build_volume: boolean;
  };
  ok: boolean;
  checks: { name: string; verdict: string; detail: string }[];
}

export function printLabInspectMesh(name: string, buildVolumeMm: [number, number, number], install: boolean, requestId: string): Promise<MeshHealth> {
  return call<MeshHealth>("print_lab_inspect_mesh", { name, buildVolumeMm, install, requestId });
}

export function printLabCancelMeshInspection(requestId: string): Promise<void> {
  return call<void>("print_lab_cancel_mesh_inspection", { requestId });
}

export function printLabRepairMesh(name: string, buildVolumeMm: [number, number, number]): Promise<ModelFile> {
  return call<ModelFile>("print_lab_repair_mesh", { name, buildVolumeMm });
}

export interface MeshWorkerProgress {
  received: number;
  total: number | null;
}

export const MESH_WORKER_EVENT = "print-lab://mesh-worker";

export function printLabEnsureMeshWorker(): Promise<void> {
  return call<void>("print_lab_ensure_mesh_worker");
}

export function onMeshWorkerProgress(
  handler: (progress: MeshWorkerProgress) => void,
): Promise<() => void> {
  return subscribe<MeshWorkerProgress>(MESH_WORKER_EVENT, handler);
}

export const OUTPUT_WRITTEN_EVENT = "print-lab://output-written";

export interface PrintLabOutput {
  tool: string;
  source: string;
  name: string;
  predictionS: number | null;
}

export function onPrintLabOutput(handler: (output: PrintLabOutput) => void): Promise<() => void> {
  return subscribe<PrintLabOutput>(OUTPUT_WRITTEN_EVENT, handler);
}

export function printLabImport(): Promise<ModelFile | null> {
  return call<ModelFile | null>("print_lab_import");
}

export function printLabOpenFolder(): Promise<void> {
  return call<void>("print_lab_open_folder");
}

export function printLabImportArtifact(path: string): Promise<ModelFile> {
  return call<ModelFile>("print_lab_import_artifact", { path });
}

export function chatModelPreview(path: string): Promise<ArrayBuffer> {
  return callBytes("chat_model_preview", { path });
}

export async function printLabImportDropped(file: File): Promise<ModelFile> {
  if (file.size > MODEL_MAX_BYTES) throw new Error("That model is over 128 MiB.");
  const bytes = await file.arrayBuffer().catch(() => {
    throw new Error("Couldn't read the dropped model.");
  });
  // A header holds plain ASCII only, and a file name may not be.
  return sendBytes<ModelFile>("print_lab_import_dropped", bytes, { "x-file-name": encodeURIComponent(file.name) });
}

export function printLabRename(
  name: string,
  newName: string,
): Promise<ModelFile & { movedSplits?: [string, string] }> {
  return call<ModelFile & { movedSplits?: [string, string] }>("print_lab_rename_model", {
    name,
    newName,
  });
}

export function printLabDelete(name: string): Promise<void> {
  return call<void>("print_lab_delete_model", { name, confirmed: true });
}

type ContextHeat = { current: number; target: number };

/** Schema v1 of `print_lab_context`. Null means the value isn't known. */
export interface PrintLabContext {
  schema_version: 1;
  stage: "prepare" | "sliced" | "sending" | "printing" | "resin";
  model: {
    name: string;
    format: string;
    bbox_mm: { x: number; y: number; z: number } | null;
    is_watertight: boolean | null;
    non_manifold_edges: number | null;
    units_detected: string | null;
    fits_build_volume: boolean | null;
    painted_filaments: number[];
  } | null;
  printer: {
    name: string;
    online: boolean;
    state: string | null;
    temps: {
      nozzle: ContextHeat | null;
      bed: ContextHeat | null;
      chamber: (ContextHeat & { source?: string }) | null;
    };
    progress: {
      file: string | null;
      file_position_pct: number | null;
      time_left_s: number | null;
      layer: number | null;
      total_layers: number | null;
    } | null;
    errors: string[];
    excluded_objects: string[];
  } | null;
  cfs: {
    connected: boolean;
    units: {
      box_id: number | null;
      slots: {
        slot: string;
        material_id: number | null;
        state: "empty" | "manual" | "rfid" | "unread" | "unknown";
        needs_edit: boolean | null;
        type: string | null;
        name: string | null;
        percent: number | null;
      }[];
    }[];
  };
  slice: {
    slicer: string | null;
    slicer_version: string | null;
    printer_profile: string | null;
    prediction_s: number | null;
    weight_g: number | null;
    flushed_g: number | null;
    exclude_object: boolean;
  } | null;
  resin: {
    file: string | null;
    format: string | null;
    layers: number | null;
    issues: { islands: number | null; suction_cups: number | null };
  };
  camera: {
    available: boolean;
    transport: string | null;
    snapshot_jpeg_attached: boolean;
    snapshot?: {
      mime_type: "image/jpeg";
      width: number;
      height: number;
      bytes: number;
      captured_at_ms: number;
    };
  };
  allowed_actions: {
    tier0: string[];
    tier1: string[];
    tier2_requires_confirmation: string[];
  };
}

/** Read the current Print Lab state without changing the model or the printer. */
export function printLabContext(
  request: PrintLabContextRequest = { model: null },
): Promise<{ print_lab_context: PrintLabContext }> {
  return call<{ print_lab_context: PrintLabContext }>("print_lab_context", { request });
}

export interface TrashedModel {
  id: string;
  /** The library name it goes back to when that name is free. */
  name: string;
  format: string;
  size?: number;
  /** Milliseconds since the Unix epoch. */
  deletedAt: number;
}

export function printLabTrash(): Promise<TrashedModel[]> {
  return call<TrashedModel[]>("print_lab_trash");
}

/** Resolves to the restored model, numbered when its old name was taken. */
export function printLabRestore(id: string): Promise<ModelFile> {
  return call<ModelFile>("print_lab_restore_model", { id });
}

export function printLabPurge(id: string): Promise<void> {
  return call<void>("print_lab_purge_model", { id, confirmed: true });
}
