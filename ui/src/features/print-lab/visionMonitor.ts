import { useSyncExternalStore } from "react";
import { errorText } from "../../errorText";
import { call } from "../../transport";
import { printLabTelemetry } from "./api";
import { captureVisionSnapshot } from "./CameraFeed";

export const VISION_INTERVAL_MS = 10_000;

export interface VisionConfig {
  enabled: boolean;
  obicoPort: number;
  dockerBridge: boolean;
  vlm: { model: string; port: number } | null;
}

export const SAVED_PRINTER_CHANGED =
  "The saved printer changed. Turn the vision failure guard on again.";

/** What the user last chose for one printer. */
export interface VisionSettings {
  enabled: boolean;
  link: string;
  obicoPort: number;
  dockerBridge: boolean;
  /** An installed model's name, or "" for no second opinion. */
  model: string;
  modelPort: number;
}

export interface SavedVisionEntry {
  printer: string;
  settings: VisionSettings;
}

const SETTINGS_KEY = "print-lab-vision-guard";
const DEFAULT_SETTINGS: VisionSettings = {
  enabled: false,
  link: "",
  obicoPort: 3333,
  dockerBridge: false,
  model: "",
  modelPort: 8080,
};

export function validPort(port: unknown): port is number {
  return typeof port === "number" && Number.isInteger(port) && port >= 1 && port <= 65535;
}

/** Every printer's saved entry. A bad or missing value reads as none saved. */
function savedSettings(): Record<string, unknown> {
  try {
    const all: unknown = JSON.parse(localStorage.getItem(SETTINGS_KEY) ?? "{}");
    return typeof all === "object" && all !== null && !Array.isArray(all) ? { ...all } : {};
  } catch {
    return {};
  }
}

function parseVisionSettings(entry: unknown): VisionSettings {
  if (typeof entry !== "object" || entry === null || Array.isArray(entry)) {
    return { ...DEFAULT_SETTINGS };
  }
  const saved: Partial<Record<keyof VisionSettings, unknown>> = entry;
  return {
    enabled: saved.enabled === true,
    link: typeof saved.link === "string" ? saved.link : "",
    obicoPort: validPort(saved.obicoPort) ? saved.obicoPort : DEFAULT_SETTINGS.obicoPort,
    dockerBridge: saved.dockerBridge === true,
    model: typeof saved.model === "string" ? saved.model : "",
    modelPort: validPort(saved.modelPort) ? saved.modelPort : DEFAULT_SETTINGS.modelPort,
  };
}

export function loadVisionSettings(printer: string): VisionSettings {
  const all = savedSettings();
  const entry = Object.hasOwn(all, printer) ? all[printer] : null;
  return parseVisionSettings(entry);
}

/** Every printer's saved settings, normalized to safe defaults. */
export function listSavedVisionSettings(): SavedVisionEntry[] {
  return Object.entries(savedSettings()).map(([printer, entry]) => ({
    printer,
    settings: parseVisionSettings(entry),
  }));
}

export function saveVisionSettings(printer: string, change: Partial<VisionSettings>) {
  const next = { ...loadVisionSettings(printer), ...change };
  try {
    localStorage.setItem(SETTINGS_KEY, JSON.stringify({ ...savedSettings(), [printer]: next }));
  } catch {
    // Without storage the choice still holds until this page closes.
  }
}

/** The names of the vision models installed on this computer. */
export function visionModels(): Promise<string[]> {
  return call("print_lab_vision_models");
}

/** Short loopback probe of the local detector port. Rejects when nothing answers. */
export function probeVisionDetector(port: number): Promise<void> {
  return call("print_lab_vision_probe", { port });
}

export interface VisionVerdict {
  verdict: "failure" | "clear" | "uncertain";
  reason: string;
}

export interface VisionAlert {
  id: number;
  file: string | null;
  score: number;
  verdict: VisionVerdict | null;
  vlmError: string | null;
}

export interface VisionStatus {
  enabled: boolean;
  frames: number;
  warmupFrames: number;
  consecutive: number;
  score: number | null;
  verdict: VisionVerdict | null;
  vlmError: string | null;
  alert: VisionAlert | null;
}

export interface VisionView {
  phase: "off" | "starting" | "on";
  printer: string;
  link: string;
  status: VisionStatus | null;
  printerState: string | null;
  error: string | null;
}

interface Run {
  printer: string;
  link: string;
  controller: AbortController;
  session: string | null;
  timer: ReturnType<typeof setTimeout> | undefined;
  queue: Promise<void>;
}

const runs = new Map<string, Run>();
const views = new Map<string, VisionView>();
const listeners = new Set<() => void>();
let snapshot: readonly VisionView[] = [];

