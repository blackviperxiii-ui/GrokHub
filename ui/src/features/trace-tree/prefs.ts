// Two choices this device keeps about the thinking tree. Show thinking belongs
// to the computer's settings: the desktop remembers the last value here so a
// saved chat opens right before settings load, and the web app, which can't
// change the computer's, keeps its own.
import { useSyncExternalStore } from "react";
import { ACTIVITY_DENSITY_EVENT } from "../activity-density/ActivityDensityPicker";
import { loadActivityDensity, type ActivityDensity } from "../activity-density/density";

export const SHOW_THINKING_KEY = "shell.showThinking";
export const STAY_OPEN_KEY = "shell.thinkingStaysOpen";
const PREFS_EVENT = "shell-thinking-prefs";

function load(key: string): boolean | null {
  try {
    const raw = localStorage.getItem(key);
    return raw === "true" ? true : raw === "false" ? false : null;
  } catch {
    return null;
  }
}

function save(key: string, on: boolean): void {
  try {
    if (load(key) === on) return;
    localStorage.setItem(key, String(on));
  } catch {
    // A full or blocked store only means the choice is not remembered.
  }
  window.dispatchEvent(new Event(PREFS_EVENT));
}

export const saveShowThinking = (on: boolean) => save(SHOW_THINKING_KEY, on);
export const saveStayOpen = (on: boolean) => save(STAY_OPEN_KEY, on);

function subscribe(tell: () => void): () => void {
  const events = [PREFS_EVENT, ACTIVITY_DENSITY_EVENT, "storage"];
  events.forEach((name) => window.addEventListener(name, tell));
  return () => events.forEach((name) => window.removeEventListener(name, tell));
}

/** Show thinking as this device knows it; null when it was never set. */
export function useLocalShowThinking(): boolean | null {
  return useSyncExternalStore(subscribe, () => load(SHOW_THINKING_KEY));
}

/** Finished trees stay open instead of folding when the answer starts. */
export function useStayOpen(): boolean {
  return useSyncExternalStore(subscribe, () => load(STAY_OPEN_KEY) ?? false);
}

export function useActivityDensity(): ActivityDensity {
  return useSyncExternalStore(subscribe, loadActivityDensity);
}
