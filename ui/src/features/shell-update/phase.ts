/** Quiet copy for the shell-update working row above the composer. */

export const DOWNLOADING = "Updating, downloading in the background";
export const RESTART = "Restart to update";
export const RETRY = "Retry";

export type ShellUpdatePhase =
  | { kind: "idle" }
  | { kind: "downloading"; version: string; pct: number | null }
  | { kind: "ready"; version: string }
  | { kind: "failed"; version?: string | null; note: string };

/** Progress caption under the downloading line, or empty when unknown. */
export function progressCaption(pct: number | null): string {
  return pct === null ? "" : `${pct}%`;
}

/** True when the strip should render (never for idle). */
export function stripVisible(phase: ShellUpdatePhase): boolean {
  return phase.kind !== "idle";
}
