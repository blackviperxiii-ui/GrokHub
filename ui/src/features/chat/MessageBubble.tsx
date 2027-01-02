import { MoreHorizontal } from "lucide-react";
import { lazy, memo, Suspense, useEffect, useRef, useState } from "react";
import type { ReactionEntry, RegenDirection, ReplyRef } from "../../api";
import { PRODUCT_NAME } from "../../brand";
import { MESSAGE_MENU_LABEL } from "../../DeleteMessage";
import { Markdown } from "../../Markdown";
import { displayText } from "../../md";
import { splitSources } from "../../replySources";
import { SourceChips } from "../../SourceChips";
import { Loading } from "../loading/Loading";
import "./MessageBubble.css";

const MessageActionBar = lazy(() =>
  import("./EmojiPicker").then((m) => ({ default: m.MessageActionBar })),
);
const ReactionPills = lazy(() =>
  import("./EmojiPicker").then((m) => ({ default: m.ReactionPills })),
);

export interface SentPicture {
  src: string;
  label?: string;
}

export function sentPictureAlt(pic: SentPicture, index: number): string {
  const label = pic.label?.trim();
  return label || `Picture ${index + 1} you sent`;
}

// Typing in the composer re-renders Chat, and a reply streaming in re-renders it
// on every chunk. These take plain values and are memoized, so only the message
// that changed repaints and a long conversation stays cheap to type under.
/** Opens a bubble's menu at a point on the page. */
export type MenuAt = (x: number, y: number) => void;

/** Right-click opens the bubble's menu where the pointer is. */
function contextMenuAt(onMenu?: MenuAt) {
  if (!onMenu) return undefined;
  return (event: React.MouseEvent) => {
    event.preventDefault();
    onMenu(event.clientX, event.clientY);
  };
}

/** The quiet ··· on a bubble; its menu opens under it. The lucide mark is
 *  aria-hidden so the bubble's text stays the message alone (copy, smoke). */
function MoreButton({ onMenu }: { onMenu: MenuAt }) {
  return (
    <button
      type="button"
      className="msg-more"
      aria-label={MESSAGE_MENU_LABEL}
      title={MESSAGE_MENU_LABEL}
      onClick={(event) => {
        const box = event.currentTarget.getBoundingClientRect();
        onMenu(box.left, box.bottom);
      }}
    >
      <MoreHorizontal size={16} strokeWidth={1.8} aria-hidden />
    </button>
  );
}

function useLongPressReveal() {
  const [open, setOpen] = useState(false);
  const timer = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    };
  }, []);

  function onPointerDown(event: React.PointerEvent) {
    if (event.pointerType === "mouse" && event.button !== 0) return;
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      setOpen((was) => !was);
      timer.current = null;
    }, 450);
  }

  function clear() {
    if (timer.current !== null) {
      window.clearTimeout(timer.current);
      timer.current = null;
    }
  }

  return { open, onPointerDown, onPointerUp: clear, onPointerCancel: clear, onPointerLeave: clear };
}

export const UserBubble = memo(function UserBubble({
  text,
  pictures,
  steered: _steered,
  msgId,
  replyTo,
  reactions,
  highlighted,
  onMenu,
  onReply,
  onJumpReply,
  onToggleReaction,
}: {
  text: string;
  pictures?: SentPicture[];
  steered?: boolean;
  msgId?: string;
  replyTo?: ReplyRef;
  reactions?: ReactionEntry[];
  highlighted?: boolean;
  onMenu?: MenuAt;
  onReply?: (ref: ReplyRef) => void;
  onJumpReply?: (id: string) => void;
  onToggleReaction?: (msgId: string, emoji: string) => void;
}) {
  "use memo";
  const longPress = useLongPressReveal();
  const activeEmojis = reactions?.map((r) => r.emoji) ?? [];
  return (
    <div
      className={`msg-block user${highlighted ? " msg-jump-highlight" : ""}${longPress.open ? " actions-open" : ""}`}
      data-msg-id={msgId}
      onPointerDown={longPress.onPointerDown}
      onPointerUp={longPress.onPointerUp}
      onPointerCancel={longPress.onPointerCancel}
      onPointerLeave={longPress.onPointerLeave}
    >
      {replyTo && (
        <button
          type="button"
          className="reply-quote"
          aria-label={`Jump to quoted message: ${replyTo.text}`}
          onClick={() => onJumpReply?.(replyTo.id)}
        >
          <span className="reply-quote-role">{replyTo.role === "assistant" ? "Assistant" : "You"}</span>
          <span className="reply-quote-text">{replyTo.text}</span>
        </button>
      )}
      <div className="msg-row">
        <div className="bubble user" data-role="user" onContextMenu={contextMenuAt(onMenu)}>
          {pictures && pictures.length > 0 && (
            <span className="sent-pictures">
              {pictures.map((pic, i) => (
                <img
                  key={i}
                  className="sent-picture"
                  src={pic.src}
                  alt={sentPictureAlt(pic, i)}
                />
              ))}
            </span>
          )}
          {text}
          {onMenu && <MoreButton onMenu={onMenu} />}
        </div>
        {msgId && onReply && onToggleReaction && (
          <Suspense fallback={<Loading />}>
            <MessageActionBar
              activeEmojis={activeEmojis}
              onReply={() => onReply({ id: msgId, role: "user", text })}
              onToggleReaction={(emoji) => onToggleReaction(msgId, emoji)}
            />
          </Suspense>
        )}
      </div>
      {msgId && onToggleReaction && (
        <Suspense fallback={<Loading />}>
          <ReactionPills
            reactions={reactions}
            onToggleReaction={(emoji) => onToggleReaction(msgId, emoji)}
          />
        </Suspense>
      )}
    </div>
  );
});

