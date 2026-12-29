// What the desktop says about Print Lab, kept while the page is hidden. A
// hidden <Activity> drops its listeners, so App holds one here with
// `listenToPrintLab` and the page picks up what it missed when it is shown.
import { useSyncExternalStore } from "react";
import { subscribe } from "../../transport";
import { onPrintLabOutput, type PrintLabOutput } from "./api";

export const CHANGED_EVENT = "print-lab://changed";

/** What an agent tool changed: the saved printers, a print, or the filament ledger. */
export type PrintLabArea = "printers" | "prints" | "ledger";

type OutputHandler = (output: PrintLabOutput, missed: boolean) => void;

let holders = 0;
/** Tells a listener that was closed before it was ready to stop at once. */
let run = 0;
let stops: (() => void)[] = [];
let waiting: PrintLabOutput[] = [];
let follower: OutputHandler | null = null;
let changes: Record<PrintLabArea, number> = { printers: 0, prints: 0, ledger: 0 };
const watchers = new Set<() => void>();

function heardOutput(output: PrintLabOutput) {
  if (!output || typeof output.name !== "string" || !output.name) return;
  if (follower) follower(output, false);
  else waiting.push(output);
}

function heardChange(change: { area: PrintLabArea }) {
  if (!change || !(change.area in changes)) return;
  changes = { ...changes, [change.area]: changes[change.area] + 1 };
  watchers.forEach((notify) => notify());
}

/** Keep listening until the returned function runs. Any number may hold it. */
export function listenToPrintLab(): () => void {
  holders += 1;
  if (holders === 1) {
    const mine = ++run;
    const keep = (stop: () => void) => {
      if (mine === run) stops.push(stop);
      else stop();
    };
    // Without the desktop's events, opening Print Lab still loads the saved files.
    onPrintLabOutput(heardOutput).then(keep, () => {});
    subscribe<{ area: PrintLabArea }>(CHANGED_EVENT, heardChange).then(keep, () => {});
  }
  let held = true;
  return () => {
    if (!held) return;
    held = false;
    holders -= 1;
    if (holders > 0) return;
    run += 1;
    stops.forEach((stop) => stop());
    stops = [];
    waiting = [];
  };
}

/** Hand every output to `handler`, first the ones written while nothing followed. */
export function followOutputs(handler: OutputHandler): () => void {
  const release = listenToPrintLab();
  follower = handler;
  const missed = waiting;
  waiting = [];
  missed.forEach((output) => handler(output, true));
  return () => {
    if (follower === handler) follower = null;
    release();
  };
}

function watch(notify: () => void): () => void {
  watchers.add(notify);
  return () => {
    watchers.delete(notify);
  };
}

/** Tell mounted Print Lab views that a local UI action changed `area`. */
export function notifyPrintLabChange(area: PrintLabArea): void {
  heardChange({ area });
}

/** A number that grows when an agent tool changes one of `areas`. */
export function usePrintLabChanges(...areas: PrintLabArea[]): number {
  return useSyncExternalStore(watch, () => areas.reduce((sum, area) => sum + changes[area], 0));
}
