import { useSyncExternalStore } from "react";
import { call, subscribe, type UnlistenFn } from "../../transport";

export interface GpuNotice {
  id: number;
  title: string;
  reason: string;
  nextStep: string;
  getEngine: boolean;
}

export interface EngineDownload {
  state: string;
  button: string;
  hint: string;
  progress: { line: string } | null;
}

let current: GpuNotice | null = null;
let revision = 0;
const listeners = new Set<() => void>();

export function setGpuNotice(next: GpuNotice | null) {
  revision++;
  if (JSON.stringify(current) === JSON.stringify(next)) return;
  current = next;
  for (const listener of listeners) listener();
}

let latestRead = 0;

/** Read the backend's current notice unless a newer update arrived meanwhile. */
export async function refreshGpuNotice(): Promise<void> {
  const started = revision;
  const read = ++latestRead;
  const next = await fetchGpuNotice();
  if (started === revision && read === latestRead) setGpuNotice(next);
}

function subscribeStore(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useGpuNotice(): GpuNotice | null {
  return useSyncExternalStore(subscribeStore, () => current, () => null);
}

export function parseGpuNotice(label: string): GpuNotice | null | undefined {
  try {
    const value: unknown = JSON.parse(label);
    if (value === null) return null;
    if (typeof value !== "object") return undefined;
    const n = value as Record<string, unknown>;
    if (
      typeof n.id === "number" &&
      typeof n.title === "string" &&
      typeof n.reason === "string" &&
      typeof n.nextStep === "string" &&
      typeof n.getEngine === "boolean"
    ) {
      return {
        id: n.id,
        title: n.title,
        reason: n.reason,
        nextStep: n.nextStep,
        getEngine: n.getEngine,
      };
    }
  } catch {
    return undefined;
  }
  return undefined;
}

export function listenGpuNotice(): Promise<UnlistenFn> {
  return subscribe<{ phase: string; label: string }>("local-model-load", (event) => {
    if (event.phase !== "gpu_fallback") return;
    const parsed = parseGpuNotice(event.label);
    if (parsed !== undefined) setGpuNotice(parsed);
  });
}

export async function fetchGpuNotice(): Promise<GpuNotice | null> {
  const view = await call<{ gpuNotice?: GpuNotice | null }>("get_local_ai");
  return view.gpuNotice ?? null;
}

export function downloadVulkanEngine(): Promise<EngineDownload> {
  return call<EngineDownload>("start_local_engine_download");
}

export function listenEngine(
  handler: (event: { state: string; error: string | null; message: string | null; progress: { line: string } | null }) => void,
): Promise<UnlistenFn> {
  return subscribe("local-ai-engine", handler);
}

declare module "../../api" {
  interface LocalAiView {
    gpuNotice?: GpuNotice | null;
  }
}