function publish(printer: string, view: VisionView) {
  views.set(printer, view);
  snapshot = [...views.values()];
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

const getSnapshot = () => snapshot;

export function useVisionMonitors(): readonly VisionView[] {
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}

export function useVisionMonitor(printer: string): VisionView | null {
  const all = useVisionMonitors();
  return all.find((view) => view.printer === printer) ?? null;
}

function active(run: Run): boolean {
  return !run.controller.signal.aborted && runs.get(run.printer) === run;
}

function update(run: Run, change: Partial<VisionView>) {
  if (!active(run)) return;
  const previous = views.get(run.printer);
  publish(run.printer, {
    phase: "on",
    printer: run.printer,
    link: run.link,
    status: previous?.status ?? null,
    printerState: previous?.printerState ?? null,
    error: previous?.error ?? null,
    ...change,
  });
}

function endSession(session: string) {
  return call<void>("print_lab_vision_stop", { session }).catch(() => undefined);
}

// Serialize starts per printer so a cancelled start cannot replace a newer session.
const starting = new Map<string, Promise<void>>();

/** Records why a saved monitor was not resumed without overwriting an active run. */
export function reportVisionStopped(printer: string, link: string, error: string) {
  if (runs.has(printer)) return;
  publish(printer, {
    phase: "off",
    printer,
    link,
    status: null,
    printerState: null,
    error,
  });
}

export function stopVisionMonitor(printer: string, error: string | null = null) {
  const run = runs.get(printer);
  if (!run) {
    if (error === null && views.has(printer)) {
      views.delete(printer);
      snapshot = [...views.values()];
      for (const listener of listeners) listener();
    }
    return;
  }
  runs.delete(printer);
  run.controller.abort();
  clearTimeout(run.timer);
  if (run.session) void endSession(run.session);
  publish(printer, {
    phase: "off",
    printer,
    link: run.link,
    status: null,
    printerState: null,
    error,
  });
}

export async function startVisionMonitor(printer: string, link: string, config: VisionConfig): Promise<void> {
  if (runs.has(printer)) return;
  const run: Run = {
    printer,
    link,
    controller: new AbortController(),
    session: null,
    timer: undefined,
    queue: Promise.resolve(),
  };
  runs.set(printer, run);
  publish(printer, { phase: "starting", printer, link, status: null, printerState: null, error: null });

  const previous = starting.get(printer) ?? Promise.resolve();
  const begin = previous.then(async () => {
    if (!active(run)) return;
    try {
      const session = await call<string>("print_lab_vision_start", {
        name: printer,
        config: { ...config, enabled: true },
      });
      if (!active(run)) {
        await endSession(session);
        return;
      }
      run.session = session;
      update(run, { phase: "on" });
      void tick(run);
    } catch (error) {
      if (active(run)) stopVisionMonitor(printer, errorText(error));
    }
  });
  starting.set(printer, begin);
  await begin;
  if (starting.get(printer) === begin) starting.delete(printer);
}

function enqueue(run: Run, work: () => Promise<void>): Promise<void> {
  const next = run.queue.then(async () => {
    if (active(run)) await work();
  });
  run.queue = next.catch(() => undefined);
  return next;
}

function handleFatal(printer: string, error: unknown): boolean {
  const text = errorText(error);
  if (text.includes("The saved printer changed.")) {
    saveVisionSettings(printer, { enabled: false });
    stopVisionMonitor(printer, text);
    return true;
  }
  if (text.includes("The vision failure guard is off.")) {
    stopVisionMonitor(printer, text);
    return true;
  }
  return false;
}

async function tick(run: Run) {
  await enqueue(run, async () => {
    const session = run.session;
    if (!session) return;
    let job = { state: "unknown", file: null as string | null, progressPct: null as number | null, layer: null as number | null };
    let jpeg: string | null = null;
    let captureFailed = false;
    let captureError: string | null = null;
    try {
      const telemetry = await printLabTelemetry(run.printer);
      if (!active(run)) return;
      if (!telemetry.reachable) throw new Error(telemetry.error ?? "This printer didn't answer.");
      job = {
        state: telemetry.state ?? "unknown",
        file: telemetry.file,
        progressPct: telemetry.progressPct,
        layer: telemetry.layer,
      };
      if (job.state === "printing") {
        const captured = await captureVisionSnapshot(run.printer, run.controller.signal);
        jpeg = captured.dataUrl.slice("data:image/jpeg;base64,".length);
      }
    } catch (error) {
      captureFailed = true;
      captureError = errorText(error);
    }
    if (!active(run)) return;
    try {
      const status = await call<VisionStatus>("print_lab_vision_frame", {
        session,
        job,
        jpeg,
        captureFailed,
      });
      if (!active(run)) return;
      const previous = views.get(run.printer)?.status?.alert ?? null;
      update(run, { status, printerState: job.state, error: captureError });
      if (status.alert && status.alert.id !== previous?.id) announce(session);
    } catch (error) {
      if (!handleFatal(run.printer, error)) {
        update(run, { printerState: job.state, error: errorText(error) });
      }
    }
  });
  if (active(run)) {
    run.timer = setTimeout(() => void tick(run), VISION_INTERVAL_MS);
  }
}

/** A new alert goes out as a Print Lab notice: the desktop puts it in the
 * bell and the toasts and sends the OS notification, whatever the browser's
 * own notification permission says. The alert stays in Print Lab either way. */
function announce(session: string) {
  void call<void>("print_lab_vision_notice", { session }).catch(() => undefined);
}

export async function dismissVisionAlert(printer: string): Promise<void> {
  const run = runs.get(printer);
  if (!run?.session) return;
  const session = run.session;
  await enqueue(run, async () => {
    try {
      const status = await call<VisionStatus>("print_lab_vision_dismiss", { session });
      update(run, { status });
    } catch (error) {
      if (!handleFatal(printer, error)) {
        update(run, { error: errorText(error) });
      }
    }
  });
}
