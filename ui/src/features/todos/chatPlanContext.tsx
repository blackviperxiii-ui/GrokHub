import { createContext, useContext } from "react";
import type { PlanMeta, PlanStateWire, TodoWire } from "../../api";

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

export const ChatPlanContext = createContext<ChatPlanContextValue | null>(null);

export function useChatPlan(): ChatPlanContextValue | null {
  return useContext(ChatPlanContext);
}
