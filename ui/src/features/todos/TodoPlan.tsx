import { useEffect, useRef, useState } from "react";
import { sessionToggleTodo, type TodoWire } from "../../api";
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
};

export function todoStateTag(status: string): string | undefined {
  return STATE_TAGS[status];
}

export function summarizeTodos(todos: readonly TodoWire[]): {
  rows: Array<{ todo: TodoWire; index: number }>;
  done: number;
  total: number;
  allDone: boolean;
} {
  const rows: Array<{ todo: TodoWire; index: number }> = [];
  let done = 0;
  todos.forEach((todo, index) => {
    if (todo.status === "cancelled") return;
    if (todo.status === "completed") done += 1;
    rows.push({ todo, index });
  });
  return {
    rows,
    done,
    total: rows.length,
    allDone: rows.length > 0 && done === rows.length,
  };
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
  const { rows, done, total } = summarizeTodos(todos);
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

  return (
    <div
      className={`todo-plan todo-plan--${surface}${compact ? " is-compact" : ""}`}
      data-surface={surface}
      data-testid="todo-plan"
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
        <ul className="todo-plan-list">
          {rows.map(({ todo, index }) => {
            const checked = todo.status === "completed";
            const active = todo.status === "in_progress";
            const tag = todoStateTag(todo.status);
            return (
              <li
                key={todo.id || `${index}-${todo.content}`}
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
