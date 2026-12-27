import { errorText } from "./errorText";
import { useCallback, useEffect, useId, useRef, useState, type FormEvent } from "react";
import {
  getQueue,
  getTaskDetail,
  onTasksChanged,
  steerTask,
  stopTask,
  type Queue,
  type QueueTask,
  type TaskDetail,
} from "./api";

/** Helpers of this chat: a task with a model is a helper, live or ended. */
function chatHelpers(tasks: QueueTask[]): QueueTask[] {
  return tasks.filter((task) => task.model !== undefined);
}

function progressLine(task: QueueTask): string {
  const p = task.progress;
  if (!p) return "";
  const steps = p.steps === 1 ? "1 step" : `${p.steps} steps`;
  return p.lastStep ? `${steps}, last ${p.lastStep}` : steps;
}

export function formatHelperTime(seconds: number): string {
  const n = Math.max(0, Math.floor(seconds));
  return n < 60 ? `${n}s` : `${Math.floor(n / 60)}m ${n % 60}s`;
}

function oneLine(text: string): string {
  const line = text
    .split(/\r?\n/)
    .map((part) => part.trim())
    .find(Boolean);
  if (!line) return "";
  return line.length > 96 ? `${line.slice(0, 95)}…` : line;
}

function endState(task: QueueTask): string | null {
  if (task.status === "stopped") return "Stopped";
  if (task.status === "failed") return "Failed";
  return null;
}

function branchSeconds(task: QueueTask, readAt: number, now: number): number {
  const base = task.progress?.seconds ?? 0;
  if (!task.live) return base;
  return base + Math.max(0, Math.floor((now - readAt) / 1000));
}

/** The queue's helpers and when they were read, which the live timers count from. */
function readHelpers(queue: Queue | null): { helpers: QueueTask[]; at: number } {
  return { helpers: chatHelpers(queue?.tasks ?? []), at: Date.now() };
}

/**
 * The chat's helpers, above the composer: live last step, a timer on each
 * branch and a total, Steer and Stop while one runs. A finished helper stays
 * as a check with a one-line result; stopped and failed keep that end state.
 * The chevron expands steps and the full result. Reads the queue when this
 * chat's tasks change, so it adds no polling. Desktop only: a browser can't
 * steer. Another chat starts clean.
 */
export function HelperStrip({ conversationId }: { conversationId: string }) {
  return <ChatHelperStrip key={conversationId} conversationId={conversationId} />;
}

