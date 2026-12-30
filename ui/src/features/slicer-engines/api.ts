import { call } from "../../transport";

export type EngineId = "creality-print" | "prusa-slicer" | "bambu-studio" | "cura-engine" | "orca-slicer";

export type EngineStep =
  | { step: "downloading"; done: number; total: number | null }
  | { step: "resolving" | "verifying" | "unpacking" | "checking" | "removing" };

export type EngineJob =
  | ({ state: "running"; canCancel: boolean } & EngineStep)
  | { state: "failed"; message: string };

export interface SlicerEngine {
  id: EngineId;
  name: string;
  licence: string;
  sourceUrl: string;
  default: boolean;
  /** What Install and Update bring; null where Flathub has only the newest. */
  offeredVersion: string | null;
  canInstall: boolean;
  /** The user's own path, this app's copy, or one already on the computer. */
  origin: "custom" | "managed" | "found" | null;
  path: string | null;
  version: string | null;
  size: number | null;
  /** Null until the program has been started once to check it. */
  health: { ok: boolean; version: string | null; detail: string | null } | null;
  /** Why this copy is never started, as a sentence to show. */
  refusal: string | null;
  update: boolean;
  customPath: string | null;
  customMissing: boolean;
  job: EngineJob | null;
}

export function listEngines(): Promise<SlicerEngine[]> {
  return call<SlicerEngine[]>("slicer_engines_list");
}

/** Look for engines again. `again` also restarts those checked before. */
export function redetectEngines(again: boolean): Promise<SlicerEngine[]> {
  return call<SlicerEngine[]>("slicer_engines_redetect", { again });
}

/** Also how an update runs. */
export function installEngine(id: EngineId): Promise<SlicerEngine[]> {
  return call<SlicerEngine[]>("slicer_engine_install", { id });
}

export function cancelEngine(id: EngineId): Promise<SlicerEngine[]> {
  return call<SlicerEngine[]>("slicer_engine_cancel", { id });
}

export function removeEngine(id: EngineId): Promise<SlicerEngine[]> {
  return call<SlicerEngine[]>("slicer_engine_remove", { id });
}

export function setDefaultEngine(id: EngineId): Promise<SlicerEngine[]> {
  return call<SlicerEngine[]>("slicer_engine_set_default", { id });
}

/** An empty path goes back to looking for the engine. */
export function setEnginePath(id: EngineId, path: string): Promise<SlicerEngine[]> {
  return call<SlicerEngine[]>("slicer_engine_set_path", { id, path });
}

export function browseEnginePath(id: EngineId): Promise<SlicerEngine[]> {
  return call<SlicerEngine[]>("slicer_engine_browse", { id });
}
