import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  sessionToggleTodo,
  steerTask,
  stopTask,
  type TodoWire,
} from "../../api";
import { errorText } from "../../errorText";
import { TodoProgress } from "../../Progress";
import { useRailSlot } from "../rail/RailContext";

/** Delay before an all-done plan exits the right rail automatically. */
export const DONE_EXIT_MS = 3000;

export type TodoSurface = "rail" | "pill" | "code" | "inline";

export interface TodoPlanProps {
  todos: readonly TodoWire[];
  conversationId?: string;
  surface: TodoSurface;
  compact?: boolean;
  omitFiller?: boolean;
  linked?: boolean;
  defaultCollapsed?: boolean;
  title?: string;
  onToggle?: (index: number, nextDone: boolean) => void | Promise<void>;
  onTodos?: (next: TodoWire[]) => void;
  onAddToBoard?: () => void | Promise<void>;
  onError?: (message: string) => void;
}

/** A row's state when it is neither open nor done, in words. */
const STATE_TAGS: Record<string, string> = {
  waiting_user: "Waiting on you",
  waiting_external: "Waiting on others",
  failed: "Failed",
  cancelled: "Stopped",
};

/** Milestone label for a work-order plan row. */
export function workOrderPhase(todo: TodoWire): string {
  if (todo.status === "pending") return "queued";
  if (todo.status === "completed") return "done";
  if (todo.status === "cancelled") return "stopped";
  if (todo.status === "failed") {
    if (todo.findings?.some((f) => f.includes("failed: stalled") || f === "failed: stalled")) {
      return "failed: stalled";
    }
    return "failed";
  }
  if (todo.status === "waiting_user") return "needs you";
  if (todo.status === "waiting_external") return "waiting";
  if (todo.status === "in_progress" && todo.verification?.verdict === "checking") {
    return "checking";
  }
  if (todo.status === "in_progress") return "working";
  return todo.status;
}

export function todoStateTag(todo: TodoWire | string): string | undefined {
  if (typeof todo === "string") return STATE_TAGS[todo];
  const phase = workOrderPhase(todo);
  if (phase === "failed: stalled") return "failed: stalled";
  if (phase === "queued" || phase === "working" || phase === "checking" || phase === "done") {
    return phase;
  }
  if (phase === "stopped") return "Stopped";
  if (phase === "needs you") return "Waiting on you";
  if (phase === "waiting") return "Waiting on others";
  return STATE_TAGS[todo.status];
}

/** True when any row is a work-order ledger row. */
export function isWorkPlan(todos: readonly TodoWire[]): boolean {
  return todos.some((t) => Boolean(t.worker || t.order || t.verification));
}

export function summarizeTodos(todos: readonly TodoWire[]): {
  rows: Array<{ todo: TodoWire; index: number }>;
  done: number;
  total: number;
  allDone: boolean;
} {
  const work = isWorkPlan(todos);
  const rows: Array<{ todo: TodoWire; index: number }> = [];
  let done = 0;
  todos.forEach((todo, index) => {
    // Plain plans hide cancelled steps; work-order plans keep them as stopped.
    if (todo.status === "cancelled" && !work) return;
    if (todo.status === "completed") done += 1;
    rows.push({ todo, index });
  });
  const open = rows.some((r) =>
    ["pending", "in_progress", "waiting_user", "waiting_external"].includes(r.todo.status),
  );
  return {
    rows,
    done,
    total: rows.length,
    allDone: rows.length > 0 && !open && rows.every((r) => r.todo.status === "completed" || r.todo.status === "cancelled" || r.todo.status === "failed"),
  };
}

function modelBadge(todo: TodoWire): string | null {
  const bits: string[] = [];
  if (todo.model) bits.push(todo.model);
  if (todo.rung != null) bits.push(`rung ${todo.rung}`);
  return bits.length ? bits.join(" · ") : null;
}

