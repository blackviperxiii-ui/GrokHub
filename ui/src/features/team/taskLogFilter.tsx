import { useState } from "react";
import type { AgentTask, AgentTaskState } from "../../teamApi";

export const NO_MATCHING_TASKS = "No matching tasks.";
export const CLEAR_FILTER = "Clear filter";

export type TaskOutcome = "running" | "answered" | "failed" | "stopped";

export const TASK_OUTCOMES: Record<AgentTaskState, TaskOutcome> = {
  TASK_STATE_SUBMITTED: "running",
  TASK_STATE_WORKING: "running",
  TASK_STATE_INPUT_REQUIRED: "running",
  TASK_STATE_AUTH_REQUIRED: "running",
  TASK_STATE_COMPLETED: "answered",
  TASK_STATE_FAILED: "failed",
  TASK_STATE_REJECTED: "failed",
  TASK_STATE_CANCELED: "stopped",
};

type StatusFilter = "all" | "running" | "failed";

const STATUS_CHIPS: { value: StatusFilter; label: string }[] = [
  { value: "all", label: "All" },
  { value: "running", label: "Running" },
  { value: "failed", label: "Failed" },
];

/** The agents a log entry involves: the one asked, and the asker when it is one. */
function agentsIn(t: AgentTask): string[] {
  return typeof t.from === "object" && "agent" in t.from ? [t.from.agent, t.to] : [t.to];
}

export function useTaskFilter(tasks: AgentTask[]) {
  const [status, setStatus] = useState<StatusFilter>("all");
  const [picked, setPicked] = useState("");
  const agents = [...new Set(tasks.flatMap(agentsIn))];
  // With no dropdown on screen, or the picked agent gone from the log, nothing
  // would say why entries are hidden, so the pick does not apply.
  const agentId = agents.length > 1 && agents.includes(picked) ? picked : "";
  return {
    status,
    setStatus,
    agents,
    agentId,
    setAgent: setPicked,
    active: status !== "all" || agentId !== "",
    matches: tasks.filter(
      (t) =>
        (status === "all" || TASK_OUTCOMES[t.state] === status) &&
        (agentId === "" || agentsIn(t).includes(agentId)),
    ),
    clear() {
      setStatus("all");
      setPicked("");
    },
  };
}

export function TaskLogFilter({
  filter,
  agentLabel,
}: {
  filter: ReturnType<typeof useTaskFilter>;
  agentLabel: (id: string) => string;
}) {
  return (
    <div className="team-filter">
      <div className="team-filter-chips" role="group" aria-label="Filter by status">
        {STATUS_CHIPS.map((chip) => (
          <button
            key={chip.value}
            type="button"
            className="quiet"
            aria-pressed={filter.status === chip.value}
            onClick={() => filter.setStatus(chip.value)}
          >
            {chip.label}
          </button>
        ))}
      </div>
      {filter.agents.length > 1 && (
        <select aria-label="Filter by agent" value={filter.agentId} onChange={(e) => filter.setAgent(e.target.value)}>
          <option value="">All agents</option>
          {filter.agents.map((id) => (
            <option key={id} value={id}>
              {agentLabel(id)}
            </option>
          ))}
        </select>
      )}
      {filter.active && (
        <button type="button" className="link" onClick={filter.clear}>
          {CLEAR_FILTER}
        </button>
      )}
    </div>
  );
}
