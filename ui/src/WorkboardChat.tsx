import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import {
  cancelChat,
  loadChat,
  onChatEvent,
  sendChat,
  workboardSay,
  type BoardCard,
  type BoardPage,
  type TranscriptLine,
} from "./api";
import { newConversationId } from "./Chat";

/** How many of the card chat's newest lines the card shows. */
export const CARD_CHAT_LINES = 12;

/** The card's chat when it is one of this app's (the cabin's are not). */
export function ownChat(card: BoardCard): string | null {
  return card.chat?.startsWith("shell-") ? card.chat : null;
}

/** The composer's hint, as the cabin words it. */
export function chatHint(linked: boolean, done: boolean): string {
  if (linked) return "Reply to the agent…";
  if (done) return "Ask the agent about this card…";
  return "Tell the agent how to work on this…";
}

/**
 * A card's own chat: its newest lines, the reply as it streams, Say (Send, or
 * Work on it for a card with no chat yet) and Stop while its turn runs. Nothing
 * here waits for your OK. Enter sends; Shift+Enter is a new line.
 */
export function CardChat({
  card,
  done,
  draft: controlledDraft,
  onDraftChange,
  onPage,
  onError,
}: {
  card: BoardCard;
  done: boolean;
  draft?: string;
  onDraftChange?: (next: string) => void;
  onPage: (page: BoardPage) => void;
  onError: (err: unknown) => void;
}) {
  const own = ownChat(card);
  const [prevOwn, setPrevOwn] = useState(own);
  const [started, setStarted] = useState<string | null>(null);
  if (prevOwn !== own) {
    setPrevOwn(own);
    if (prevOwn !== null && own === null) setStarted(null);
  }
  const chat = own ?? started;
  const [prevChat, setPrevChat] = useState(chat);
  const [lines, setLines] = useState<TranscriptLine[]>([]);
  const [live, setLive] = useState("");
  const [sending, setSending] = useState(false);
  const sendingRef = useRef(false);
  const [localDraft, setLocalDraft] = useState("");
  const draft = controlledDraft !== undefined ? controlledDraft : localDraft;
  const setDraft = onDraftChange ?? setLocalDraft;
  const draftRef = useRef(draft);
  useEffect(() => {
    draftRef.current = draft;
  }, [draft]);
  /** What you just said, until the saved chat has it. */
  const [said, setSaid] = useState<string | null>(null);
  if (prevChat !== chat) {
    setPrevChat(chat);
    if (prevChat !== null) {
      setLines([]);
      setLive("");
      setSaid(null);
    }
  }
  const [reload, setReload] = useState(0);
  const running = sending || card.running;

  useEffect(() => {
    if (!chat) return;
    let gone = false;
    loadChat(chat, CARD_CHAT_LINES)
      .then((t) => {
        if (!gone) setLines(t.lines);
      })
      .catch(() => {
        // A chat whose first turn has not saved yet has no transcript.
      });
    return () => {
      gone = true;
    };
  }, [chat, reload, card.running]);

  useEffect(() => {
    if (!chat) return;
    let gone = false;
    let unlisten: (() => void) | undefined;
    const fold = { text: "", mark: 0, afterTool: false };
    void onChatEvent(({ conversationId, event }) => {
      if (gone || conversationId !== chat) return;
      if (event.kind === "text") {
        if (fold.afterTool) {
          fold.mark = fold.text.length;
          fold.afterTool = false;
        }
        fold.text += event.text;
        setLive(fold.text);
      } else if (event.kind === "tool") {
        fold.afterTool = true;
      } else if (event.kind === "draftDropped") {
        fold.text = fold.text.slice(0, fold.mark);
        fold.afterTool = false;
        setLive(fold.text);
      } else if (event.kind === "done" || event.kind === "error") {
        fold.text = "";
        fold.mark = 0;
        fold.afterTool = false;
        setLive("");
        setReload((n) => n + 1);
      }
    }).then((off) => {
      if (gone) off();
      else unlisten = off;
    });
    return () => {
      gone = true;
      unlisten?.();
    };
  }, [chat]);

  async function say(event?: FormEvent) {
    event?.preventDefault();
    const text = draft.trim();
    if ((chat && !text) || running || sendingRef.current) return;
    const savedDraft = draft;
    sendingRef.current = true;
    setSending(true);
    try {
      const nextSaid = await workboardSay(card.id, text, newConversationId());
      setStarted(nextSaid.conversationId);
      onPage(nextSaid.page);
      if (draftRef.current === savedDraft) setDraft("");
      setSaid(text || "Work on it");
      await sendChat(nextSaid.conversationId, nextSaid.message);
    } catch (err) {
      if (draftRef.current === "" || draftRef.current === savedDraft) setDraft(savedDraft);
      onError(err);
    } finally {
      sendingRef.current = false;
      setSending(false);
      setSaid(null);
      setReload((n) => n + 1);
    }
  }

  async function stop() {
    if (!chat) return;
    try {
      await cancelChat(chat);
    } catch (err) {
      onError(err);
    }
  }

  function onKey(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void say();
    }
  }

  return (
    <section className="work-chat" aria-label="Card chat">
      {(lines.length > 0 || said || live) && (
        <ol className="work-chat-lines">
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
      {running && !live && (
        <p className="card-status" role="status" aria-live="polite">
          Working…
        </p>
      )}
      <form className="work-chat-say" onSubmit={(e) => void say(e)}>
        <textarea
          aria-label="Message the card's agent"
          placeholder={chatHint(Boolean(chat), done)}
          rows={2}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={onKey}
        />
        <div className="card-buttons">
          {running ? (
            <button type="button" className="danger" disabled={!chat} onClick={() => void stop()}>
              Stop
            </button>
          ) : (
            <button type="submit" className="cta" disabled={Boolean(chat) && !draft.trim()}>
              {chat ? "Send" : "Work on it"}
            </button>
          )}
        </div>
      </form>
    </section>
  );
}
