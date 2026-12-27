import {
  answerElicit,
  cancelChat,
  listChats,
  loadChat,
  onChatEvent,
  renameChat,
  sendChat,
  type ChatEnvelope,
  type ElicitAction,
  type TranscriptLine,
} from "../../api";
import { errorText } from "../../errorText";
import type { ElicitItem } from "../../Modes";
import { EMPTY_REPLY, foldReply, type ReplyFold } from "../chat/replyFold";

/** An id under this prefix pins the print3d, cad and blender tools to the chat
 * (`PREFIX` in crates/nyx-agent/src/print_lab_chat.rs). */
export const PRINT_LAB_CHAT_PREFIX = "shell-printlab-";
export const PRINT_LAB_CHAT_KEY = "nyx.print-lab.chat";
export const PRINT_LAB_CHAT_TITLE = "Print Lab";
export const PRINT_LAB_CHAT_LINES = 40;

/** A question from the chat, until the turn that asked it ends. */
export type PrintLabAsk = {
  item: ElicitItem;
  /** Goes up when an answer didn't reach the agent, so the card starts over. */
  tries: number;
};

export type PrintLabChatState = {
  open: boolean;
  /** The saved conversation; null until the first message. */
  chat: string | null;
  lines: TranscriptLine[];
  said: string | null;
  reply: ReplyFold;
  running: boolean;
  asks: PrintLabAsk[];
  draft: string;
  error: string | null;
};

function savedChat(): string | null {
  try {
    const id = localStorage.getItem(PRINT_LAB_CHAT_KEY);
    return id?.startsWith(PRINT_LAB_CHAT_PREFIX) ? id : null;
  } catch {
    return null;
  }
}

function saveChat(id: string | null) {
  try {
    if (id) localStorage.setItem(PRINT_LAB_CHAT_KEY, id);
    else localStorage.removeItem(PRINT_LAB_CHAT_KEY);
  } catch {
    // Without storage the chat still works until the app closes.
  }
}

function newChatId(): string {
  return `${PRINT_LAB_CHAT_PREFIX}${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

/**
 * Print Lab's own conversation. It lives outside the page, because the page
 * remounts when another tab opens a model in it, and a question that waits for
 * an answer comes only once.
 */
export function createPrintLabChat() {
  let state: PrintLabChatState = {
    open: false,
    chat: savedChat(),
    lines: [],
    said: null,
    reply: EMPTY_REPLY,
    running: false,
    asks: [],
    draft: "",
    error: null,
  };
  const listeners = new Set<() => void>();
  let listening: Promise<unknown> | null = null;
  let loads = 0;
  let sending = false;

  function set(next: Partial<PrintLabChatState>) {
    state = { ...state, ...next };
    listeners.forEach((tell) => tell());
  }

  const helperAsks = () => state.asks.filter(({ item }) => item.helper && !item.answer);

  /** The turn is over: its reply is in the saved chat, and only a helper's
   * question still waits. An answered card stays until the next message. A
   * message sent from here runs until its call returns, just after `done`. */
  function endTurn() {
    set({
      running: sending,
      said: null,
      reply: EMPTY_REPLY,
      asks: state.asks.filter(({ item }) => item.helper || item.answer),
    });
  }

  function onEvent({ conversationId, event, helper }: ChatEnvelope) {
    if (conversationId !== state.chat) return;
    if (event.kind === "elicit") {
      // A turn started in Chat shows its question there.
      if (!helper && !state.running) return;
      if (state.asks.some(({ item }) => item.id === event.id)) return;
      set({ asks: [...state.asks, { item: { ...event, answer: null, helper }, tries: 0 }] });
      return;
    }
    if (event.kind === "awake") {
      set({ running: true });
      return;
    }
    if (helper) return;
    const reply = foldReply(state.reply, event);
    if (reply !== state.reply) set({ reply });
    if (event.kind === "error") set({ error: event.message });
    if (event.kind === "done") {
      endTurn();
      void refresh();
    }
  }

  function listen(): Promise<unknown> {
    listening ??= onChatEvent(onEvent).catch((err: unknown) => {
      listening = null;
      throw err;
    });
    return listening;
  }

  /** Reads the saved lines. With `drop`, a chat that is no longer saved was
   * deleted: its id can't be used again, so the next message starts a new
   * one. Without it, the turn that just ended may not be saved yet. */
  async function refresh(drop = false): Promise<void> {
    const { chat } = state;
    if (!chat) return;
    const load = ++loads;
    try {
      const { lines } = await loadChat(chat, PRINT_LAB_CHAT_LINES);
      if (load === loads && state.chat === chat) set({ lines });
    } catch (err) {
      const saved = await listChats().then(
        (rows) => rows.some((row) => row.id === chat),
        () => true,
      );
      if (load !== loads || state.chat !== chat) return;
      if (saved) {
        set({ error: `Couldn't load this chat: ${errorText(err)}` });
      } else if (drop) {
        saveChat(null);
        set({ chat: null, lines: [] });
      }
    }
  }

  return {
    get: () => state,
    subscribe(tell: () => void) {
      listeners.add(tell);
      return () => {
        listeners.delete(tell);
      };
    },
    /** The chat on screen when Print Lab is, for reply notices. */
    shownChat: () => (state.open ? (state.chat ?? undefined) : undefined),
    /** `chat` is this one and its turn runs, so its questions wait here. */
    owns: (chat: string) => state.running && state.chat === chat,

    setOpen(open: boolean) {
      set({ open });
      if (!open) return;
      listen().catch((err: unknown) => set({ error: errorText(err) }));
      if (!state.running) void refresh(true);
    },
    setDraft: (draft: string) => set({ draft }),

    /** Sends `text`. `untyped` names the parts of it the person didn't type. */
    async say(text: string, untyped: string[] = []) {
      const message = text.trim();
      if (!message || state.running) return;
      sending = true;
      set({
        running: true,
        said: message,
        reply: EMPTY_REPLY,
        asks: helperAsks(),
        error: null,
        draft: state.draft === text ? "" : state.draft,
      });
      try {
        await listen();
        await refresh(true);
        const fresh = state.chat === null;
        const chat = state.chat ?? newChatId();
        if (fresh) {
          saveChat(chat);
          set({ chat });
        }
        await sendChat(chat, message, undefined, [], untyped);
        if (fresh) await renameChat(chat, PRINT_LAB_CHAT_TITLE).catch(() => {});
        await refresh();
      } catch (err) {
        set({ error: errorText(err), draft: state.draft || message });
      } finally {
        sending = false;
        endTurn();
      }
    },

    async stop() {
      if (!state.chat) return;
      try {
        await cancelChat(state.chat);
      } catch (err) {
        set({ error: errorText(err) });
      }
    },

    async answer(item: ElicitItem, action: ElicitAction, value: string, field?: string) {
      const { chat } = state;
      if (!chat) return;
      const mark = (answer: ElicitAction | null, retry: number) =>
        set({
          asks: state.asks.map((ask) =>
            ask.item.id === item.id ? { item: { ...ask.item, answer }, tries: ask.tries + retry } : ask,
          ),
        });
      mark(action, 0);
      try {
        await answerElicit(chat, item.id, action, field ?? item.fieldName, value);
      } catch (err) {
        // The agent never got it and still asks: give the card back.
        mark(null, 1);
        set({ error: errorText(err) });
      }
    },
  };
}

export type PrintLabChatStore = ReturnType<typeof createPrintLabChat>;

export const printLabChat = createPrintLabChat();
