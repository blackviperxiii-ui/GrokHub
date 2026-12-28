import { call, inShell, subscribe } from "../../transport";

export type HalotAction = "upload" | "upload_and_start" | "start" | "pause" | "stop";

export interface HalotPrinter {
  id: string;
  name: string;
  address: string;
  model: string | null;
  saved: boolean;
}

export interface HalotPrinterList {
  printers: HalotPrinter[];
  unreachable: number;
}

export interface HalotProgress {
  address: string;
  file: string;
  sent: number;
  total: number;
}

export interface HalotResult {
  ok: boolean;
  message: string;
}

export interface HalotStatus {
  state: string | null;
  stateLabel: string;
  file: string | null;
  progressPct: number | null;
  layer: number | null;
  layers: number | null;
  etaSecs: number | null;
  error: string | null;
  busy: boolean;
  uploaded: string | null;
  upload: HalotProgress | null;
  result: HalotResult | null;
  canUpload: boolean;
  canPause: boolean;
  canStop: boolean;
}

export interface HalotFile {
  id: string;
  name: string;
  size: number;
}

export interface HalotCard {
  id: string;
  tier: number;
  printer: string;
  address: string;
  action: HalotAction;
  file: string | null;
  checks: { what: string; verdict: "pass" | "confirm" | "fail"; detail: string }[];
  warning: string | null;
}

export interface HalotConfirmation {
  vatFilmPlate: boolean;
  overwrite: boolean;
}

export const HALOT_ACCEPT = ".cxdlp,.cxdlpv4,.ctb";

export function isResinFile(name: string): boolean {
  return /\.(cxdlp|cxdlpv4|ctb)$/i.test(name);
}

export function nativeHalotPicker(): boolean {
  return inShell() && !/Android|iPhone|iPad/i.test(navigator.userAgent);
}

export function halotPrinters(scan = false): Promise<HalotPrinterList> {
  return call("halot_printers", { scan });
}

export function halotStatus(printer: string): Promise<HalotStatus> {
  return call("halot_status", { printer });
}

export function pickHalotFile(): Promise<HalotFile | null> {
  return call("halot_pick");
}

export async function selectHalotFile(file: File): Promise<HalotFile> {
  if (!isResinFile(file.name)) throw new Error("Choose a .cxdlp, .cxdlpv4 or .ctb file.");
  if (file.size > 32 * 1024 * 1024) throw new Error("That resin file is over 32 MiB.");
  const bytesBase64 = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new Error("Couldn't read the resin file."));
    reader.onload = () => {
      const result = reader.result;
      if (typeof result === "string") {
        resolve(result.slice(result.indexOf(",") + 1));
      } else {
        reject(new Error("Couldn't read the resin file."));
      }
    };
    reader.readAsDataURL(file);
  });
  return call("halot_select_data", { name: file.name, bytesBase64 });
}

export function prepareHalot(
  printer: string,
  action: HalotAction,
  fileId?: string,
): Promise<HalotCard> {
  return call("halot_prepare", {
    request: { printer, action, ...(fileId ? { fileId } : {}) },
  });
}

export function approveHalot(id: string, confirmation: HalotConfirmation): Promise<HalotResult> {
  return call("halot_approve", { id, confirmation });
}

export function discardHalot(id: string): Promise<void> {
  return call("halot_discard", { id });
}

export function setHalotCredential(printer: string, secret: string): Promise<void> {
  return call("halot_credential", { printer, secret });
}

export function onHalotProgress(handler: (progress: HalotProgress) => void): Promise<() => void> {
  return subscribe<HalotProgress>("print-lab://halot-progress", handler);
}

export type ResinFormat = "cxdlp" | "cxdlpv4" | "ctb";
export const RESIN_FORMATS: readonly ResinFormat[] = ["cxdlp", "cxdlpv4", "ctb"];

export interface UvtoolsStatus {
  available: boolean;
  version: string;
  managed: boolean;
  path: string | null;
}

export interface ResinProperties {
  format: string | null;
  layerCount: number | null;
  layerHeightMm: number | null;
  bottomLayerCount: number | null;
  exposureTimeS: number | null;
  bottomExposureTimeS: number | null;
  resolutionX: number | null;
  resolutionY: number | null;
  printTimeS: number | null;
  resinVolumeMl: number | null;
  machineName: string | null;
  rawProperties: Record<string, string>;
}

export type ResinIssueKind = "island" | "suction_cup" | "resin_trap" | "overhang" | "other";

export interface ResinIssueItem {
  kind: ResinIssueKind;
  layer: number | null;
  summary: string;
}

export interface ResinIssueReport {
  islands: number;
  suctionCups: number;
  resinTraps: number;
  overhangs: number;
  totalIssues: number;
  layersWithIssues: number[];
  items: ResinIssueItem[];
}

export interface ResinInspectionView {
  fileId: string;
  fileName: string;
  format: string | null;
  properties: ResinProperties;
  issues: ResinIssueReport;
}

export interface ResinLayersView {
  fileId: string;
  totalLayers: number;
  layersWithIssues: number[];
}

export interface ResinLayerImage {
  index: number;
  totalLayers: number;
  pngBase64: string;
  issues: ResinIssueItem[];
}

export interface ConvertResinResult {
  file: HalotFile;
  targetFormat: string;
  bytesLen: number;
}

export function uvtoolsStatus(): Promise<UvtoolsStatus> {
  return call("print_lab_uvtools_status");
}

export function inspectResinFile(fileId: string): Promise<ResinInspectionView> {
  return call("print_lab_resin_inspect", { fileId });
}

export function extractResinLayers(fileId: string): Promise<ResinLayersView> {
  return call("print_lab_resin_extract_layers", { fileId });
}

export function resinLayerImage(fileId: string, layer: number): Promise<ResinLayerImage> {
  return call("print_lab_resin_layer", { fileId, layer });
}

export function convertResinFile(fileId: string, targetFormat: ResinFormat): Promise<ConvertResinResult> {
  return call("print_lab_resin_convert", { fileId, targetFormat });
}
