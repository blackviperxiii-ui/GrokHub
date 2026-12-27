import { call, subscribe } from "../../transport";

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

export interface TelemetryView {
  name: string;
  reachable: boolean;
  error: string | null;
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
}

export interface ModelFile {
  name: string;
  format: string;
}

export interface PreviewAsset {
  name: string;
  format: string;
  bytesBase64: string;
}

export interface FilamentSpool {
  id: string;
  material: string;
  color: string;
  grams: number;
  printer: string;
}

export interface FilamentLedger {
  spools: FilamentSpool[];
}

export function printLabFleet(): Promise<FleetView> {
  return call<FleetView>("print_lab_fleet");
}

export function printLabTelemetry(name: string): Promise<TelemetryView> {
  return call<TelemetryView>("print_lab_telemetry", { name });
}

export function printLabModels(): Promise<ModelFile[]> {
  return call<ModelFile[]>("print_lab_models");
}

export function printLabPreview(name?: string): Promise<PreviewAsset> {
  return call<PreviewAsset>("print_lab_preview", { name: name ?? null });
}

export function printLabBlenderPreviews(name?: string): Promise<unknown> {
  return call<unknown>("print_lab_blender_previews", { name: name ?? null });
}

export function printLabFilament(): Promise<FilamentLedger> {
  return call<FilamentLedger>("print_lab_filament");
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

export function printLabSplit(name: string): Promise<SplitOutcome> {
  return call<SplitOutcome>("print_lab_split", { name });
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

export function printLabImport(): Promise<ModelFile | null> {
  return call<ModelFile | null>("print_lab_import");
}

export function printLabOpenFolder(): Promise<void> {
  return call<void>("print_lab_open_folder");
}

export function printLabImportArtifact(path: string): Promise<ModelFile> {
  return call<ModelFile>("print_lab_import_artifact", { path });
}

export function chatModelPreview(path: string): Promise<PreviewAsset> {
  return call<PreviewAsset>("chat_model_preview", { path });
}
