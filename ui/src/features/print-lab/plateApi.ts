import { call } from "../../transport";
import type { ModelFile } from "./api";
import type { BuildVolume } from "./volume";

export type Vec3 = [number, number, number];
export type PlateOperation = "save" | "orient" | "arrange" | "convert-unit";

export interface PlateInfo {
  original: string;
  printer: string;
}

export interface PlateSetup {
  printers: BuildVolume[];
  /** The preset of the printer in use. */
  defaultPrinter?: string;
  slicerInstalled: boolean;
}

export interface PlateRequest {
  name: string;
  matrix: number[];
  operation: PlateOperation;
  printer: string;
  renderedStl?: string;
  additional: string[];
  sourceSha256?: string;
}

export function plateSetup(): Promise<PlateSetup> {
  return call<PlateSetup>("print_lab_plate_setup");
}

export function plateSave(request: PlateRequest): Promise<ModelFile> {
  return call<ModelFile>("print_lab_plate_save", { request });
}

export function plateInstallSlicer(): Promise<void> {
  return call<void>("print_lab_plate_install_slicer");
}

export function plateInfo(value: unknown): PlateInfo | null {
  if (typeof value !== "object" || value === null) return null;
  const info = value as Record<string, unknown>;
  return typeof info.original === "string" && typeof info.printer === "string"
    ? { original: info.original, printer: info.printer }
    : null;
}
