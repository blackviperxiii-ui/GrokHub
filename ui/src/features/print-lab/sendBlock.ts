import { PREPARING } from "./printerState";
import type { SendInspect, SendSlot } from "./sendApi";

/** The mark for a filament no slot was matched to. */
export const UNMAPPED = "--";
export const SPOOL_HOLDER = "spool";

/** Why a button is off, in plain words, or null when it works. */
export interface SendBlock {
  upload: string | null;
  print: string | null;
}

export interface SendState {
  file: string | null;
  /** A step that has to end before there is a file to send. */
  waiting: string | null;
  stale: boolean;
  loading: boolean;
  /** The saved printers couldn't be read. */
  listFailed: boolean;
  /** Something is on its way to the printer now. */
  busy: boolean;
  /** The start card is up. */
  asking: boolean;
  printer: string;
  inspect: SendInspect | null;
  /** Each filament's slot key, "" for none, or the spool holder. */
  picks: { index: number; material: string | null; value: string; slot: SendSlot | undefined }[];
}

export function sameMaterial(a: string | null, b: string | null): boolean {
  if (!a || !b) return true;
  const norm = (s: string) => s.toUpperCase().replace(/[\s+]+/g, "");
  return norm(a) === norm(b);
}

function mappingBlock(picks: SendState["picks"], slots: SendSlot[]): string | null {
  const held = picks.filter((p) => p.value === SPOOL_HOLDER).length;
  if (held > 0 && held === picks.length) return null;
  if (held > 0) return "Use the spool holder for every filament, or give each one a CFS slot.";
  for (const { index, material, slot } of picks) {
    if (!slot && slots.every((s) => s.mark === "/")) return "No CFS slot is loaded. Load one, or pick Spool holder above.";
    if (!slot) return `Filament ${index} has no CFS slot (${UNMAPPED}). Pick one above.`;
    if (slot.mark === "?") {
      return `Slot ${slot.label} shows ?, so the printer can't read its spool. What it lists may be left over from the spool before. Set the filament on the printer or in Printers & CFS, then refresh.`;
    }
    if (slot.mark === "/") return `Slot ${slot.label} is empty (/). Load it, or pick another slot.`;
    if (!sameMaterial(material, slot.material)) {
      return `Filament ${index} needs ${material}, and slot ${slot.label} has ${slot.material}. Pick a slot with ${material}.`;
    }
  }
  return null;
}

export function sendBlock(state: SendState): SendBlock {
  const both = (why: string): SendBlock => ({ upload: why, print: why });
  const { file, inspect, printer } = state;
  if (state.waiting) return both(state.waiting);
  if (!file) return both("Nothing is sliced yet. Slice a model, or choose a file under Ready to print.");
  if (state.stale) return both("The plate or settings changed after this file was sliced. Slice again to send the new version.");
  if (state.busy) return both("Sending to the printer. Wait for it to finish.");
  if (state.listFailed) return both("Your printers couldn't be loaded. Press Retry to try again.");
  if (!inspect) {
    return both(state.loading ? "Checking the file and the printer…" : "This file couldn't be checked. Press Refresh to try again.");
  }
  if (!inspect.isSliced) return both("This file has no G-code in it yet. Slice it first.");
  if (!printer) return both("No printer is saved. Find one on your network above, or add one in Printers & CFS.");
  if (inspect.printerError) return both(`${printer} is offline or not answering. Check that it's on, then press Refresh.`);
  if (state.loading) return both("Checking the file and the printer…");
  if (state.asking) return { upload: null, print: "Answer the start card first." };
  if (inspect.printerBusy) {
    return { upload: null, print: `${printer} is ${inspect.printerBusy === PREPARING ? "preparing a print" : inspect.printerBusy}. Wait for that print to end before starting another.` };
  }
  return { upload: null, print: inspect.hasCfs ? mappingBlock(state.picks, inspect.slots) : null };
}
