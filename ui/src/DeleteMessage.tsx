// Delete one message from a chat: a bubble's ··· button and right-click open
// the same small menu, and the confirm says it's gone for good. An ask goes
// alone; a reply goes whole, with the tools it ran.
import { useEffect, useRef } from "react";
import type { ReactionEntry, ReplyRef } from "./api";
import { PRODUCT_NAME } from "./brand";
import { Menu, MenuItem } from "./Menu";
import { shownText } from "./shellLine";
import { useDismiss, useModalFocus } from "./ui";

export const DELETE_MESSAGE_LABEL = "Delete message…";
/** The ··· button's name for screen readers. The UI font has no "⋯". */
export const MESSAGE_MENU_LABEL = "Message options";
export const DELETE_ASK_QUESTION = "Delete this message?";
export const DELETE_REPLY_QUESTION = "Delete this reply?";
export const DELETE_WARNING = `It's removed from this chat and from the history ${PRODUCT_NAME} reads back. This can't be undone.`;
/** A reply whose ask is still above Show earlier: which ask it answers isn't known yet. */
export const DELETE_NEEDS_EARLIER = "Show earlier messages first, then delete this reply.";

/** What deleting one bubble takes: log items `from..to`, and what the saved
 * chat is told. `text` is the ask (or, for a reply, the ask it answers;
 * `null` before any ask), `later` how often that ask was sent again after. */
export interface Cut {
  from: number;
  to: number;
  reply: boolean;
  text: string | null;
  later: number;
}

/** The log kinds a reply is made of. Run notices and slash results are the
 * app's own and stay. */
const REPLY_KINDS = new Set(["assistant", "thought", "tools", "tool", "permission", "elicit"]);

type LogLine = {
  kind: string;
  text?: string;
  sent?: string;
  typed?: string;
  localOnly?: true;
  msgId?: string;
  replyTo?: ReplyRef;
  reactions?: ReactionEntry[];
};

function squash(text: string): string {
  return text.split(/\s+/).filter(Boolean).join(" ");
}

/** What the saved chat is told an ask was: the words sent, not the bubble's label. */
function askOf(item: LogLine): string {
  return item.sent ?? (item.typed || item.text || "");
}

const OLD_IMAGE = "[An earlier image was removed to save space and is no longer visible. Do not describe or reason about its contents from memory; take a new screenshot or ask the user to re-share it if you need to see it again.]";
const ATTACHED_CONTEXT = "\n\n--- Attached context ---\n";
const CARD_HEAD = "The person opened this chat from a card in their feed. The card:";
const CARD_END = "(End of the card.)";
const FILE_LINES: [string, RegExp][] = [
  ["Video", /^.+\. Look at it\.$/],
  ["Document", /^.+\. Read it\.$/],
  ["3D model", /^.+\. Use the 3D tools on it, not read_file\.(?: It is \d+ bytes\.)?$/],
  ["File", /^.+\. Read it yourself\. Do not ask for the contents to be pasted\.$/],
];
const ON_COMPUTER = " is on this computer at ";
const PICTURE_EXT = /\.(?:png|jpe?g|webp|gif|bmp|svg)$/i;

/** The chip label of one attachment line a saved ask ends with. */
function chipOf(line: string): string | null {
  if (line.startsWith("from reference ")) {
    const picture = line.slice("from reference ".length);
    return PICTURE_EXT.test(picture) ? `Picture ${picture}` : null;
  }
  const at = line.indexOf(ON_COMPUTER);
  if (at < 0) return null;
  const chip = line.slice(0, at);
  const tail = line.slice(at + ON_COMPUTER.length);
  const known = FILE_LINES.some(
    ([word, end]) => chip.startsWith(`${word} `) && chip.length > word.length + 1 && end.test(tail),
  );
  return known ? chip : null;
}

/** An ask as the saved chat compares it (`ask_key` in session.rs): the typed
 * words without what was attached, or the chips when nothing was typed. */
function askKey(text: string): string {
  let body = shownText(text);
  const cardEnd = body.lastIndexOf(CARD_END);
  if (cardEnd >= 0 && body.trimStart().startsWith(CARD_HEAD) && /^(?:Pulse card|Feed post): /m.test(body.slice(0, cardEnd))) {
    body = body.slice(cardEnd + CARD_END.length).trimStart();
  }
  const context = body.indexOf(ATTACHED_CONTEXT);
  if (context >= 0) body = body.slice(0, context);
  const lines = body.trimEnd().split("\n");
  const chips: string[] = [];
  while (lines.length > 0) {
    const line = lines[lines.length - 1].trim();
    const chip = chipOf(line);
    if (chip) chips.unshift(chip);
    else if (line !== "[image]" && line !== OLD_IMAGE) break;
    lines.pop();
  }
  const words = squash(lines.join("\n"));
  if (words) return words;
  return chips.length > 0 ? squash(chips.join("\n")) : squash(text);
}

