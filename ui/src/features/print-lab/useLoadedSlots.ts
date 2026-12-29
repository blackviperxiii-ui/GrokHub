import { useEffect, useState } from "react";
import { printLabFleet, printLabTelemetry } from "./api";
import { SIDE_SPOOL } from "./sessionApi";
import { slotLabel } from "./slotMapping";

const NOTHING: Record<string, string> = {};

/** What the one printer of this model in the fleet has loaded, by slot name. */
async function readLoaded(model: string): Promise<Record<string, string>> {
  const { printers } = await printLabFleet();
  const seen = await Promise.all(printers.map((p) => printLabTelemetry(p.name).catch(() => null)));
  const ours = seen.filter((t) => t?.model && model.toLowerCase().includes(t.model.toLowerCase()));
  // With two alike, nothing says which one will print.
  if (ours.length !== 1 || !ours[0]) return NOTHING;
  const slots = ours[0].slots.filter((s) => s.material.trim() !== "");
  // Only CFS units count towards A1, B1 and on. The spool holder is listed beside them.
  const other = new Map((ours[0].boxes ?? []).filter((b) => b.kind !== "cfs").map((b) => [b.id, b.kind]));
  const units = [...new Set(ours[0].slots.map((s) => s.boxId))].filter((id) => !other.has(id)).sort((a, b) => a - b);
  return Object.fromEntries(slots.flatMap((s) => {
    const kind = other.get(s.boxId);
    if (kind === "spool_holder") return [[SIDE_SPOOL, s.material]];
    return kind === undefined ? [[slotLabel(units.indexOf(s.boxId), s.slotId), s.material]] : [];
  }));
}

export function useLoadedSlots(model: string): Record<string, string> {
  const [loaded, setLoaded] = useState<{ model: string; slots: Record<string, string> } | null>(null);
  useEffect(() => {
    let live = true;
    readLoaded(model).then(
      (slots) => {
        if (live) setLoaded({ model, slots });
      },
      () => {
        // Without a printer to ask, the filament picked here is all there is.
      },
    );
    return () => {
      live = false;
    };
  }, [model]);
  return loaded?.model === model ? loaded.slots : NOTHING;
}
