import { useContext, useEffect, useMemo, useState } from "react";
import { errorText } from "../../errorText";
import { inShell } from "../../transport";
import { fileRange, openEditor, OutputChat, type Excerpt } from "./locateApi";
import { outputSegments, type Place } from "./locations";
import "./OutputText.css";

/** Command output whose `path:line` places open the file there. In a browser
 * it is plain text: the files are on another computer. */
export function OutputText({
  text,
  className,
  conversationId,
}: {
  text: string;
  className?: string;
  /** The chat that ran the command, when no {@link OutputChat} is around it. */
  conversationId?: string;
}) {
  const around = useContext(OutputChat);
  const chat = conversationId ?? around;
  const linked = chat !== undefined && inShell();
  const segments = useMemo(() => (linked ? outputSegments(text) : [{ text }]), [linked, text]);
  const [open, setOpen] = useState<{ index: number; text: string } | null>(null);
  const at = open?.text === text ? open.index : -1;
  const place = segments[at]?.place;
  return (
    <>
      <pre className={className}>
        {segments.map((segment, i) =>
          segment.place ? (
            <button
              key={i}
              type="button"
              className="place-link"
              aria-expanded={i === at}
              onClick={() => setOpen(i === at ? null : { index: i, text })}
            >
              {segment.text}
            </button>
          ) : (
            segment.text
          ),
        )}
      </pre>
      {chat !== undefined && place && (
        <PlacePeek key={at} chat={chat} place={place} onClose={() => setOpen(null)} />
      )}
    </>
  );
}

function PlacePeek({ chat, place, onClose }: { chat: string; place: Place; onClose: () => void }) {
  const [excerpt, setExcerpt] = useState<Excerpt | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    let gone = false;
    fileRange(chat, place).then(
      (found) => !gone && setExcerpt(found),
      (e: unknown) => !gone && setError(errorText(e)),
    );
    return () => {
      gone = true;
    };
  }, [chat, place]);
  const name = `${excerpt?.path ?? place.path}:${place.line}`;
  return (
    <section className="place-peek" aria-label={name}>
      <div className="place-peek-head">
        <span className="place-peek-name">{name}</span>
        {excerpt && (
          <button
            type="button"
            onClick={() => {
              setError("");
              openEditor(chat, place).catch((e: unknown) => setError(errorText(e)));
            }}
          >
            Open in editor
          </button>
        )}
        <button type="button" className="quiet" onClick={onClose}>
          Close
        </button>
      </div>
      {!excerpt && !error && <p className="place-peek-note">Opening…</p>}
      {error && (
        <p className="place-peek-note" role="alert">
          {error}
        </p>
      )}
      {excerpt && place.line > excerpt.total && (
        <p className="place-peek-note">
          The file changed since then. It now has {excerpt.total} {excerpt.total === 1 ? "line" : "lines"}.
        </p>
      )}
      {excerpt && (
        <pre className="place-peek-code" tabIndex={0}>
          {excerpt.lines.map((line, i) => (
            <span
              key={i}
              className="place-peek-line"
              aria-current={excerpt.start + i === place.line ? "location" : undefined}
            >
              <span className="place-peek-number" aria-hidden="true">
                {excerpt.start + i}
              </span>
              {line}
              {"\n"}
            </span>
          ))}
        </pre>
      )}
    </section>
  );
}
