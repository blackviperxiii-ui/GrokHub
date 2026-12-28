import { call as invoke } from "../../transport";
import type { LocalAiView } from "../../api";

export type MemoryFixId = "draftOff" | "lowerContext" | "moreExpertsInRam" | "smallerModel";

/** One-click fixes for the last on-device model that ran out of memory. */
export interface MemoryFixOffer {
  line: string;
  fixes: { fix: MemoryFixId; label: string }[];
}

/** Saves the fix and loads the model again. */
export function applyMemoryFix(fix: MemoryFixId): Promise<LocalAiView> {
  return invoke<LocalAiView>("apply_memory_fix", { fix });
}