export function TodoPlan({
  todos,
  conversationId,
  surface,
  compact = false,
  omitFiller = false,
  linked = false,
  defaultCollapsed = surface === "inline",
  title = "Plan",
  onToggle,
  onTodos,
  onAddToBoard,
  onError,
}: TodoPlanProps) {
  const [collapsed, setCollapsed] = useState(defaultCollapsed);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [steerOpen, setSteerOpen] = useState<string | null>(null);
  const [steerText, setSteerText] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const { rows, done, total } = summarizeTodos(todos);
  const work = isWorkPlan(todos);
  if (total === 0) return null;

  const handleToggle = (index: number, nextDone: boolean) => {
    if (onToggle) {
      void Promise.resolve(onToggle(index, nextDone)).catch((err) => onError?.(String(err)));
      return;
    }
    if (!conversationId || typeof sessionToggleTodo !== "function") return;
    void sessionToggleTodo(conversationId, index, nextDone).then(
      (next) => onTodos?.(next),
      (err) => onError?.(String(err)),
    );
  };

  function haltWorker(worker: string) {
    if (!conversationId) return;
    stopTask(conversationId, worker).then(
      () => setNote(null),
      (err) => setNote(errorText(err)),
    );
  }

  function steer(event: FormEvent, worker: string) {
    event.preventDefault();
    const words = steerText.trim();
    if (!words || !conversationId) return;
    steerTask(conversationId, worker, words).then(
      () => {
        setSteerText("");
        setSteerOpen(null);
        setNote(null);
      },
      (err) => setNote(errorText(err)),
    );
  }

  return (
    <div
      className={`todo-plan todo-plan--${surface}${compact ? " is-compact" : ""}${work ? " is-work" : ""}`}
      data-surface={surface}
      data-testid="todo-plan"
      data-work={work ? "true" : undefined}
    >
      <div className="todo-plan-head">
        <span className="side-strong">{title}</span>
        <TodoProgress done={done} total={total} label={`${title} progress`} />
        {defaultCollapsed && (
          <button
            type="button"
            className="quiet"
            aria-expanded={!collapsed}
            onClick={() => setCollapsed((prev) => !prev)}
          >
            {collapsed ? "Show steps" : "Hide"}
          </button>
        )}
      </div>

      {!collapsed && (
        <ul className="todo-plan-list" aria-label={work ? "Work orders" : undefined}>
          {rows.map(({ todo, index }) => {
            const checked = todo.status === "completed";
            const active = todo.status === "in_progress";
            const tag = todoStateTag(todo);
            const phase = workOrderPhase(todo);
            const key = todo.id || `${index}-${todo.content}`;
            const open = expanded === key;
            const badge = modelBadge(todo);
            if (work) {
              return (
                <li
                  key={key}
                  className={`todo-plan-row todo-plan-work${checked ? " is-done" : ""}${active ? " is-active" : ""}`}
                  data-phase={phase}
                  data-testid={`plan-row-${todo.id || index}`}
                >
                  <div className="todo-plan-work-head">
                    <button
                      type="button"
                      className="todo-plan-expand"
                      aria-expanded={open}
                      aria-label={`${open ? "Hide" : "Show"} details for ${todo.content}`}
                      onClick={() => setExpanded(open ? null : key)}
                    >
                      <span className="todo-plan-text">{todo.content}</span>
                      {tag && (
                        <span className={`todo-plan-state todo-plan-state--${todo.status}`}>{tag}</span>
                      )}
                      {badge && <span className="todo-plan-badge">{badge}</span>}
                    </button>
                    {todo.worker && conversationId && active && (
                      <span className="todo-plan-row-actions">
                        <button
                          type="button"
                          aria-expanded={steerOpen === todo.worker}
                          aria-label={`Steer ${todo.content}`}
                          onClick={() => {
                            setSteerOpen(steerOpen === todo.worker ? null : todo.worker ?? null);
                            setSteerText("");
                          }}
                        >
                          Steer
                        </button>
                        <button
                          type="button"
                          aria-label={`Stop ${todo.content}`}
                          onClick={() => haltWorker(todo.worker!)}
                        >
                          Stop
                        </button>
                      </span>
                    )}
                  </div>
                  {steerOpen === todo.worker && todo.worker && (
                    <form className="todo-plan-steer" onSubmit={(event) => steer(event, todo.worker!)}>
                      <input
                        autoFocus
                        aria-label={`What ${todo.content} should do next`}
                        placeholder="Tell this helper what to do next"
                        value={steerText}
                        onChange={(e) => setSteerText(e.target.value)}
                      />
                      <button type="submit" disabled={!steerText.trim()}>
                        Send
                      </button>
                    </form>
                  )}
                  {open && (
                    <div className="todo-plan-detail" data-testid={`plan-detail-${todo.id || index}`}>
                      {todo.order && (
                        <p>
                          <span className="side-strong">Order</span> {todo.order}
                        </p>
                      )}
                      {(todo.findings?.length ?? 0) > 0 && (
                        <div>
                          <span className="side-strong">Report</span>
                          <ul>
                            {todo.findings!.map((line) => (
                              <li key={line}>{line}</li>
                            ))}
                          </ul>
                        </div>
                      )}
                      {todo.verification && (
                        <div>
                          <span className="side-strong">
                            Checks
                            {todo.verification.verdict ? ` (${todo.verification.verdict})` : ""}
                          </span>
                          {(todo.verification.checks?.length ?? 0) > 0 ? (
                            <ul>
                              {todo.verification.checks!.map((check) => (
                                <li key={check}>{check}</li>
                              ))}
                            </ul>
                          ) : (
                            <p className="todo-plan-how">No checks listed.</p>
                          )}
                        </div>
                      )}
                    </div>
                  )}
                </li>
              );
            }
            return (
              <li
                key={key}
                className={`todo-plan-row${checked ? " is-done" : ""}${active ? " is-active" : ""}`}
              >
                <label className="todo-plan-label">
                  <input
                    type="checkbox"
                    checked={checked}
                    aria-label={todo.content}
                    onChange={() => handleToggle(index, !checked)}
                  />
                  <span className="todo-plan-text">{todo.content}</span>
                  {tag && (
                    <span className={`todo-plan-state todo-plan-state--${todo.status}`}>{tag}</span>
                  )}
                </label>
                {!compact && !omitFiller && todo.how && <span className="todo-plan-how">{todo.how}</span>}
              </li>
            );
          })}
        </ul>
      )}

      {note && <p className="note">{note}</p>}

      {!collapsed && onAddToBoard && (
        <div className="todo-plan-actions">
          <button type="button" className="quiet" onClick={() => void onAddToBoard()}>
            {linked ? "On board ✓" : "Add to board"}
          </button>
        </div>
      )}
    </div>
  );
}

