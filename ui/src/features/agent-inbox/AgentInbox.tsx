import { useCallback, useEffect, useRef, useState } from "react";
import { startPoll } from "../poll/startPoll";
import { errorText } from "../../errorText";
import {
  AGENT_GROUPS,
  actOnAgentRun,
  groupOf,
  listAgentRuns,
  type AgentRun,
  type AgentRunAction,
} from "./api";
import "./agent-inbox.css";

function statusLabel(run: AgentRun): string {
  switch (run.status) {
    case "queued":
      return "Queued";
    case "running":
      return run.resumes > 0 ? "Running · resumed after restart" : "Running";
    case "paused":
      return "Paused";
    case "done":
      return "Done";
    case "failed":
      return "Failed";
    case "stopped":
      return "Stopped";
    default: {
      const exhaustive: never = run.status;
      return exhaustive;
    }
  }
}

/** Background tasks, ordered by how much they need the user. */
export function AgentInbox({ onOpenChat }: { onOpenChat: (chatId: string) => void }) {
  const [runs, setRuns] = useState<AgentRun[]>([]);
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<number | null>(null);
  const generation = useRef(0);
  const busyRef = useRef(false);

  const refresh = useCallback(() => {
    if (busyRef.current) return;
    const current = ++generation.current;
    Promise.resolve()
      .then(() => listAgentRuns())
      .then((next) => {
        if (current === generation.current) setRuns(next);
      })
      .catch(() => {
        // Keep the last list while the desktop or the connection is unavailable.
      });
  }, []);

  useEffect(() => {
    refresh();
    const stop = startPoll(refresh, { intervalMs: 3000 });
    return () => {
      stop();
      generation.current += 1;
    };
  }, [refresh]);

  async function act(run: AgentRun, action: AgentRunAction) {
    if (busyRef.current) return;
    busyRef.current = true;
    generation.current += 1;
    setBusy(run.id);
    setError(null);
    try {
      setRuns(await actOnAgentRun(run.id, action));
    } catch (err) {
      setError(errorText(err));
    } finally {
      busyRef.current = false;
      setBusy(null);
      refresh();
    }
  }

  // A failed Remove can still empty the list, so an error outlives the last task.
  const empty = runs.length === 0;
  if (empty && !error) return null;

  const current = runs.filter((r) => !r.reviewed);
  const reviewed = runs.filter((r) => r.reviewed);
  const needsYou = current.filter((r) => r.status === "paused").length;

  function item(run: AgentRun) {
    const finished = run.status === "done" || run.status === "failed" || run.status === "stopped";
    const chat = run.conversationId;
    const disabled = busy !== null;
    return (
      <li key={run.id} className="agent-inbox-item">
        <div className="agent-inbox-head">
          <span className="agent-inbox-title">{run.title}</span>
          <span className="agent-inbox-meta">{statusLabel(run)}</span>
        </div>
        {run.result && <p className="agent-inbox-result">{run.result}</p>}
        {!finished && run.progress.length > 0 && (
          <details>
            <summary>Saved progress</summary>
            <ul className="agent-inbox-progress">
              {run.progress.map((entry, i) => (
                <li key={i}>{entry}</li>
              ))}
            </ul>
          </details>
        )}
        {run.chatDeleted && <p className="agent-inbox-meta">The original chat was deleted.</p>}
        {!run.chatDeleted &&
          !run.delivered &&
          chat &&
          (run.status === "done" || run.status === "failed") && (
            <p className="agent-inbox-meta">Waiting to post to the original chat.</p>
          )}
        <div className="agent-inbox-actions">
          {chat && (
            <button type="button" onClick={() => onOpenChat(chat)}>
              Open chat
            </button>
          )}
          {run.status === "paused" && (
            <button type="button" disabled={disabled} onClick={() => void act(run, "resume")}>
              Resume
            </button>
          )}
          {!finished && (
            <button type="button" disabled={disabled} onClick={() => void act(run, "stop")}>
              Stop
            </button>
          )}
          {(run.status === "failed" || run.status === "stopped") && (
            <button type="button" disabled={disabled} onClick={() => void act(run, "retry")}>
              Try again
            </button>
          )}
          {finished && !run.reviewed && (
            <button type="button" disabled={disabled} onClick={() => void act(run, "review")}>
              Mark reviewed
            </button>
          )}
          {finished && (
            <button
              type="button"
              className="quiet"
              disabled={disabled}
              onClick={() => void act(run, "remove")}
            >
              Remove
            </button>
          )}
        </div>
      </li>
    );
  }

  return (
    <section className="agent-inbox" aria-label="Agent Inbox">
      {!empty && (
        <button
          type="button"
          className="agent-inbox-toggle"
          aria-expanded={open}
          onClick={() => setOpen((o) => !o)}
        >
          Agent Inbox · {current.length}
          {needsYou > 0 && <span className="agent-inbox-waiting"> · {needsYou} waiting on you</span>}
        </button>
      )}
      {!empty && open && (
        <div className="agent-inbox-body">
          {current.length === 0 && <p className="agent-inbox-meta">Everything has been reviewed.</p>}
          {AGENT_GROUPS.map((group) => {
            const rows = current
              .filter((r) => groupOf(r.status) === group.id)
              .sort((a, b) => b.updatedAt - a.updatedAt || b.id - a.id);
            if (rows.length === 0) return null;
            return (
              <section key={group.id} aria-label={group.label}>
                <h3 className="agent-inbox-group">
                  {group.label} ({rows.length})
                </h3>
                <ul className="agent-inbox-list">{rows.map(item)}</ul>
              </section>
            );
          })}
          {reviewed.length > 0 && (
            <details>
              <summary>Reviewed ({reviewed.length})</summary>
              <ul className="agent-inbox-list">{reviewed.map(item)}</ul>
            </details>
          )}
        </div>
      )}
      {error && (
        <p className="agent-inbox-error" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
