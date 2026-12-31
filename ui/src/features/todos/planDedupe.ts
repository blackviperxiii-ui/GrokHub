import type { Mission, MissionStep, PlanMeta, TodoWire } from "../../api";
import { summarizeTodos } from "./TodoPlan";

export type PlanMatchInput = {
  conversationId: string;
  todos: readonly TodoWire[];
  dismissedTodos?: readonly TodoWire[];
  loading: boolean;
  planVisible: boolean;
  planDismissed: boolean;
  remote: boolean;
  planMeta?: PlanMeta | null;
};

export type MissionMatchResult =
  | { kind: "none" }
  | { kind: "wait_loading" }
  | { kind: "suppress" }
  | { kind: "independent"; steps: MissionStep[] };

/** Canonical step text key used only when legacy steps lack matching ids. */
export function normalizeStepText(text: string): string {
  return text.trim().replace(/\s+/g, " ").toLowerCase();
}

/** Stable identity key for a conversation's plan list. */
export function planIdentityKey(conversationId: string, todos: readonly TodoWire[]): string {
  return `${conversationId}:${todos.map((t) => t.id || normalizeStepText(t.content)).join("|")}`;
}

function stepMatchesPlan(
  step: MissionStep,
  planIds: ReadonlySet<string>,
  planTexts: ReadonlySet<string>,
): boolean {
  if (step.id && planIds.has(step.id)) return true;
  const normalized = normalizeStepText(step.text);
  return Boolean(normalized && planTexts.has(normalized));
}

/**
 * Compare a polled Objectives mission against the conversation's active Plan.
 *
 * - Returns `"none"` when there is no mission or no non-cancelled steps.
 * - Returns `"wait_loading"` on reload when the plan is known to be loading for
 *   this same conversation, preventing a brief flash of both cards.
 * - Returns `"suppress"` when the mission represents the same plan (including
 *   stale polls whose step counts or statuses lag behind the live plan store,
 *   or a plan dismissed via Mark done).
 * - Returns `"independent"` with only the non-duplicate steps when the mission
 *   has steps outside the plan, or when remote mode shows no Plan widget.
 */
export function matchMissionToPlan(
  mission: Mission | null | undefined,
  plan: PlanMatchInput,
): MissionMatchResult {
  if (!mission) return { kind: "none" };
  const activeSteps = mission.steps.filter((step) => step.status !== "cancelled");
  if (activeSteps.length === 0) return { kind: "none" };

  if (plan.remote) {
    return { kind: "independent", steps: activeSteps };
  }

  const sameConversation =
    (plan.planMeta?.conversationId ?? plan.conversationId) === mission.conversationId;
  if (!sameConversation) {
    return { kind: "independent", steps: activeSteps };
  }

  if (plan.loading && plan.todos.length === 0 && !plan.planDismissed) {
    return { kind: "wait_loading" };
  }

  const referenceTodos =
    plan.todos.length > 0 ? plan.todos : plan.planDismissed ? (plan.dismissedTodos ?? []) : [];
  const summary = summarizeTodos(referenceTodos);
  if (summary.total === 0 || (!plan.planVisible && !plan.planDismissed)) {
    return { kind: "independent", steps: activeSteps };
  }

  const planIds = new Set<string>();
  const planTexts = new Set<string>();
  for (const todo of referenceTodos) {
    if (todo.id) planIds.add(todo.id);
    const normalized = normalizeStepText(todo.content);
    if (normalized) planTexts.add(normalized);
  }

  const unmatched = activeSteps.filter((step) => !stepMatchesPlan(step, planIds, planTexts));
  if (unmatched.length === 0) {
    return { kind: "suppress" };
  }

  return { kind: "independent", steps: unmatched };
}
