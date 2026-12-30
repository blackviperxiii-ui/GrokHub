import { useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { TranscriptLine } from "../../api";
import { hiddenRows } from "../activity-density/density";
import { useActivityDensity, useLocalShowThinking, useStayOpen } from "../trace-tree/prefs";
import { traceLabel, traceNodes, type Fold, type TraceItem } from "../trace-tree/trace";
import { TraceTree } from "../trace-tree/TraceTree";
import { AssistantBubble, UserBubble } from "./MessageBubble";
import { ProgressSteps } from "./ProgressSteps";
import type { ReplyFold } from "./replyFold";
import { dedupeTrace, liveParts, sameLiveTurn, savedParts, savedTurns, type TurnParts } from "./turnParts";
import "./ChatTail.css";

/** What a tree holds and the answer under it. A finished tree keeps the fold
 * it had while it streamed, though the saved lines around it move. */
function treeKey(items: readonly TraceItem[], answer: string): string {
  const steps = traceNodes(items).map((node) => (node.kind === "tool" ? node.tool.title : node.text.trim()));
  return [...steps, answer.trim()].join("\n");
}

const LIVE = "live";

/** The streaming turn after the part of it that was already saved. */
function merged(saved: readonly TranscriptLine[], reply: ReplyFold): TurnParts {
  const was = savedParts(saved);
  const now = liveParts(reply);
  const ids = new Set(now.trace.flatMap((item) => (item.kind === "tool" ? [item.id] : [])));
  const said = now.trace.flatMap((item) => (item.kind === "thought" && item.text.trim() ? [item.text] : []));
  const before = was.trace.filter((item) => {
    if (item.kind === "tool") return !ids.has(item.id);
    if (item.kind !== "thought") return true;
    return !said.some((text) => text.includes(item.text.trim()) || item.text.includes(text.trim()));
  });
  const startedAt = now.trace[0]?.startedAt;
  const trace = dedupeTrace([...before.map((item) => ({ ...item, startedAt, endedAt: startedAt })), ...now.trace]);
  const steps = [...was.steps, ...(was.answer ? [was.answer] : [])].filter((step) => !reply.text.includes(step));
  return { trace, steps: [...steps, ...now.steps], answer: now.answer };
}

/**
 * The end of a chat inside another page: its newest lines, the reply as it
 * streams, and a box to write in. Enter sends; Shift+Enter is a new line.
 * The page that holds it owns the chat and what Send and Stop do.
 */
export function ChatTail({
  label,
  inputLabel,
  placeholder,
  lines,
  said,
  reply,
  running,
  waiting = false,
  draft,
  onDraft,
  sendLabel = "Send",
  canSend,
  onSend,
  canStop,
  onStop,
  follow = false,
  children,
}: {
  label: string;
  inputLabel: string;
  placeholder: string;
  lines: TranscriptLine[];
  /** What you just said, until the saved chat has it. */
  said: string | null;
  /** The reply as it streams. */
  reply: ReplyFold;
  running: boolean;
  /** The turn waits for an answer, so it isn't working. */
  waiting?: boolean;
  draft: string;
  onDraft: (next: string) => void;
  sendLabel?: string;
  canSend: boolean;
  onSend: () => void;
  canStop: boolean;
  onStop: () => void;
  /** Keep the newest line in view, unless you scrolled up. */
  follow?: boolean;
  /** Cards that go between the lines and the box. */
  children?: ReactNode;
}) {
  const list = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const density = useActivityDensity();
  const showThinking = useLocalShowThinking() ?? true;
  const stayOpen = useStayOpen();
  const [folds, setFolds] = useState<Record<string, Fold | undefined>>({});
  const [seen, setSeen] = useState(reply);
  if (reply !== seen) {
    setSeen(reply);
    if (seen.trace.length > 0 && reply.trace.length === 0) {
      const was = liveParts(seen);
      setFolds((now) => ({ ...now, [LIVE]: undefined, [treeKey(visible(was.trace), was.answer)]: now[LIVE] }));
    }
  }

  /** The steps Show thinking and the Activity log setting let through. */
  function visible(items: readonly TraceItem[]): TraceItem[] {
    const hidden = hiddenRows(items, density);
    return items.filter((item, i) => !hidden.has(i) && (item.kind !== "thought" || showThinking));
  }

  function tree(parts: TurnParts, streaming: boolean, row: string) {
    const items = visible(parts.trace);
    const thinking = streaming && (reply.thinking || !parts.answer);
    if (items.length === 0 || (!thinking && traceLabel(items) === null)) return null;
    const key = streaming ? LIVE : treeKey(items, parts.answer);
    return (
      <li key={row} className="work-chat-line trace-line">
        <TraceTree
          items={items}
          fold={folds[key] ?? (stayOpen && !thinking ? "expanded" : "minimized")}
          live={thinking}
          active={streaming}
          preview={false}
          onFold={(fold) => setFolds((now) => ({ ...now, [key]: fold }))}
        />
      </li>
    );
  }

  function answer(parts: TurnParts, streaming: boolean, row: string, announced: boolean, unverified?: string[]) {
    const steps = density === "zen" ? [] : parts.steps;
    const bubble = parts.answer && <AssistantBubble text={parts.answer} streaming={streaming} unverified={unverified} />;
    return [
      steps.length > 0 && (
        <li key={`${row}-steps`} className="work-chat-line steps-line">
          <ProgressSteps steps={steps} />
        </li>
      ),
      bubble && (
        <li key={row} className="work-chat-line assistant">
          {announced ? (
            <div role="status" aria-live="polite">
              {bubble}
            </div>
          ) : (
            bubble
          )}
        </li>
      ),
    ];
  }

  const turns = savedTurns(lines);
  const last = turns[turns.length - 1];
  const overlap = last !== undefined && sameLiveTurn(last, reply, running);
  const saved = overlap ? turns.slice(0, -1) : turns;
  const current = overlap ? merged(last.lines, reply) : liveParts(reply);
  const liveTree = tree(current, true, LIVE);
  const asked = said ?? (overlap ? (last?.user?.text ?? null) : null);
  const [pinned, setPinned] = useState(true);
  const atEnd = useRef(true);
  const seenTop = useRef(0);
  useLayoutEffect(() => {
    const el = list.current;
    const inner = content.current;
    if (!follow || !el || !inner) return;
    if (typeof ResizeObserver === "undefined") return;
    const watch = new ResizeObserver(() => {
      if (atEnd.current || el.scrollHeight <= el.clientHeight + 1) {
        el.scrollTop = el.scrollHeight;
        atEnd.current = true;
        setPinned(true);
      }
      seenTop.current = el.scrollTop;
    });
    watch.observe(inner);
    watch.observe(el);
    return () => watch.disconnect();
  }, [follow]);
  useLayoutEffect(() => {
    const el = list.current;
    if (!follow || !el || !atEnd.current) return;
    el.scrollTop = el.scrollHeight;
    seenTop.current = el.scrollTop;
  }, [follow, lines, said, reply]);

  function jump() {
    atEnd.current = true;
    setPinned(true);
    const el = list.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    seenTop.current = el.scrollTop;
  }

  function send() {
    jump();
    onSend();
  }

  function onKey(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      send();
    }
  }

  return (
    <section className="work-chat" aria-label={label}>
      <div className="work-chat-body">
        <div
          ref={list}
          className="work-chat-lines"
          data-chat-tail-log=""
          onScroll={({ currentTarget: el }) => {
            // Content that grows under a following reader leaves scrollTop where it was.
            const stayed = atEnd.current && el.scrollTop >= seenTop.current && el.scrollTop > 0;
            seenTop.current = el.scrollTop;
            atEnd.current = stayed || el.scrollHeight - el.scrollTop - el.clientHeight < 40;
            setPinned(atEnd.current);
          }}
        >
          <div ref={content} className="work-chat-content">
            <ol className="work-chat-log">
              {saved.map((turn) => {
                const parts = savedParts(turn.lines);
                const row = String(turn.at);
                const latest = turn === saved[saved.length - 1] && !running && !reply.text;
                const unverified = turn.lines.reduce<string[] | undefined>(
                  (found, line) => (line.unverified?.length ? line.unverified : found),
                  undefined,
                );
                return [
                  turn.user && (
                    <li key={`u${row}`} className="work-chat-line user">
                      <UserBubble text={turn.user.text} />
                    </li>
                  ),
                  tree(parts, false, `t${row}`),
                  ...answer(parts, false, `a${row}`, latest, unverified),
                ];
              })}
              {asked && (
                <li className="work-chat-line user">
                  <UserBubble text={asked} />
                </li>
              )}
              {liveTree}
              {answer(current, running, "live", true)}
            </ol>
            {children}
            {running && !current.answer && current.steps.length === 0 && !liveTree && !waiting && (
              <p className="card-status" role="status" aria-live="polite">
                Working…
              </p>
            )}
          </div>
        </div>
        {follow && !pinned && (
          <button type="button" className="jump-latest" onClick={jump}>
            Jump to latest
          </button>
        )}
      </div>
      <form
        className="work-chat-say"
        onSubmit={(event) => {
          event.preventDefault();
          send();
        }}
      >
        <textarea
          aria-label={inputLabel}
          placeholder={placeholder}
          rows={2}
          value={draft}
          onChange={(e) => onDraft(e.target.value)}
          onKeyDown={onKey}
        />
        <div className="card-buttons">
          {running ? (
            <button type="button" className="danger" disabled={!canStop} onClick={onStop}>
              Stop
            </button>
          ) : (
            <button type="submit" className="cta" disabled={!canSend}>
              {sendLabel}
            </button>
          )}
        </div>
      </form>
    </section>
  );
}
