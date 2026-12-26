import { errorText } from "./errorText";
import { useEffect, useRef, useState, type FormEvent } from "react";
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

/**
 * The chat's helpers, above the composer: live last step, a timer on each
 * branch and a total, Steer and Stop while one runs. A finished helper stays
 * as a check with a one-line result; stopped and failed keep that end state.
 * The chevron expands steps and the full result. Reads the queue when this
 * chat's tasks change, so it adds no polling. Desktop only: a browser can't
 * steer.
 */
export function HelperStrip({ conversationId }: { conversationId: string }) {
  const [read, setRead] = useState<{ chat: string; helpers: QueueTask[]; at: number }>({
    chat: "",
    helpers: [],
    at: 0,
  });
  const [open, setOpen] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [details, setDetails] = useState<Record<string, TaskDetail>>({});
  const [text, setText] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const asked = useRef(0);
  const chatRef = useRef(conversationId);
  const helpers = read.chat === conversationId ? read.helpers : [];
  const readAt = read.chat === conversationId ? read.at : 0;

  useEffect(() => {
    chatRef.current = conversationId;
    setOpen(null);
    setExpanded(null);
    setDetails({});
    setText("");
    setNote(null);
  }, [conversationId]);

  useEffect(() => {
    let dropped = false;
    let stop: (() => void) | undefined;
    function load() {
      if (dropped) return;
      const mine = ++asked.current;
      getQueue(conversationId).then(
        (queue: Queue | null) => {
          if (!dropped && mine === asked.current) {
            setRead({
              chat: conversationId,
              helpers: chatHelpers(queue?.tasks ?? []),
              at: Date.now(),
            });
            setNow(Date.now());
          }
        },
        () => {},
      );
    }
    onTasksChanged((changed) => {
      if (changed === conversationId) load();
    }).then(
      (unlisten) => {
        if (dropped) {
          unlisten();
          return;
        }
        stop = unlisten;
        load();
      },
      () => {
        if (!dropped) load();
      },
    );
    return () => {
      dropped = true;
      stop?.();
    };
  }, [conversationId]);

  useEffect(() => {
    if (!helpers.some((task) => task.live)) return;
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [helpers]);

  useEffect(() => {
    let dropped = false;
    const chat = conversationId;
    for (const task of helpers) {
      if (task.live) continue;
      getTaskDetail(chat, task.id).then(
        (detail) => {
          if (dropped || chatRef.current !== chat) return;
          setDetails((nowDetails) =>
            nowDetails[task.id] ? nowDetails : { ...nowDetails, [task.id]: detail },
          );
        },
        () => {},
      );
    }
    return () => {
      dropped = true;
    };
  }, [conversationId, helpers]);

  function show(queue: Queue, chat = conversationId) {
    setRead({ chat, helpers: chatHelpers(queue.tasks), at: Date.now() });
    setNow(Date.now());
  }

  if (helpers.length === 0) return null;

  const times = helpers.map((task) => branchSeconds(task, readAt, now));
  const total = times.reduce((max, value) => Math.max(max, value), 0);

  function steer(event: FormEvent, id: string) {
    event.preventDefault();
    const words = text.trim();
    if (!words) return;
    const chat = conversationId;
    steerTask(chat, id, words).then(
      (queue) => {
        if (chatRef.current !== chat) return;
        setText("");
        setOpen(null);
        setNote(null);
        show(queue, chat);
      },
      (err) => {
        if (chatRef.current === chat) setNote(errorText(err));
      },
    );
  }

  function halt(id: string) {
    const chat = conversationId;
    stopTask(chat, id).then(
      (queue) => {
        if (chatRef.current === chat) show(queue, chat);
      },
      (err) => {
        if (chatRef.current === chat) setNote(errorText(err));
      },
    );
  }

  function toggleDetail(id: string) {
    const next = expanded === id ? null : id;
    setExpanded(next);
    if (!next || details[id]) return;
    const chat = conversationId;
    getTaskDetail(chat, id).then(
      (detail) => {
        if (chatRef.current === chat) {
          setDetails((nowDetails) => ({ ...nowDetails, [id]: detail }));
        }
      },
      (err) => {
        if (chatRef.current === chat) setNote(errorText(err));
      },
    );
  }

  return (
    <section className="helper-strip" aria-label="Helpers">
      <p className="helper-strip-total">Total {formatHelperTime(total)}</p>
      <ul>
        {helpers.map((task, index) => {
          const line = progressLine(task);
          const ended = endState(task);
          const detail = details[task.id];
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
                    aria-expanded={open === task.id}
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
                <form className="helper-strip-steer" onSubmit={(event) => steer(event, task.id)}>
                  <input
                    autoFocus
                    aria-label={`What ${task.title} should do next`}
                    placeholder="Tell this helper what to do next"
                    value={text}
                    onChange={(event) => setText(event.target.value)}
                    onKeyDown={(event) => {
                      if (event.key === "Escape") setOpen(null);
                    }}
                  />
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
                  ) : (
                    <p>Loading…</p>
                  )}
                </div>
              )}
            </li>
          );
        })}
      </ul>
      {note && (
        <p className="helper-strip-note" role="status">
          {note}
        </p>
      )}
    </section>
  );
}
