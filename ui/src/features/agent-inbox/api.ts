import { call } from "../../transport";

export type AgentRunStatus = "queued" | "running" | "paused" | "done" | "failed" | "stopped";
export type AgentRunAction = "stop" | "resume" | "review" | "remove" | "retry";

export interface AgentRun {
  id: number;
  title: string;
  conversationId: string | null;
  status: AgentRunStatus;
  result: string;
  progress: string[];
  delivered: boolean;
  chatDeleted: boolean;
  reviewed: boolean;
  resumes: number;
  updatedAt: number;
}

export async function listAgentRuns(): Promise<AgentRun[]> {
  const runs = await call<AgentRun[] | null>("agent_inbox");
  return Array.isArray(runs) ? runs : [];
}

export function actOnAgentRun(id: number, action: AgentRunAction): Promise<AgentRun[]> {
  return call<AgentRun[]>("agent_inbox_action", { id, action });
}

export type AgentGroup = "waiting" | "review" | "failed" | "working" | "stopped";

export const AGENT_GROUPS: readonly { id: AgentGroup; label: string }[] = [
  { id: "waiting", label: "Waiting on you" },
  { id: "review", label: "Ready to review" },
  { id: "failed", label: "Failed" },
  { id: "working", label: "Still working" },
  { id: "stopped", label: "Stopped" },
];

export function groupOf(status: AgentRunStatus): AgentGroup {
  switch (status) {
    case "paused":
      return "waiting";
    case "done":
      return "review";
    case "failed":
      return "failed";
    case "queued":
    case "running":
      return "working";
    case "stopped":
      return "stopped";
    default: {
      const exhaustive: never = status;
      return exhaustive;
    }
  }
}