/** Chat right-rail host for `TodoPlan` with a 3-second done auto-exit. */
export function RailTodoPlan({
  todos,
  conversationId,
  linked = false,
  onTodos,
  onAddToBoard,
  onError,
}: {
  todos: readonly TodoWire[];
  conversationId: string;
  linked?: boolean;
  onTodos?: (next: TodoWire[]) => void;
  onAddToBoard?: () => void | Promise<void>;
  onError?: (message: string) => void;
}) {
  const { total, allDone } = summarizeTodos(todos);
  const [dismissedKey, setDismissedKey] = useState<string | null>(null);
  const timerRef = useRef<number | null>(null);
  const planKey = `${conversationId}:${todos.map((t) => `${t.id}:${t.status}`).join("|")}`;
  const dismissed = dismissedKey === planKey && allDone;

  useEffect(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    if (!allDone) return;
    timerRef.current = window.setTimeout(() => {
      timerRef.current = null;
      setDismissedKey(planKey);
    }, DONE_EXIT_MS);
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
        timerRef.current = null;
      }
    };
  }, [allDone, planKey]);

  const slot = useRailSlot({
    id: "todos",
    priority: 0,
    value: "critical",
    hasContent: total > 0 && !dismissed,
    minHeight: 96,
    maxHeight: 320,
    compactHeight: 80,
    narrowMinHeight: 80,
  });

  if (!slot.visible || total === 0 || dismissed) return null;

  return (
    <section className="card side-glance rail-slot todo-plan-card" aria-label="Agent plan" {...slot.slotProps}>
      <TodoPlan
        todos={todos}
        conversationId={conversationId}
        surface="rail"
        compact={slot.placement.mode === "compact"}
        omitFiller={slot.placement.omitFiller}
        linked={linked}
        onTodos={onTodos}
        onAddToBoard={onAddToBoard}
        onError={onError}
      />
    </section>
  );
}
