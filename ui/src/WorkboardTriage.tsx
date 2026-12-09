import { useState, type FormEvent, type KeyboardEvent } from "react";
import { getPlaybooks, RECUR_CHOICES, type BoardAct, type BoardCard, type BoardLane, type PlaybookRow } from "./api";

/** The priority chip's choices, as the shell stores them. */
export const PRIORITY_CHOICES = [
  ["high", "High"],
  ["normal", "Normal"],
  ["low", "Low"],
] as const;

export type Priority = (typeof PRIORITY_CHOICES)[number][0];

/** A stored priority ("" is normal) as the chip's value. */
export function priorityValue(p: string): Priority {
  return p === "high" || p === "low" ? p : "normal";
}

/** The compact card's chip for a priority other than normal. */
export function priorityChip(p: string): string | null {
  const v = priorityValue(p);
  return v === "normal" ? null : (PRIORITY_CHOICES.find(([k]) => k === v)?.[1] ?? null);
}

export const QUEUED_NOTE = "Queued. It starts once no game is up, no chat is replying and other runs leave room. It reuses its own chat, or opens a new one.";
export const STEPS_HELP = "One step a line. [x] done, [>] doing, [-] skipped. The agent works from your version.";

/** `datetime-local` value for a unix-ms due time, in the person's local zone. */
export function dueLocalValue(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms)) return "";
  const d = new Date(ms);
  if (Number.isNaN(d.getTime())) return "";
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** Parse a `datetime-local` string to unix ms, or null when cleared. */
export function dueFromLocal(value: string): number | null {
  const trimmed = value.trim();
  if (!trimmed) return null;
  const ms = new Date(trimmed).getTime();
  return Number.isFinite(ms) ? ms : null;
}

type OnAct = (what: BoardAct, done?: string) => Promise<boolean>;

/** Under an open card: Agent: do this (Now or Queue), the priority chip,
 * Block with a reason or Unblock, your edit of the steps, and on the desktop
 * Start a flow and Make it recurring. */
