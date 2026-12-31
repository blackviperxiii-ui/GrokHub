/** The one-click run from a model to the card that asks before a print starts. */
export type FlowStep = "tune" | "review" | "apply" | "slice" | "check";

export type Flow =
  | { kind: "running"; id: number; step: FlowStep; after: number; repairNote?: string }
  /** The card is open and waits for the person. */
  | { kind: "ready"; id: number; repairNote?: string }
  | { kind: "stopped"; id: number; reason: string; details?: string; repairNote?: string };

export const FLOW_STEPS: { id: FlowStep; label: string }[] = [
  { id: "tune", label: "Analyzing model…" },
  { id: "review", label: "Reviewing settings…" },
  { id: "apply", label: "Applying best settings…" },
  { id: "slice", label: "Slicing…" },
  { id: "check", label: "Checking printer & slots…" },
];

/** Every button and form that takes part goes through this. One that was
 * canceled, or replaced by a newer run, changes nothing any more. */
export function step(
  now: Flow | null,
  id: number,
  next: Partial<{ step: FlowStep; after: number; repairNote?: string }>,
): Flow | null {
  return now?.kind === "running" && now.id === id ? { ...now, ...next } : now;
}

export function stop(now: Flow | null, id: number, reason: string, details?: string): Flow | null {
  if (now?.kind !== "running" || now.id !== id) return now;
  return {
    kind: "stopped",
    id,
    reason,
    ...(details ? { details } : {}),
    ...(now.repairNote ? { repairNote: now.repairNote } : {}),
  };
}
