import { createContext, useContext, type ReactNode } from "react";
import type { PlanMeta, PlanStateWire, TodoWire } from "../../api";
import { SteerDraftsContext, useChatSteerDrafts } from "./steerDrafts";

export interface ChatPlanContextValue {
  conversationId: string;
  todos: readonly TodoWire[];
  dismissedTodos?: readonly TodoWire[];
  loading: boolean;
  planVisible: boolean;
  planDismissed: boolean;
  planInSummary: boolean;
  planSummaryLabel?: string;
  planState?: PlanStateWire;
  markDoneError?: string | null;
  remote: boolean;
  running: boolean;
  linked: boolean;
  planMeta?: PlanMeta | null;
  onTodos?: (next: TodoWire[]) => void;
  onAddToBoard?: () => void | Promise<void>;
  onError?: (message: string) => void;
  onComment?: (todo: TodoWire) => void;
  onCommentPlan?: () => void;
  onMarkDone?: () => void;
  onOpenObjectives?: () => void;
}

const PlanContext = createContext<ChatPlanContextValue | null>(null);

/** Holds Steer drafts above the plan views, because Chat swaps the live plan
 * for a separate summary when a run ends. */
function ChatPlanProvider({
  value,
  children,
}: {
  value: ChatPlanContextValue | null;
  children?: ReactNode;
}) {
  const drafts = useChatSteerDrafts(value?.conversationId);
  return (
    <PlanContext.Provider value={value}>
      <SteerDraftsContext.Provider value={drafts}>{children}</SteerDraftsContext.Provider>
    </PlanContext.Provider>
  );
}

export const ChatPlanContext = { Provider: ChatPlanProvider };

export function useChatPlan(): ChatPlanContextValue | null {
  return useContext(PlanContext);
}
