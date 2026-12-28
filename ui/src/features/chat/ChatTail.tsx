import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { TranscriptLine } from "../../api";
import { hiddenRows } from "../activity-density/density";
import { useActivityDensity, useLocalShowThinking, useStayOpen } from "../trace-tree/prefs";
import { groupTraceRows, savedTraceItems, traceLabel, traceNodes, type Fold, type TraceItem } from "../trace-tree/trace";
import { TraceTree } from "../trace-tree/TraceTree";
import type { ReplyFold } from "./replyFold";

/** What a tree holds and the answer under it. A finished tree keeps the fold
 * it had while it streamed, though the saved lines around it move. */
function treeKey(items: readonly TraceItem[], answer: string): string {
  const steps = traceNodes(items).map((node) => (node.kind === "tool" ? node.tool.title : node.text.trim()));
  return [...steps, answer.trim()].join("\n");
}

const LIVE = "live";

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
  const live = reply.text;
  const list = useRef<HTMLOListElement>(null);
  const density = useActivityDensity();
  const showThinking = useLocalShowThinking() ?? true;
  const stayOpen = useStayOpen();
  const [folds, setFolds] = useState<Record<string, Fold | undefined>>({});
  const [seen, setSeen] = useState(reply);
  if (reply !== seen) {
    setSeen(reply);
    if (seen.trace.length > 0 && reply.trace.length === 0) {
      setFolds((now) => ({ ...now, [LIVE]: undefined, [treeKey(visible(seen.trace), seen.text)]: now[LIVE] }));
    }
  }

  /** The steps Show thinking and the Activity log setting let through. */
  function visible(items: readonly TraceItem[]): TraceItem[] {
    const hidden = hiddenRows(items, density);
    return items.filter((item, i) => !hidden.has(i) && (item.kind !== "thought" || showThinking));
  }

  function tree(items: readonly TraceItem[], key: string, streaming: boolean, row: string) {
    const thinking = streaming && reply.thinking;
    if (items.length === 0 || (!thinking && traceLabel(items) === null)) return null;
    return (
      <li key={row} className="work-chat-line trace-line">
        <TraceTree
          items={items}
          fold={folds[key] ?? (stayOpen && !thinking ? "expanded" : "minimized")}
          live={thinking}
          active={streaming}
          onFold={(fold) => setFolds((now) => ({ ...now, [key]: fold }))}
        />
      </li>
    );
  }
  const liveTree = tree(visible(reply.trace), LIVE, true, LIVE);
  const atEnd = useRef(true);
  useEffect(() => {
    if (follow && atEnd.current && list.current) list.current.scrollTop = list.current.scrollHeight;
  }, [follow, lines, said, reply]);

  function onKey(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      onSend();
    }
  }

  return (
    <section className="work-chat" aria-label={label}>
      {(lines.length > 0 || said || live || liveTree) && (
        <ol
          ref={list}
          className="work-chat-lines"
          onScroll={({ currentTarget: el }) => {
            atEnd.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
          }}
        >
          {groupTraceRows(lines.map(({ role }) => ({ kind: role === "assistant" || role === "user" ? "line" : role }))).map((row) => {
            if (row.type === "trace") {
              const items = visible(lines.slice(row.start, row.end + 1).flatMap(savedTraceItems));
              return tree(items, treeKey(items, lines[row.end + 1]?.text ?? ""), false, `trace-${row.start}`);
            }
            const i = row.index;
            const line = lines[i];
            const latestAssistant = i === lines.length - 1 && line.role === "assistant" && !live && !running;
            return (
              <li key={i} className={`work-chat-line ${line.role}`}>
                {latestAssistant ? (
                  <span role="status" aria-live="polite">
                    {line.text}
                  </span>
                ) : (
                  line.text
                )}
              </li>
            );
          })}
          {said && <li className="work-chat-line user">{said}</li>}
          {liveTree}
          {live && (
            <li className="work-chat-line assistant">
              <span role="status" aria-live="polite">
                {live}
              </span>
            </li>
          )}
        </ol>
      )}
      {children}
      {running && !live && !liveTree && !waiting && (
        <p className="card-status" role="status" aria-live="polite">
          Working…
        </p>
      )}
      <form
        className="work-chat-say"
        onSubmit={(event) => {
          event.preventDefault();
          onSend();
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