export const AssistantBubble = memo(function AssistantBubble({
  text,
  streaming,
  unverified,
  msgId,
  reactions,
  highlighted,
  onMenu,
  onReply,
  onToggleReaction,
  onCopy,
  onCopyThoughts,
  onRegenerate,
}: {
  text: string;
  streaming: boolean;
  unverified?: string[];
  msgId?: string;
  reactions?: ReactionEntry[];
  highlighted?: boolean;
  onMenu?: MenuAt;
  onReply?: (ref: ReplyRef) => void;
  onToggleReaction?: (msgId: string, emoji: string) => void;
  onCopy?: (msgId: string, text: string) => void;
  onCopyThoughts?: (msgId: string, text: string) => void;
  onRegenerate?: (msgId: string, text: string, direction?: RegenDirection) => void;
}) {
  "use memo";
  const longPress = useLongPressReveal();
  const [expanded, setExpanded] = useState(false);
  const activeEmojis = reactions?.map((r) => r.emoji) ?? [];
  if (!streaming && !text.trim() && (!unverified || unverified.length === 0)) {
    return null;
  }
  // A list is only trailing once the reply stops, so it splits after the stream.
  const split = streaming ? null : splitSources(text);
  const body = split ? split.answer : text;
  // Capped so a runaway stream can't stall the page. Actions get the full text.
  const capped = displayText(body);
  const long = capped.length < body.length;
  const shown = expanded ? body : capped;
  return (
    <div
      className={`msg-block assistant${highlighted ? " msg-jump-highlight" : ""}${longPress.open ? " actions-open" : ""}`}
      data-msg-id={msgId}
      onPointerDown={longPress.onPointerDown}
      onPointerUp={longPress.onPointerUp}
      onPointerCancel={longPress.onPointerCancel}
      onPointerLeave={longPress.onPointerLeave}
    >
      <div className="msg-row">
        <div
          className={`bubble assistant${streaming ? " streaming" : ""}`}
          data-role="assistant"
          onContextMenu={contextMenuAt(onMenu)}
        >
          {unverified && unverified.length > 0 && (
            <div
              className="unverified-banner"
              role="status"
              aria-label={unverified.length === 1 ? "Unconfirmed file" : "Unconfirmed files"}
            >
              <strong>
                {unverified.length === 1
                  ? `${PRODUCT_NAME} couldn't confirm this file exists:`
                  : `${PRODUCT_NAME} couldn't confirm these files exist:`}
              </strong>{" "}
              <span>{unverified.join(", ")}</span>
            </div>
          )}
          {split ? shown && <Markdown text={shown} /> : <Markdown text={shown} streaming={streaming} />}
          {long && (
            <div className="msg-long">
              {!expanded && <span>This reply is long, so only the start is shown.</span>}
              <button
                type="button"
                className="quiet"
                aria-expanded={expanded}
                onClick={() => setExpanded((was) => !was)}
              >
                {expanded ? "Show less" : "Show full reply"}
              </button>
            </div>
          )}
          {split && <SourceChips sources={split.sources} />}
          {onMenu && <MoreButton onMenu={onMenu} />}
        </div>
        {!streaming && msgId && onReply && onToggleReaction && (
          <Suspense fallback={<Loading />}>
            <MessageActionBar
              activeEmojis={activeEmojis}
              onReply={() => onReply({ id: msgId, role: "assistant", text })}
              onToggleReaction={(emoji) => onToggleReaction(msgId, emoji)}
              onCopy={onCopy ? () => onCopy(msgId, text) : undefined}
              onCopyThoughts={onCopyThoughts ? () => onCopyThoughts(msgId, text) : undefined}
              onRegenerate={
                onRegenerate
                  ? (direction) => onRegenerate(msgId, text, direction)
                  : undefined
              }
            />
          </Suspense>
        )}
      </div>
      {msgId && onToggleReaction && (
        <Suspense fallback={<Loading />}>
          <ReactionPills
            reactions={reactions}
            onToggleReaction={(emoji) => onToggleReaction(msgId, emoji)}
          />
        </Suspense>
      )}
    </div>
  );
});