export function CardTriage({
  card,
  lane,
  busy,
  desktop,
  blocking: controlledBlocking,
  onBlockingChange,
  steps: controlledSteps,
  onStepsChange,
  onAct,
  onWork,
  onPlaybook,
  onRecur,
  onError,
}: {
  card: BoardCard;
  lane: BoardLane;
  busy: boolean;
  /** Playbooks live on the computer; the web app leaves Start a flow out. */
  desktop: boolean;
  blocking?: string | null;
  onBlockingChange?: (next: string | null) => void;
  steps?: string | null;
  onStepsChange?: (next: string | null) => void;
  onAct: OnAct;
  onWork: () => void;
  onPlaybook: (id: string, name: string) => void;
  onRecur: (choice: number) => void;
  onError: (err: unknown) => void;
}) {
  const [localBlocking, setLocalBlocking] = useState<string | null>(null);
  const [localSteps, setLocalSteps] = useState<string | null>(null);
  const blocking = controlledBlocking !== undefined ? controlledBlocking : localBlocking;
  const setBlocking = onBlockingChange ?? setLocalBlocking;
  const steps = controlledSteps !== undefined ? controlledSteps : localSteps;
  const setSteps = onStepsChange ?? setLocalSteps;

  const savedDue = dueLocalValue(card.dueAt);
  const [dueDraft, setDueDraft] = useState(savedDue);
  const [prevSavedDue, setPrevSavedDue] = useState(savedDue);
  if (savedDue !== prevSavedDue) {
    setPrevSavedDue(savedDue);
    setDueDraft(savedDue);
  }

  const [playbooks, setPlaybooks] = useState<PlaybookRow[] | null>(null);
  const [pick, setPick] = useState("");
  const [recur, setRecur] = useState(0);
  const handOver = lane !== "done" && lane !== "blocked";

  function commitDue(value = dueDraft) {
    if (value === savedDue) return;
    const nextMs = dueFromLocal(value);
    if (value.trim() && nextMs === null) return;
    void onAct(
      { kind: "due", dueAt: nextMs },
      nextMs !== null ? "Due time saved. Pulse can remind you." : "Due time cleared.",
    );
  }

  function onDueKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (event.nativeEvent.isComposing || event.keyCode === 229) return;
    if (event.key === "Enter") {
      event.preventDefault();
      commitDue(event.currentTarget.value);
    }
  }

  async function block(event: FormEvent) {
    event.preventDefault();
    if (blocking === null || !blocking.trim()) return;
    if (await onAct({ kind: "block", reason: blocking }, "Moved to Needs Attention. The reason is saved where the work left off.")) {
      setBlocking(null);
    }
  }

  async function saveSteps(event: FormEvent) {
    event.preventDefault();
    if (steps === null) return;
    if (await onAct({ kind: "steps", text: steps }, "Steps saved. The agent works from your version.")) {
      setSteps(null);
    }
  }

  async function loadPlaybooks() {
    try {
      setPlaybooks((await getPlaybooks()).rows);
    } catch (err) {
      onError(err);
    }
  }

  const chosen = playbooks?.find((p) => p.id === pick);

  return (
    <div className="work-triage">
      {card.flow && <p className="card-status">{card.flow}</p>}
      {handOver && (
        <div className="card-buttons" role="group" aria-label="Agent: do this">
          <span className="card-status">Agent: do this</span>
          <button type="button" disabled={busy} onClick={onWork}>
            Now
          </button>
          {card.queued ? (
            <button
              type="button"
              className="quiet"
              disabled={busy}
              onClick={() => void onAct({ kind: "unqueue" }, "Taken off the queue.")}
            >
              Take off the queue
            </button>
          ) : (
            // Queue hands the card to the cabin's runner: desktop only, like Resume.
            lane !== "doing" &&
            desktop && (
              <button
                type="button"
                className="quiet"
                disabled={busy}
                title="Starts on its own once nothing else is running and no game is up"
                onClick={() => void onAct({ kind: "queue" }, QUEUED_NOTE)}
              >
                Queue
              </button>
            )
          )}
        </div>
      )}
      <div className="card-buttons">
        <label className="card-status">
          Priority{" "}
          <select
            aria-label="Priority"
            disabled={busy}
            value={priorityValue(card.priority)}
            onChange={(e) => void onAct({ kind: "priority", priority: e.target.value as Priority })}
          >
            {PRIORITY_CHOICES.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </label>
        <label className="card-status">
          Due{" "}
          <input
            type="datetime-local"
            aria-label="Due"
            value={dueDraft}
            onChange={(e) => setDueDraft(e.target.value)}
            onBlur={(e) => commitDue(e.currentTarget.value)}
            onKeyDown={onDueKeyDown}
          />
        </label>
        {lane === "blocked" ? (
          <button
            type="button"
            disabled={busy}
            onClick={() => void onAct({ kind: "unblock" }, "Unblocked. It is back in Todo.")}
          >
            Unblock
          </button>
        ) : (
          blocking === null && (
            <button type="button" className="quiet" disabled={busy} onClick={() => setBlocking("")}>
              Block…
            </button>
          )
        )}
        {steps === null && (
          <button type="button" className="quiet" disabled={busy} onClick={() => setSteps(card.stepsText)}>
            {card.steps.length > 0 ? "Edit steps" : "Add steps"}
          </button>
        )}
      </div>
      {blocking !== null && (
        <form className="board-block" aria-label="Block" onSubmit={(e) => void block(e)}>
          <input
            aria-label="What is it waiting on?"
            placeholder="What is it waiting on?"
            value={blocking}
            onChange={(e) => setBlocking(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing || e.keyCode === 229) return;
              if (e.key === "Escape") {
                e.stopPropagation();
                e.preventDefault();
                setBlocking(null);
              }
            }}
          />
          <div className="card-buttons">
            <button type="submit" disabled={busy || !blocking.trim()}>
              Block
            </button>
            <button type="button" className="quiet" onClick={() => setBlocking(null)}>
              Cancel
            </button>
          </div>
        </form>
      )}
      {steps !== null && (
        <form className="board-steps-edit" aria-label="Edit steps" onSubmit={(e) => void saveSteps(e)}>
          <textarea
            aria-label="Steps"
            rows={4}
            value={steps}
            onChange={(e) => setSteps(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing || e.keyCode === 229) return;
              if (e.key === "Escape") {
                e.stopPropagation();
                e.preventDefault();
                setSteps(null);
              }
            }}
          />
          <p className="card-status">{STEPS_HELP}</p>
          <div className="card-buttons">
            <button type="submit" disabled={busy}>
              Save steps
            </button>
            <button type="button" className="quiet" onClick={() => setSteps(null)}>
              Cancel
            </button>
          </div>
        </form>
      )}
      {handOver && desktop && (
        <div className="card-buttons" role="group" aria-label="Start a flow">
          {playbooks === null ? (
            <button type="button" className="quiet" disabled={busy} onClick={() => void loadPlaybooks()}>
              Start a flow
            </button>
          ) : (
            <>
              <select aria-label="Playbook" value={pick} onChange={(e) => setPick(e.target.value)}>
                <option value="">Pick a playbook</option>
                {playbooks.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </select>
              <button
                type="button"
                disabled={busy || !chosen}
                onClick={() => chosen && onPlaybook(chosen.id, chosen.name)}
              >
                Start
              </button>
            </>
          )}
        </div>
      )}
      {handOver && card.kind !== "Automation" && (
        <div className="card-buttons" role="group" aria-label="Make it recurring">
          <select aria-label="Schedule" value={recur} onChange={(e) => setRecur(Number(e.target.value))}>
            {RECUR_CHOICES.map((label, i) => (
              <option key={label} value={i}>
                {label}
              </option>
            ))}
          </select>
          <button type="button" className="quiet" disabled={busy} onClick={() => onRecur(recur)}>
            Make it recurring
          </button>
        </div>
      )}
    </div>
  );
}
