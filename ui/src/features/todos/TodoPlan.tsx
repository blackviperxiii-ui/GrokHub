import {
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
} from "react";
import {
  sessionToggleTodo,
  steerTask,
  stopTask,
  type PlanStateWire,
  type TodoWire,
  type Xp,
} from "../../api";
import { isPlanSummaryState } from "./planVisibility";
import { errorText } from "../../errorText";
import { TodoProgress } from "../../Progress";
import { useModalFocus } from "../../ui";
import { XpBar } from "../../xp";
import { copyText } from "../clipboard/copyText";
import { useRailSlot } from "../rail/RailContext";
import { useChatPlan } from "./chatPlanContext";
import { dedupeTodos, dismissPlan, publishManualToggle } from "./planStore";
import { SteerDraftsContext, useSteerDrafts, type SteerDraft } from "./steerDrafts";
import "./TodoPlan.css";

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
  /** True while a row is expanded or being steered, so a host keeps the plan up. */
  onHoldChange?: (held: boolean) => void;
  onComment?: (todo: TodoWire) => void;
  onCommentPlan?: () => void;
  onMarkDone?: () => void;
  /** When set, completed/stopped plans render as a one-line summary until expanded. */
  planState?: PlanStateWire;
  summaryLabel?: string;
  markDoneError?: string | null;
  xp?: Xp | null;
  onOpenObjectives?: () => void;
}

/** A row's state when it is neither open nor done, in words. */
const STATE_TAGS: Record<string, string> = {
  waiting_user: "Waiting on you",
  waiting_external: "Waiting on others",
  failed: "Failed",
  cancelled: "Stopped",
};

function normalizeLabel(text: string): string {
  return text.trim().replace(/\s+/g, " ").toLowerCase();
}

/** Returns `how` only when it adds information distinct from the step title. */
export function distinctHow(content: string, how?: string | null): string | null {
  if (!how) return null;
  const trimmed = how.trim();
  if (!trimmed) return null;
  if (normalizeLabel(trimmed) === normalizeLabel(content)) return null;
  return trimmed;
}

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
  const deduped = dedupeTodos(todos);
  const work = isWorkPlan(deduped);
  const rows: Array<{ todo: TodoWire; index: number }> = [];
  let done = 0;
  deduped.forEach((todo, index) => {
    // Plain plans hide cancelled steps; work-order plans keep them as stopped.
    if (todo.status === "cancelled" && !work) return;
    if (todo.status === "completed") done += 1;
    rows.push({ todo, index });
  });
  return {
    rows,
    done,
    total: rows.length,
    // Only a fully completed plan counts as done: failed or stopped rows stay for the user.
    allDone: rows.length > 0 && done === rows.length,
  };
}

/** Keep the rail plan visually steady: drop to compact only after height
 * falls below `compactBelow`, and stay compact until it rises to `expandAbove`. */
export function latchRailCompact(
  wasCompact: boolean,
  height: number,
  compactBelow: number,
  expandAbove: number,
): boolean {
  if (wasCompact) return height < expandAbove;
  return height < compactBelow;
}

function modelBadge(todo: TodoWire): string | null {
  return todo.model || null;
}

function todoKey(todo: TodoWire, index: number): string {
  return todo.id || `${index}-${todo.content}`;
}

