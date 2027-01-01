import type { PlanMeta, PlanStateWire, TodoWire } from "../../api";
import { summarizeTodos } from "./TodoPlan";

const CHAT_PLAN_STATES: ReadonlySet<PlanStateWire> = new Set([
  "active",
  "waiting",
  "completed",
  "stopped",
]);

export function shouldShowPlanInChat({
  plan,
  conversationId,
  viewingConversationId,
  hidden,
}: {
  plan?: PlanMeta | null;
  conversationId: string;
  viewingConversationId: string;
  /** Optimistic hide after Mark done. */
  hidden?: boolean;
}): boolean {
  if (hidden || !plan) return false;
  if (plan.origin !== "user") return false;
  if (plan.conversationId !== conversationId || conversationId !== viewingConversationId) return false;
  return CHAT_PLAN_STATES.has(plan.state);
}

export function planDoneLabel(todos: readonly TodoWire[]): string {
  const { done, total } = summarizeTodos(todos);
  return `✓ Plan done · ${done}/${total}`;
}

export function planStoppedLabel(todos: readonly TodoWire[]): string {
  const { done, total } = summarizeTodos(todos);
  return `Plan stopped · ${done}/${total}`;
}

export function isPlanSummaryState(state: PlanStateWire | undefined): boolean {
  return state === "completed" || state === "stopped";
}