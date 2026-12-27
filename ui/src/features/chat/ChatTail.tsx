import { useEffect, useRef, type KeyboardEvent, type ReactNode } from "react";
import type { TranscriptLine } from "../../api";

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
  live,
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
  live: string;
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
  const list = useRef<HTMLOListElement>(null);
  const atEnd = useRef(true);
  useEffect(() => {
    if (follow && atEnd.current && list.current) list.current.scrollTop = list.current.scrollHeight;
  }, [follow, lines, said, live]);

  function onKey(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      onSend();
    }
  }

  return (
    <section className="work-chat" aria-label={label}>
      {(lines.length > 0 || said || live) && (
        <ol
          ref={list}
          className="work-chat-lines"
          onScroll={({ currentTarget: el }) => {
            atEnd.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
          }}
        >
          {lines.map((line, i) => {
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
      {running && !live && !waiting && (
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