function TodoTaskDetail({
  todo,
  onClose,
  onComment,
}: {
  todo: TodoWire;
  onClose: () => void;
  onComment?: (todo: TodoWire) => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  useModalFocus(box, true, undefined, onClose);
  useEffect(() => {
    close.current?.focus();
  }, []);
  const tag = todoStateTag(todo);
  const how = distinctHow(todo.content, todo.how);
  return (
    <div className="fix-backdrop" onClick={onClose}>
      <div
        ref={box}
        className="card fix-window todo-plan-detail-window"
        role="dialog"
        aria-modal="true"
        aria-label={`Details for ${todo.content}`}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="fix-head">
          <h2>{todo.content}</h2>
          <button
            ref={close}
            type="button"
            className="quiet todo-plan-detail-close"
            aria-label="Close"
            onClick={onClose}
          >
            X
          </button>
        </div>
        {tag && <p className={`todo-plan-state todo-plan-state--${todo.status}`}>{tag}</p>}
        {how && (
          <p>
            <span className="side-strong">How</span> {how}
          </p>
        )}
        {todo.order && (
          <p>
            <span className="side-strong">Order</span> {todo.order}
          </p>
        )}
        {(todo.findings?.length ?? 0) > 0 && (
          <div>
            <span className="side-strong">Result</span>
            <ul>
              {todo.findings!.map((line, i) => (
                <li key={`${i}:${line}`}>{line}</li>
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
                {todo.verification.checks!.map((check, i) => (
                  <li key={`${i}:${check}`}>{check}</li>
                ))}
              </ul>
            ) : (
              <p className="todo-plan-how">No checks listed.</p>
            )}
          </div>
        )}
        {!how && !todo.order && !(todo.findings?.length) && !todo.verification && (
          <p className="todo-plan-how">No extra detail for this step yet.</p>
        )}
        {onComment && (
          <div className="todo-plan-detail-comment">
            <button type="button" onClick={() => onComment(todo)}>
              Comment
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

function MarkDoneError({ message }: { message?: string | null }) {
  if (!message) return null;
  return (
    <p className="todo-plan-error" role="alert">
      {message}
    </p>
  );
}

function UnsentSteer({ text, onDismiss }: { text: string; onDismiss: () => void }) {
  const id = useId();
  const [copy, setCopy] = useState<"idle" | "copied" | "failed">("idle");
  const onCopy = async (button: HTMLButtonElement) => {
    const hadFocus = document.activeElement === button;
    const ok = await copyText(text);
    // The clipboard fallback selects a hidden textarea and drops focus with it.
    if (hadFocus && document.activeElement === document.body) button.focus({ preventScroll: true });
    setCopy(ok ? "copied" : "failed");
  };
  return (
    <div className="todo-plan-unsent" role="group" aria-labelledby={`${id}-note ${id}-text`}>
      <div className="todo-plan-unsent-body" role="status">
        <p id={`${id}-note`} className="todo-plan-unsent-note">
          This helper stopped before your instructions were sent.
        </p>
        <p id={`${id}-text`} className="todo-plan-unsent-text">
          {text}
        </p>
      </div>
      {copy === "failed" && (
        <p className="todo-plan-unsent-failed" role="alert">
          Couldn't copy. Select the text to copy it.
        </p>
      )}
      <div className="todo-plan-unsent-actions">
        <button type="button" onClick={(event) => void onCopy(event.currentTarget)}>
          {copy === "copied" ? "Copied" : "Copy"}
        </button>
        <button type="button" className="quiet" onClick={onDismiss}>
          Dismiss
        </button>
      </div>
    </div>
  );
}

function UnsentSteerList({ unsent, onDismiss }: { unsent: readonly SteerDraft[]; onDismiss: (id: number) => void }) {
  return unsent.map((d) => <UnsentSteer key={d.id} text={d.text} onDismiss={() => onDismiss(d.id)} />);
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
  onHoldChange,
  onComment,
  onCommentPlan,
  onMarkDone,
  planState,
  summaryLabel,
  markDoneError,
  xp,
  onOpenObjectives,
}: TodoPlanProps) {
  const idPrefix = useId();
  const summary = planState && isPlanSummaryState(planState);
  const [collapsed, setCollapsed] = useState(defaultCollapsed);
  const [summaryOpen, setSummaryOpen] = useState(false);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [detailKey, setDetailKey] = useState<string | null>(null);
  const { drafts, draft, unsent } = useSteerDrafts(conversationId);
  const steerOpen = draft?.worker ?? null;
  const steerText = draft?.text ?? "";
  const [note, setNote] = useState<string | null>(null);
  const [busyWorkers, setBusyWorkers] = useState<ReadonlySet<string>>(() => new Set());
  const inFlight = useRef(new Set<string>());
  const toggleSeqRef = useRef(new Map<string, number>());
  const [shownChat, setShownChat] = useState(conversationId);
  const chatRef = useRef(conversationId);
  const { rows, done, total, allDone } = summarizeTodos(todos);
  const work = isWorkPlan(todos);
  const detail = detailKey === null ? null : rows.find((row) => todoKey(row.todo, row.index) === detailKey)?.todo ?? null;

  // Another chat: drop this one's open row and error. Steer drafts reset with their store.
  if (shownChat !== conversationId) {
    setShownChat(conversationId);
    setExpanded(null);
    setDetailKey(null);
    setNote(null);
  }

  // Steer only reaches a helper that is still working.
  const steerLive =
    steerOpen !== null && rows.some((r) => r.todo.worker === steerOpen && r.todo.status === "in_progress");
  useLayoutEffect(() => {
    drafts.retire((worker) =>
      todos.some((t) => t.worker === worker && t.status === "in_progress"),
    );
  }, [drafts, todos]);

  const held = expanded !== null || steerLive || detailKey !== null || unsent.length > 0;
  useEffect(() => {
    chatRef.current = conversationId;
  }, [conversationId]);
  useEffect(() => {
    onHoldChange?.(held);
  }, [held, onHoldChange]);
  useEffect(() => () => onHoldChange?.(false), [onHoldChange]);

  if (total === 0) return null;

  if (summary && summaryLabel) {
    return (
      <SteerDraftsContext.Provider value={drafts}>
        <ChatPlanSummary
          label={summaryLabel}
          expanded={summaryOpen}
          onExpandedChange={setSummaryOpen}
          todos={todos}
          conversationId={conversationId}
          surface={surface}
          linked={linked}
          onTodos={onTodos}
          onAddToBoard={onAddToBoard}
          onError={onError}
          onComment={onComment}
          onCommentPlan={onCommentPlan}
          onMarkDone={onMarkDone}
          markError={markDoneError}
          xp={xp}
          onOpenObjectives={onOpenObjectives}
        />
      </SteerDraftsContext.Provider>
    );
  }

  const handleToggle = (index: number, nextDone: boolean) => {
    if (onToggle) {
      void Promise.resolve(onToggle(index, nextDone)).catch((err) => onError?.(errorText(err)));
      return;
    }
    if (!conversationId || typeof sessionToggleTodo !== "function") return;
    const chat = conversationId;
    const key = `${chat}:todo:${index}`;
    const nextSeq = (toggleSeqRef.current.get(key) ?? 0) + 1;
    toggleSeqRef.current.set(key, nextSeq);
    void sessionToggleTodo(chat, index, nextDone).then(
      (next) => {
        if (chatRef.current === chat && toggleSeqRef.current.get(key) === nextSeq) {
          publishManualToggle(chat, next);
          onTodos?.(next);
        }
      },
      (err) => {
        if (chatRef.current === chat && toggleSeqRef.current.get(key) === nextSeq) {
          onError?.(errorText(err));
        }
      },
    );
  };

  /** Run one Stop or Steer call per helper at a time; late answers from another chat are dropped. */
  function runOnce(worker: string, call: (chat: string) => Promise<unknown>, onDone: () => void) {
    if (!conversationId) return;
    const chat = conversationId;
    const key = `${chat}:${worker}`;
    if (inFlight.current.has(key)) return;
    inFlight.current.add(key);
    setBusyWorkers(new Set(inFlight.current));
    call(chat)
      .then(
        () => {
          if (chatRef.current === chat) onDone();
        },
        (err) => {
          if (chatRef.current === chat) setNote(errorText(err));
        },
      )
      .finally(() => {
        inFlight.current.delete(key);
        setBusyWorkers(new Set(inFlight.current));
      });
  }

  function haltWorker(worker: string) {
    runOnce(worker, (chat) => stopTask(chat, worker), () => setNote(null));
  }

  function closeSteer() {
    drafts.close();
  }

  function steer(event: FormEvent, worker: string) {
    event.preventDefault();
    const words = steerText.trim();
    if (!words || !draft) return;
    const { id } = draft;
    // Settle on the store itself: this view may be gone before the answer lands.
    const send = async (chat: string) => {
      drafts.beginSend(id);
      try {
        await steerTask(chat, worker, words);
      } catch (err) {
        drafts.settle(id, false);
        throw err;
      }
      drafts.settle(id, true);
    };
    runOnce(worker, send, () => setNote(null));
  }

  function steerKeys(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "Escape") {
      event.preventDefault();
      closeSteer();
    }
  }

  function openDetail(key: string) {
    setDetailKey(key);
    setExpanded(key);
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
        {collapsed && onOpenObjectives && (
          <button type="button" className="quiet" onClick={onOpenObjectives}>
            Open Objectives
          </button>
        )}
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

      <MarkDoneError message={markDoneError} />
      <UnsentSteerList unsent={unsent} onDismiss={drafts.dismiss} />

      {!collapsed && (
        <ul className="todo-plan-list" aria-label={work ? "Work orders" : undefined}>
          {rows.map(({ todo, index }) => {
            const checked = todo.status === "completed";
            const active = todo.status === "in_progress";
            const tag = todoStateTag(todo);
            const phase = workOrderPhase(todo);
            const key = todoKey(todo, index);
            const open = expanded === key;
            const badge = modelBadge(todo);
            const busy = Boolean(todo.worker && busyWorkers.has(`${conversationId}:${todo.worker}`));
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
                      onClick={() => {
                        if (open) {
                          setExpanded(null);
                          setDetailKey(null);
                        } else {
                          openDetail(key);
                        }
                      }}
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
                          disabled={busy}
                          onClick={() => drafts.open(steerOpen === todo.worker ? null : todo.worker ?? null)}
                        >
                          Steer
                        </button>
                        <button
                          type="button"
                          aria-label={`Stop ${todo.content}`}
                          aria-busy={busy || undefined}
                          disabled={busy}
                          onClick={() => haltWorker(todo.worker!)}
                        >
                          Stop
                        </button>
                      </span>
                    )}
                  </div>
                  {steerLive && steerOpen === todo.worker && todo.worker && (
                    <form className="todo-plan-steer" onSubmit={(event) => steer(event, todo.worker!)}>
                      <input
                        autoFocus
                        aria-label={`What ${todo.content} should do next`}
                        placeholder="Tell this helper what to do next"
                        value={steerText}
                        onChange={(e) => drafts.edit(e.target.value)}
                        onKeyDown={steerKeys}
                      />
                      <button type="submit" disabled={busy || !steerText.trim()}>
                        Send
                      </button>
                      <button type="button" className="quiet" onClick={closeSteer}>
                        Cancel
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
                            {todo.findings!.map((line, i) => (
                              <li key={`${i}:${line}`}>{line}</li>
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
                              {todo.verification.checks!.map((check, i) => (
                                <li key={`${i}:${check}`}>{check}</li>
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
            const plainHow = distinctHow(todo.content, todo.how);
            const titleId = `${idPrefix}-todo-${index}`;
            return (
              <li
                key={key}
                className={`todo-plan-row${checked ? " is-done" : ""}${active ? " is-active" : ""}`}
              >
                <div className="todo-plan-label">
                  <input
                    type="checkbox"
                    checked={checked}
                    aria-labelledby={titleId}
                    onChange={() => handleToggle(index, !checked)}
                  />
                  <button
                    type="button"
                    className="todo-plan-open"
                    aria-labelledby={tag ? `${titleId} ${titleId}-state` : titleId}
                    onClick={() => openDetail(key)}
                  >
                    <span id={titleId} className="todo-plan-text">{todo.content}</span>
                    {tag && (
                      <span id={`${titleId}-state`} className={`todo-plan-state todo-plan-state--${todo.status}`}>
                        {tag}
                      </span>
                    )}
                  </button>
                </div>
                {!compact && !omitFiller && plainHow && <span className="todo-plan-how">{plainHow}</span>}
              </li>
            );
          })}
        </ul>
      )}

      {note && (
        <p className="note" role="alert">
          {note}
        </p>
      )}

      {!collapsed && xp && !compact && !omitFiller && <XpBar xp={xp} />}

      {!collapsed && (onAddToBoard || onOpenObjectives) && (
        <div className="todo-plan-actions">
          {onAddToBoard && (
            <button type="button" className="quiet" onClick={() => void onAddToBoard()}>
              {linked ? "On board ✓" : "Add to board"}
            </button>
          )}
          {onOpenObjectives && (
            <button type="button" className="quiet" onClick={onOpenObjectives}>
              Open Objectives
            </button>
          )}
        </div>
      )}

      {!collapsed && allDone && (onMarkDone || onCommentPlan) && (
        <div className="todo-plan-actions todo-plan-done-actions">
          {onMarkDone && (
            <button type="button" onClick={onMarkDone}>
              Mark done
            </button>
          )}
          {onCommentPlan && (
            <button type="button" className="quiet" onClick={onCommentPlan}>
              Comment
            </button>
          )}
        </div>
      )}

      {detail && (
        <TodoTaskDetail todo={detail} onClose={() => setDetailKey(null)} onComment={onComment} />
      )}
    </div>
  );
}

const RAIL_PLAN_MAX = 200;
const RAIL_COMPACT_BELOW = 120;
const RAIL_EXPAND_ABOVE = 168;

/** Collapsed done/stopped line with optional full steps and Mark done. */
export function ChatPlanSummary({
  label,
  expanded,
  onExpandedChange,
  todos,
  conversationId,
  surface,
  linked = false,
  onTodos,
  onAddToBoard,
  onError,
  onComment,
  onCommentPlan,
  onMarkDone,
  markError,
  xp,
  onOpenObjectives,
}: {
  label: string;
  expanded: boolean;
  onExpandedChange: (open: boolean) => void;
  todos: readonly TodoWire[];
  conversationId?: string;
  surface: TodoSurface;
  linked?: boolean;
  onTodos?: (next: TodoWire[]) => void;
  onAddToBoard?: () => void | Promise<void>;
  onError?: (message: string) => void;
  onComment?: (todo: TodoWire) => void;
  onCommentPlan?: () => void;
  onMarkDone?: () => void;
  markError?: string | null;
  xp?: Xp | null;
  onOpenObjectives?: () => void;
}) {
  const { drafts, unsent } = useSteerDrafts(conversationId);
  // A draft still open when the summary appears belonged to the live plan it replaced.
  useLayoutEffect(() => drafts.retire(() => false), [drafts]);
  const planShown = expanded && summarizeTodos(todos).total > 0;
  return (
    <div
      className={`todo-plan-summary todo-plan-summary--${surface}`}
      data-testid="todo-plan-summary"
    >
      <div className="todo-plan-summary-head">
        <button
          type="button"
          className="quiet todo-plan-summary-toggle"
          aria-expanded={expanded}
          onClick={() => onExpandedChange(!expanded)}
        >
          {label}
        </button>
        {!expanded && onOpenObjectives && (
          <button type="button" className="quiet" onClick={onOpenObjectives}>
            Open Objectives
          </button>
        )}
        {!expanded && onMarkDone && (
          <button type="button" className="quiet" onClick={onMarkDone}>
            Mark done
          </button>
        )}
      </div>
      {!planShown && (
        <>
          <MarkDoneError message={markError} />
          <UnsentSteerList unsent={unsent} onDismiss={drafts.dismiss} />
        </>
      )}
      {expanded && (
        <SteerDraftsContext.Provider value={drafts}>
          <TodoPlan
            todos={todos}
            conversationId={conversationId}
            surface={surface === "rail" ? "inline" : surface}
            defaultCollapsed={false}
            linked={linked}
            onTodos={onTodos}
            onAddToBoard={onAddToBoard}
            onError={onError}
            onComment={onComment}
            onCommentPlan={onCommentPlan}
            onMarkDone={onMarkDone}
            markDoneError={markError}
            xp={xp}
            onOpenObjectives={onOpenObjectives}
          />
        </SteerDraftsContext.Provider>
      )}
    </div>
  );
}

/** Chat right-rail host for `TodoPlan`. A completed plan stays until the user
 * marks it done. */
export function RailTodoPlan({
  todos,
  conversationId,
  linked = false,
  onTodos,
  onAddToBoard,
  onError,
  onComment,
  onCommentPlan,
  onMarkDone,
  planState,
  summaryLabel,
  xp,
  onOpenObjectives,
}: {
  todos: readonly TodoWire[];
  conversationId: string;
  linked?: boolean;
  onTodos?: (next: TodoWire[]) => void;
  onAddToBoard?: () => void | Promise<void>;
  onError?: (message: string) => void;
  onComment?: (todo: TodoWire) => void;
  onCommentPlan?: () => void;
  onMarkDone?: () => void;
  planState?: PlanStateWire;
  summaryLabel?: string;
  xp?: Xp | null;
  onOpenObjectives?: () => void;
}) {
  const { total, allDone } = summarizeTodos(todos);
  const chatPlan = useChatPlan();
  const planId = `${conversationId}:${todos.map((t) => t.id).join("|")}`;
  const [dismissedId, setDismissedId] = useState<string | null>(null);
  const [compact, setCompact] = useState(true);
  const [prevHeight, setPrevHeight] = useState<number | null>(null);
  const dismissed = dismissedId === planId && allDone && !onMarkDone;

  const slot = useRailSlot({
    id: "todos",
    priority: 0,
    displayPriority: -2,
    value: "critical",
    hasContent: total > 0 && !dismissed,
    minHeight: 96,
    maxHeight: RAIL_PLAN_MAX,
    compactHeight: 80,
    narrowMinHeight: 80,
  });

  if (prevHeight !== slot.placement.height) {
    setPrevHeight(slot.placement.height);
    const nextCompact = latchRailCompact(
      compact,
      slot.placement.height,
      RAIL_COMPACT_BELOW,
      RAIL_EXPAND_ABOVE,
    );
    if (nextCompact !== compact) setCompact(nextCompact);
  }

  if (!slot.visible || total === 0 || dismissed) return null;

  return (
    <section className="card side-glance rail-slot todo-plan-card" aria-label="Agent plan" {...slot.slotProps}>
      <TodoPlan
        todos={todos}
        conversationId={conversationId}
        surface="rail"
        compact={compact}
        omitFiller={slot.placement.omitFiller}
        linked={linked}
        onTodos={onTodos}
        onAddToBoard={onAddToBoard}
        onError={onError}
        onComment={onComment}
        onCommentPlan={onCommentPlan}
        onMarkDone={
          onMarkDone ??
          (() => {
            dismissPlan(conversationId, planId);
            setDismissedId(planId);
          })
        }
        planState={planState}
        summaryLabel={summaryLabel}
        markDoneError={chatPlan?.conversationId === conversationId ? chatPlan.markDoneError : null}
        xp={xp}
        onOpenObjectives={onOpenObjectives}
      />
    </section>
  );
}