function ChatHelperStrip({ conversationId }: { conversationId: string }) {
  const idPrefix = useId();
  const steerFormId = (id: string) => `${idPrefix}-steer-${id.replace(/[^a-zA-Z0-9_-]/g, "_")}`;

  const [{ helpers, at: readAt }, setRead] = useState<{ helpers: QueueTask[]; at: number }>({ helpers: [], at: 0 });
  const [queueError, setQueueError] = useState<string | null>(null);
  const [retryingQueue, setRetryingQueue] = useState(false);
  const [open, setOpen] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [details, setDetails] = useState<Record<string, TaskDetail>>({});
  const [detailErrors, setDetailErrors] = useState<Record<string, string>>({});
  const [text, setText] = useState("");
  const [steering, setSteering] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const asked = useRef(0);
  const mountedRef = useRef(true);
  const detailAsked = useRef<Record<string, number>>({});
  const detailInFlight = useRef<Set<string>>(new Set());
  const detailLoaded = useRef<Set<string>>(new Set());
  const detailFailed = useRef<Set<string>>(new Set());
  const steerButtons = useRef<Record<string, HTMLButtonElement | null>>({});

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const loadQueue = useCallback(() => {
    const mine = ++asked.current;
    getQueue(conversationId).then(
      (queue: Queue | null) => {
        if (mine !== asked.current) return;
        setQueueError(null);
        setRetryingQueue(false);
        setRead(readHelpers(queue));
      },
      (err) => {
        if (mine !== asked.current) return;
        setQueueError(errorText(err));
        setRetryingQueue(false);
      },
    );
  }, [conversationId]);

  useEffect(() => {
    let dropped = false;
    const ask = asked;
    let stop: (() => void) | undefined;
    onTasksChanged((changed) => {
      if (!dropped && changed === conversationId) loadQueue();
    }).then(
      (unlisten) => {
        if (dropped) {
          unlisten();
          return;
        }
        stop = unlisten;
        loadQueue();
      },
      () => {
        if (!dropped) loadQueue();
      },
    );
    return () => {
      dropped = true;
      ask.current += 1;
      stop?.();
    };
  }, [conversationId, loadQueue]);

  useEffect(() => {
    if (!helpers.some((task) => task.live)) return;
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [helpers]);

  const fetchDetail = useCallback(
    (id: string) => {
      const req = (detailAsked.current[id] ?? 0) + 1;
      detailAsked.current[id] = req;
      detailInFlight.current.add(id);
      detailFailed.current.delete(id);
      getTaskDetail(conversationId, id).then(
        (detail) => {
          detailInFlight.current.delete(id);
          if (!mountedRef.current || detailAsked.current[id] !== req) return;
          detailLoaded.current.add(id);
          setDetails((nowDetails) => ({ ...nowDetails, [id]: detail }));
          setDetailErrors((nowErrors) => {
            if (!(id in nowErrors)) return nowErrors;
            const next = { ...nowErrors };
            delete next[id];
            return next;
          });
        },
        (err) => {
          detailInFlight.current.delete(id);
          if (!mountedRef.current || detailAsked.current[id] !== req) return;
          detailFailed.current.add(id);
          setDetailErrors((nowErrors) => ({ ...nowErrors, [id]: errorText(err) }));
        },
      );
    },
    [conversationId],
  );

  useEffect(() => {
    for (const task of helpers) {
      if (task.live) continue;
      if (
        detailLoaded.current.has(task.id) ||
        detailFailed.current.has(task.id) ||
        detailInFlight.current.has(task.id)
      ) {
        continue;
      }
      fetchDetail(task.id);
    }
  }, [helpers, fetchDetail]);

  if (helpers.length === 0 && !queueError) return null;

  const times = helpers.map((task) => branchSeconds(task, readAt, now));
  const total = times.reduce((max, value) => Math.max(max, value), 0);

  function retryQueue() {
    setRetryingQueue(true);
    loadQueue();
  }

  function steer(event: FormEvent, id: string) {
    event.preventDefault();
    const words = text.trim();
    if (!words || steering) return;
    setSteering(true);
    steerTask(conversationId, id, words).then(
      (queue) => {
        setSteering(false);
        setText("");
        setOpen(null);
        setNote(null);
        setQueueError(null);
        setRead(readHelpers(queue));
      },
      (err) => {
        setSteering(false);
        setNote(errorText(err));
      },
    );
  }

  function halt(id: string) {
    stopTask(conversationId, id).then(
      (queue) => {
        setQueueError(null);
        setRead(readHelpers(queue));
      },
      (err) => setNote(errorText(err)),
    );
  }

  function toggleDetail(id: string) {
    const next = expanded === id ? null : id;
    setExpanded(next);
    if (!next || details[id] || detailErrors[id] || detailInFlight.current.has(id)) return;
    fetchDetail(id);
  }

  function retryDetail(id: string) {
    setDetailErrors((nowErrors) => {
      if (!(id in nowErrors)) return nowErrors;
      const next = { ...nowErrors };
      delete next[id];
      return next;
    });
    fetchDetail(id);
  }

  return (
    <section className="helper-strip" aria-label="Helpers">
      {queueError && (
        <div className="helper-strip-error">
          <p role="alert">Could not load helpers: {queueError}</p>
          <button type="button" className="quiet" disabled={retryingQueue} onClick={retryQueue}>
            Try again
          </button>
        </div>
      )}
      {helpers.length > 0 && (
        <>
          <p className="helper-strip-total">Total {formatHelperTime(total)}</p>
          <ul>
            {helpers.map((task, index) => {
              const line = progressLine(task);
              const ended = endState(task);
              const detail = details[task.id];
              const detailError = detailErrors[task.id];
              const result = oneLine(detail?.result ?? "");
              const seconds = times[index] ?? 0;
              const done = task.status === "done";
              return (
                <li key={task.id} className="helper-strip-row">
                  {done && (
                    <span className="helper-strip-check" aria-hidden="true">
                      ✓
                    </span>
                  )}
                  <span className="helper-strip-title">{task.title}</span>
                  {task.model && <span className="helper-strip-model">{task.model}</span>}
                  {task.live && line && <span className="helper-strip-progress">{line}</span>}
                  {task.retry === "retrying" && (
                    <span className="helper-strip-retry" role="status">
                      Rate limited, retrying
                    </span>
                  )}
                  {task.retry === "recovered" && (
                    <span className="helper-strip-recovered" role="status">
                      Retried after rate limit
                    </span>
                  )}
                  {ended && <span className="helper-strip-end">{ended}</span>}
                  {done && result && <span className="helper-strip-result">{result}</span>}
                  <span className="helper-strip-timer">{formatHelperTime(seconds)}</span>
                  {task.live && (
                    <>
                      <button
                        type="button"
                        ref={(el) => {
                          if (el) steerButtons.current[task.id] = el;
                          else delete steerButtons.current[task.id];
                        }}
                        aria-expanded={open === task.id}
                        aria-controls={steerFormId(task.id)}
                        aria-label={`Steer ${task.title}`}
                        onClick={() => {
                          setOpen(open === task.id ? null : task.id);
                          setText("");
                        }}
                      >
                        Steer
                      </button>
                      <button type="button" aria-label={`Stop ${task.title}`} onClick={() => halt(task.id)}>
                        Stop
                      </button>
                    </>
                  )}
                  <button
                    type="button"
                    className="helper-strip-chevron"
                    aria-expanded={expanded === task.id}
                    aria-label={`${expanded === task.id ? "Hide" : "Show"} details for ${task.title}`}
                    onClick={() => toggleDetail(task.id)}
                  >
                    {expanded === task.id ? "▾" : "▸"}
                  </button>
                  {open === task.id && task.live && (
                    <form
                      id={steerFormId(task.id)}
                      className="helper-strip-steer"
                      onSubmit={(event) => steer(event, task.id)}
                      onKeyDown={(event) => {
                        if (event.key === "Escape") {
                          event.preventDefault();
                          setOpen(null);
                          setText("");
                          steerButtons.current[task.id]?.focus();
                        }
                      }}
                    >
                      <input
                        autoFocus
                        aria-label={`What ${task.title} should do next`}
                        placeholder="Tell this helper what to do next"
                        value={text}
                        onChange={(event) => setText(event.target.value)}
                      />
                      <button type="submit" disabled={!text.trim() || steering}>
                        Send
                      </button>
                    </form>
                  )}
                  {expanded === task.id && (
                    <div className="helper-strip-detail">
                      {detail ? (
                        <>
                          {detail.steps.length > 0 ? (
                            <ol>
                              {detail.steps.map((step, stepIndex) => (
                                <li key={`${stepIndex}:${step}`}>{step}</li>
                              ))}
                            </ol>
                          ) : (
                            <p>No steps yet.</p>
                          )}
                          <p>{detail.result || "No result yet."}</p>
                        </>
                      ) : detailError ? (
                        <div className="helper-strip-detail-error">
                          <p role="alert">{detailError}</p>
                          <button type="button" className="quiet" onClick={() => retryDetail(task.id)}>
                            Try again
                          </button>
                        </div>
                      ) : (
                        <p>Loading…</p>
                      )}
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        </>
      )}
      {note && (
        <p className="helper-strip-note" role="status">
          {note}
        </p>
      )}
    </section>
  );
}
