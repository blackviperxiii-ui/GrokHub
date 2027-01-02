import { useState } from "react";
import { Markdown } from "../../Markdown";
import { displayText } from "../../md";
import "./MessageBubble.css";

/** The note and toggle under a reply too long to show at once. */
export function LongReplyToggle({ expanded, onToggle }: { expanded: boolean; onToggle: () => void }) {
  return (
    <div className="msg-long">
      {!expanded && <span>This reply is long, so only the start is shown.</span>}
      <button type="button" className="quiet" aria-expanded={expanded} onClick={onToggle}>
        {expanded ? "Show less" : "Show full reply"}
      </button>
    </div>
  );
}

/** A reply that shows its start when it is very long, and the rest on request. */
export function LongReply({ text }: { text: string }) {
  const [expanded, setExpanded] = useState(false);
  const capped = displayText(text);
  return (
    <>
      <Markdown text={expanded ? text : capped} />
      {capped.length < text.length && (
        <LongReplyToggle expanded={expanded} onToggle={() => setExpanded((was) => !was)} />
      )}
    </>
  );
}