/** The cut for bubble `at`, or null when it can't be told yet: a streaming
 * reply, or a reply whose ask hasn't been loaded (`earlier` lines hidden). */
export function cutFor(items: readonly LogLine[], at: number, earlier: number): Cut | null {
  const item = items[at];
  if (!item || (item.kind !== "user" && !REPLY_KINDS.has(item.kind))) return null;
  const laterOf = (i: number) => {
    const want = askKey(askOf(items[i]));
    return items.slice(i + 1).filter((it) => it.kind === "user" && !it.localOnly && askKey(askOf(it)) === want).length;
  };
  if (item.kind === "user") {
    return { from: at, to: at + 1, reply: false, text: askOf(item), later: laterOf(at) };
  }
  let ask = at - 1;
  while (ask >= 0 && items[ask].kind !== "user") ask--;
  if (ask < 0 && earlier > 0) return null;
  let next = at + 1;
  while (next < items.length && items[next].kind !== "user") next++;
  return {
    from: ask + 1,
    to: next,
    reply: true,
    text: ask >= 0 ? askOf(items[ask]) : null,
    later: ask >= 0 ? laterOf(ask) : 0,
  };
}

function indexOfId(id: string | undefined): number | null {
  const matched = id ? /^m-(\d+)$/.exec(id) : null;
  return matched ? Number(matched[1]) : null;
}

/** The log once `cut` is gone. A reply's run notices and slash results stay.
 * Later messages take the ids the saved chat renumbers them to. */
export function withoutCut<T extends LogLine>(items: readonly T[], cut: Cut): T[] {
  const gone: number[] = [];
  const kept: T[] = [];
  let next = 0;
  items.forEach((item, i) => {
    let index = indexOfId(item.msgId);
    if (index !== null) next = Math.max(next, index + 1);
    else if (!item.msgId && !item.localOnly && (item.kind === "user" || item.kind === "assistant")) index = next++;
    if (i < cut.from || i >= cut.to || (cut.reply && !REPLY_KINDS.has(item.kind))) kept.push(item);
    else if (index !== null) gone.push(index);
  });
  if (gone.length === 0) return kept;
  const moved = (id: string): string => {
    const index = indexOfId(id);
    if (index === null || gone.includes(index)) return id;
    return `m-${index - gone.filter((g) => g < index).length}`;
  };
  return kept.map((item) => {
    const msgId = item.msgId && moved(item.msgId);
    const quote = item.replyTo && moved(item.replyTo.id);
    if (msgId === item.msgId && quote === item.replyTo?.id) return item;
    return {
      ...item,
      ...(msgId ? { msgId } : {}),
      ...(item.replyTo && quote ? { replyTo: { ...item.replyTo, id: quote } } : {}),
      ...(item.reactions ? { reactions: item.reactions.map((r) => ({ ...r, messageId: moved(r.messageId) })) } : {}),
    };
  });
}

/** The menu a bubble's ··· or right-click opens, at the pointer. */
export function MessageMenu({
  at,
  onDelete,
  onClose,
}: {
  at: { x: number; y: number };
  onDelete: () => void;
  onClose: () => void;
}) {
  const ref = useDismiss<HTMLDivElement>(true, onClose);
  const first = useRef<HTMLButtonElement>(null);
  useEffect(() => first.current?.focus(), []);
  return (
    <Menu ref={ref} className="feed-menu tab-menu" aria-label="Message" style={{ left: at.x, top: at.y }} onClose={onClose}>
      <MenuItem
        ref={first}
        onClick={() => {
          onClose();
          onDelete();
        }}
      >
        {DELETE_MESSAGE_LABEL}
      </MenuItem>
    </Menu>
  );
}

/** Asks before Delete message…. Escape or Keep closes it; Delete confirms. */
export function DeleteMessageDialog({
  reply,
  onConfirm,
  onClose,
}: {
  reply: boolean;
  onConfirm: () => void;
  onClose: () => void;
}) {
  const keep = useRef<HTMLButtonElement>(null);
  const box = useRef<HTMLDivElement>(null);
  useModalFocus(box);
  const question = reply ? DELETE_REPLY_QUESTION : DELETE_ASK_QUESTION;
  useEffect(() => {
    keep.current?.focus();
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape") onClose();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);
  return (
    <div className="fix-backdrop" onClick={onClose}>
      <div
        ref={box}
        className="card fix-window confirm-window"
        role="alertdialog"
        aria-modal="true"
        aria-label={question}
        onClick={(e) => e.stopPropagation()}
      >
        <h2>{question}</h2>
        <p>{DELETE_WARNING}</p>
        <div className="card-buttons">
          <button type="button" className="danger" onClick={onConfirm}>
            Delete
          </button>
          <button ref={keep} type="button" className="quiet" onClick={onClose}>
            Keep
          </button>
        </div>
      </div>
    </div>
  );
}
