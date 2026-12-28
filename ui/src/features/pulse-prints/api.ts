import { call } from "../../transport";

export interface PulsePrint {
  price: "free" | "paid" | "unknown" | "local";
  creator: string;
  explanation: string;
  tags: string[];
  printers: { label: string; fit: "fits" | "suggested" | "unknown" | "too_large" }[];
  searchChips: { label: string; url: string }[];
  handoff: "auto" | "chooseFile" | "unavailable";
}

/** Copy or download the card's model into Print Lab. Null when the file picker is closed. */
export function preparePrintLab(id: string, choose = false): Promise<string | null> {
  return call<string | null>("pulse_print3d_open", { id, choose });
}
