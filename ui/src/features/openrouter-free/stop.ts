/** Why OpenRouter's free models can't take a message. The app ends the turn
 * with one of these lines (`FreeStop::message` in
 * crates/nyx-core/src/model_registry/free_budget.rs). */
export type FreeStop = "dailyCap" | "noCredit" | "busy";

export const STOP_LINES: Record<FreeStop, string> = {
  dailyCap: "Today's free OpenRouter requests are used up. Your message is kept.",
  noCredit: "OpenRouter says this account owes credit, so its free models are paused too. Your message is kept.",
  busy: "OpenRouter's free models are busy right now. Your message is kept.",
};

export function freeStopOf(error: string | null): FreeStop | null {
  const stops = Object.keys(STOP_LINES) as FreeStop[];
  return stops.find((stop) => error !== null && error.includes(STOP_LINES[stop])) ?? null;
}
