import { useEffect, useRef, useState } from "react";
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
import { ChatTail } from "./features/chat/ChatTail";
import { EMPTY_REPLY, foldReply } from "./features/chat/replyFold";
import { OutputChat } from "./features/code/locateApi";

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
  const [reply, setReply] = useState(EMPTY_REPLY);
  /** When this page sent the running message, for the thinking timer. */
  const sentAt = useRef<number | undefined>(undefined);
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
      setReply(EMPTY_REPLY);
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
    let fold = EMPTY_REPLY;
    void onChatEvent(({ conversationId, event }) => {
      if (gone || conversationId !== chat) return;
      if (fold === EMPTY_REPLY) fold = { ...EMPTY_REPLY, startedAt: sentAt.current };
      fold = foldReply(fold, event);
      setReply(fold);
      if (event.kind === "done" || event.kind === "error") setReload((n) => n + 1);
    }).then((off) => {
      if (gone) off();
      else unlisten = off;
    });
    return () => {
      gone = true;
      unlisten?.();
    };
  }, [chat]);

  async function say() {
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
      sentAt.current = Date.now();
      await sendChat(nextSaid.conversationId, nextSaid.message);
    } catch (err) {
      if (draftRef.current === "" || draftRef.current === savedDraft) setDraft(savedDraft);
      onError(err);
    } finally {
      sendingRef.current = false;
      sentAt.current = undefined;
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

  return (
    <OutputChat value={chat ?? undefined}>
      <ChatTail
        label="Card chat"
        inputLabel="Message the card's agent"
        placeholder={chatHint(Boolean(chat), done)}
        lines={lines}
        said={said}
        reply={reply}
        running={running}
        draft={draft}
        onDraft={setDraft}
        sendLabel={chat ? "Send" : "Work on it"}
        canSend={!chat || Boolean(draft.trim())}
        onSend={() => void say()}
        canStop={Boolean(chat)}
        onStop={() => void stop()}
      />
    </OutputChat>
  );
}
