// First run's local helper: pure choices, the saved state and the plain-word
// lines. The hook that drives the downloads is in `useLocalSetup.ts`.
import type {
  LibraryRow,
  LibraryView,
  LocalAiView,
  LocalEngineProgress,
} from "../../api";

/** Where the setup stands across launches. Missing means it never started. */
export type SavedSetup = "pending" | "stopped" | "done";

export const STORAGE_KEY = "shell.localSetup";

/** Waits before the two quiet retries of a download that stopped on its own. */
export const RETRY_DELAYS_MS: readonly number[] = [20_000, 120_000];

export function loadSaved(): SavedSetup | null {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    return raw === "pending" || raw === "stopped" || raw === "done"
      ? raw
      : null;
  } catch {
    return null;
  }
}

export function save(state: SavedSetup) {
  try {
    localStorage.setItem(STORAGE_KEY, state);
  } catch {
    // A full or blocked store only means the setup is not remembered.
  }
}

export function clearSaved() {
  try {
    localStorage.removeItem(STORAGE_KEY);
  } catch {
    // A blocked store only means the choice is not remembered.
  }
}

/** What this PC would get, or why nothing is downloaded. */
export type Plan =
  | { kind: "ready" }
  | { kind: "nothing" }
  | { kind: "get"; id: string; size: string; engine: boolean };

/** The model the hardware picker chose, if it is worth downloading.
 * Nothing happens on a PC that already has a model, that has no engine build,
 * or whose pick is not in the library or will not run here. */
export function plan(view: LocalAiView, library: LibraryView): Plan {
  if (view.engine.state === "noBuild") return { kind: "nothing" };
  if (view.status.state !== "Not set up") return { kind: "ready" };
  const id = view.picker.selected;
  const row = rowOf(library, id);
  if (!row) return { kind: "nothing" };
  const needsEngine = view.engine.state !== "ready" || view.engine.needsUpdate === true;
  if (row.state === "downloaded" || row.state === "inUse") {
    return needsEngine ? { kind: "get", id, size: "", engine: true } : { kind: "ready" };
  }
  if (row.state === "wontRun") return { kind: "nothing" };
  const size = view.picker.models.find((m) => m.id === id)?.size ?? "";
  return { kind: "get", id, size, engine: needsEngine };
}

/** What the welcome says about the download before it starts: the pick's size,
 * or null when nothing would download. Reads the picker only, no library. */
export function offerSize(view: LocalAiView): string | null {
  if (view.engine.state === "noBuild" || view.status.state !== "Not set up")
    return null;
  const row = view.picker.models.find((m) => m.id === view.picker.selected);
  return row ? row.size : null;
}

export function rowOf(
  library: LibraryView,
  id: string,
): LibraryRow | undefined {
  for (const tab of library.tabs) {
    const hit = tab.rows.find((r) => r.id === id);
    if (hit) return hit;
  }
  return undefined;
}

/** Whole percent of a download, or null while its size is unknown. */
export function percent(
  done: number,
  total: number | null | undefined,
): number | null {
  if (!total || total <= 0) return null;
  return Math.max(0, Math.min(100, Math.floor((done / total) * 100)));
}

/** The engine is a small part of the wait, so it fills the first tenth. */
export function overall(
  stage: "engine" | "model",
  pct: number | null,
  withEngine: boolean,
): number | null {
  if (pct === null) return null;
  if (!withEngine) return pct;
  return stage === "engine"
    ? Math.floor(pct / 10)
    : 10 + Math.floor((pct * 90) / 100);
}

export function engineShare(p: LocalEngineProgress | null): number | null {
  return p ? percent(p.done, p.total) : null;
}

export const WORKING = "Getting your helper ready on this PC";
export const READY =
  "Your helper is ready on this PC. It can answer even when you're offline.";
export const STOPPED =
  "Stopped. Your helper isn't ready yet, and nothing is lost.";
export const NO_SPACE =
  "There isn't enough free space on this PC for the helper yet. Free up some room, then try again.";
export const RETRYING =
  "The helper didn't finish downloading. Trying again in a moment.";
export const GAVE_UP =
  "The helper didn't finish downloading. Check your internet connection, then press Try again.";

/** A failed step in plain words. Free space is not retried on its own. */
export function troubleLine(
  step: string,
  retrying: boolean,
): { line: string; retry: boolean } {
  if (step === "free space") return { line: NO_SPACE, retry: false };
  return retrying
    ? { line: RETRYING, retry: true }
    : { line: GAVE_UP, retry: false };
}
