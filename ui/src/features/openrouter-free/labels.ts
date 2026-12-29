import type { OpenRouterFreeModel, OpenRouterPaidModel, OpenRouterView, SavedAnswers } from "../../api";

export const AUTO = "Auto";
export const FREE_AUTO = "Free — automatic";
/** On the composer's button, where room is short; its name says the rest. */
export const FREE_SHORT = "Free";
export const FREE_AUTO_HINT = "Uses the first free model below that is up. Never a paid one.";
export const AUTO_HINT = "Picks from everything you connected.";
export const NEEDS_CREDIT = "Paid models need credit in your OpenRouter account.";
export const RETAIN = "Allow free models that retain but don't train on prompts";
export const NONE = "None of the free models fits your privacy setting right now.";

export const REUSE = "Reuse saved answers for repeated tasks";
export const REUSE_NOTE =
  "Sorting or summing up the same thing twice then costs one free request. Answers stay on this computer for up to 7 days. Chats always get a new reply.";
export const CLEAR = "Clear saved answers";

export function savedLine({ kept, savedThisWeek: n }: SavedAnswers): string {
  if (n > 0) return `Saved ${n.toLocaleString()} free ${n === 1 ? "request" : "requests"} this week`;
  return kept === 0 ? "No saved answers yet" : "Saved 0 free requests this week";
}

export function contextLine(tokens: number): string {
  return `Context available across the free chain: ${tokens.toLocaleString()} tokens`;
}

const NOTES: Record<NonNullable<OpenRouterFreeModel["note"]>, string> = {
  accountPrivacy: "Blocked by your OpenRouter privacy setting",
  appPrivacy: "Needs the switch for models that keep prompts",
  resting: "Down just now, tried again soon",
  degraded: "Struggling at OpenRouter right now",
  alias: "Changes to a newer model without notice",
};

/** Why the automatic order leaves a model out, or null when nothing speaks against it. */
export function noteOf(model: OpenRouterFreeModel): string | null {
  // What the providers do with prompts isn't the switch's to allow.
  if (model.note === "appPrivacy" && model.trains !== false) return "May train on prompts, so it stays out";
  return model.note && NOTES[model.note];
}

/** A model the privacy settings rule out can't be picked. */
export function blocked(model: OpenRouterFreeModel): boolean {
  return model.note === "accountPrivacy" || model.note === "appPrivacy";
}

/** What a model can do, and what happens to a prompt sent to it. */
export function badges(model: OpenRouterFreeModel): string[] {
  // OpenRouter's own router picks a model, so nothing general can be said of its privacy.
  const router = model.id === "openrouter/free";
  const privacy = router
    ? null
    : model.trains
      ? "Provider may train on prompts"
      : model.trains === null
        ? "Privacy unknown"
        : model.retains
          ? "Keeps prompts, no training"
          : "No training";
  return [model.tools && "Tools", model.vision && "Vision", privacy].filter((b): b is string => Boolean(b));
}

function usd(value: number): string {
  return `$${value.toFixed(value !== 0 && value < 0.1 ? 3 : 2)}`;
}

export function priceOf(model: OpenRouterPaidModel): string {
  return `${usd(model.priceIn)} in · ${usd(model.priceOut)} out per 1M tokens`;
}

/** The name of what answers now. */
export function pickedName(view: OpenRouterView): string {
  const choice = choiceOf(view);
  if (choice === "auto") return AUTO;
  if (choice === "free") return FREE_AUTO;
  return view.roster.find((m) => m.id === choice)?.name ?? choice;
}

/** The value `pickOpenRouterModel` takes for what is picked now. A model
 * OpenRouter dropped since doesn't count: turns go on without it. */
export function choiceOf(view: OpenRouterView): string {
  const known = [...view.roster, ...view.paid].some((m) => m.id === view.pick);
  return known && view.pick ? view.pick : view.freeOnly ? "free" : "auto";
}
