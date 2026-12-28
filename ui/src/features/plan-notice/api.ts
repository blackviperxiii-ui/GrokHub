// The router's upgrade nudge, shown once in the Notifications menu.
import { call } from "../../transport";

export interface PlanNudge {
  title: string;
  primary: string;
  secondary: string;
}

/** The nudge waiting for an answer, or null. */
export function planNudge(): Promise<PlanNudge | null> {
  return call<PlanNudge | null>("budget_card");
}

/** Details (`true`) or Not now (`false`), which mutes the nudge for 30 days. */
export function answerPlanNudge(primary: boolean): Promise<void> {
  return call<void>("answer_budget_card", { key: "nudge", primary });
}
