import {
  answerElicit,
  cancelChat,
  helperQuestions,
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
import { scrubHeld } from "../../heldScrub";
import { isTraceItem } from "../trace-tree/trace";
import { EMPTY_REPLY, foldReply, type ReplyFold } from "../chat/replyFold";

/** An id under this prefix pins the print3d, cad and blender tools to the chat
 * (`PREFIX` in crates/nyx-agent/src/print_lab_chat.rs). */
export const PRINT_LAB_CHAT_PREFIX = "shell-printlab-";
export const PRINT_LAB_CHAT_KEY = "nyx.print-lab.chat";
export const PRINT_LAB_CHAT_TITLE = "Print Lab";
export const PRINT_LAB_CHAT_LINES = 40;
/** What Chat says when you send in this chat while the drawer's turn runs. */
export const PRINT_LAB_BUSY = "Print Lab is getting a reply in this chat. Send this when it ends.";

export function isPrintLabChat(id: string): boolean {
  return id.startsWith(PRINT_LAB_CHAT_PREFIX);
}

/** Who shows the turn that runs now. "chat": it was sent from Chat, or a
 * helper woke it, and Chat shows its questions, so no question is asked in two
 * places. */
export type PrintLabTurn = "none" | "here" | "chat";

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
  turn: PrintLabTurn;
  asks: PrintLabAsk[];
  draft: string;
  error: string | null;
};

function savedChat(): string | null {
  try {
    const id = localStorage.getItem(PRINT_LAB_CHAT_KEY);
    return id && isPrintLabChat(id) ? id : null;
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
    turn: "none",
    asks: [],
    draft: "",
    error: null,
  };
  const listeners = new Set<() => void>();
  let listening: Promise<unknown> | null = null;
  let loads = 0;
  /** Stop was pressed before the message left. */
  let stopped = false;

  function set(next: Partial<PrintLabChatState>) {
    state = { ...state, ...next };
    listeners.forEach((tell) => tell());
  }

  const helperAsks = () => state.asks.filter(({ item }) => item.helper && !item.answer);

  /** The turn is over: its reply is in the saved chat, and only a helper's
   * question still waits. An answered card stays until the next message. */
  function endTurn(turn: PrintLabTurn = "none") {
    set({
      turn,
      said: null,
      reply: EMPTY_REPLY,
      asks: state.asks.filter(({ item }) => item.helper || item.answer),
    });
  }

  function onEvent({ conversationId, event, helper }: ChatEnvelope) {
    if (conversationId !== state.chat) return;
    if (event.kind === "elicit") {
      if (!helper && state.turn !== "here") return;
      if (state.asks.some(({ item }) => item.id === event.id)) return;
      const reply = helper ? state.reply : foldReply(state.reply, event);
      set({ reply, asks: [...state.asks, { item: { ...event, answer: null, helper }, tries: 0 }] });
      return;
    }
    if (helper) return;
    if (state.turn === "none" && ["awake", "thought", "text", "tool"].includes(event.kind)) set({ turn: "chat" });
    const reply = foldReply(state.reply, event);
    if (reply !== state.reply) set({ reply });
    if (event.kind === "error") set({ error: event.message });
    if (event.kind === "done") {
      // A message sent from here runs until its call returns, just after this.
      endTurn(state.turn === "here" ? "here" : "none");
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
      if (load !== loads || state.chat !== chat) return;
      set({ lines });
      await matchHelperAsks(chat);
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

  /** A helper's question can be answered in Chat, or asked before the drawer
   * first opened. */
  async function matchHelperAsks(chat: string) {
    const shown = helperAsks().map(({ item }) => item.id);
    const waiting = await helperQuestions(chat).catch(() => null);
    if (!waiting || state.chat !== chat) return;
    const still = new Set(waiting.map((event) => (event.kind === "elicit" ? event.id : "")));
    const gone = new Set(shown.filter((id) => !still.has(id)));
    if (gone.size > 0) set({ asks: state.asks.filter(({ item }) => item.answer || !gone.has(item.id)) });
    waiting.forEach((event) => onEvent({ conversationId: chat, event, helper: true }));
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
    /** `chat` is this one and its turn was sent from here, so its questions
     * wait here. */
    owns: (chat: string) => state.turn === "here" && state.chat === chat,

    setOpen(open: boolean) {
      set({ open });
      if (!open) return;
      listen().catch((err: unknown) => set({ error: errorText(err) }));
      if (state.turn === "none") void refresh(true);
    },
    setDraft: (draft: string) => set({ draft }),

    /** Sends `text`. `untyped` names the parts of it the person didn't type. */
    async say(text: string, untyped: string[] = []) {
      const message = text.trim();
      if (!message || state.turn !== "none") return;
      stopped = false;
      set({
        turn: "here",
        said: message,
        reply: { ...EMPTY_REPLY, startedAt: Date.now() },
        asks: helperAsks(),
        error: null,
        draft: state.draft === text ? "" : state.draft,
      });
      try {
        await listen();
        await refresh(true);
        if (stopped) {
          set({ draft: state.draft || message });
          return;
        }
        const fresh = state.chat === null;
        const chat = state.chat ?? newChatId();
        if (fresh) {
          saveChat(chat);
          set({ chat });
        }
        try {
          await sendChat(chat, message, undefined, [], untyped);
        } finally {
          // A turn that failed late is saved too.
          if (fresh) await renameChat(chat, PRINT_LAB_CHAT_TITLE).catch(() => {});
        }
        await refresh();
      } catch (err) {
        set({ error: errorText(err), draft: state.draft || message });
      } finally {
        endTurn();
      }
    },

    async stop() {
      stopped = true;
      if (!state.chat) return;
      try {
        await cancelChat(state.chat);
      } catch (err) {
        set({ error: errorText(err) });
      }
      // A turn that broke off before its `done` would hold the box for good.
      if (state.turn === "chat") endTurn();
    },

    async answer(item: ElicitItem, action: ElicitAction, value: string, field?: string) {
      const { chat } = state;
      if (!chat) return;
      const chose = item.options?.some((option) => option.label === value) || item.chips?.some((chip) => chip.text === value);
      const mark = (answer: ElicitAction | null, retry: number) =>
        set({
          asks: state.asks.map((ask) =>
            ask.item.id === item.id
              ? {
                  item: { ...ask.item, answer, ...(chose ? { chose: answer === "accept" ? value : undefined } : {}) },
                  tries: ask.tries + retry,
                }
              : ask,
          ),
        });
      mark(action, 0);
      // As in Chat: a secret typed here leaves the steps already on the page.
      if (action === "accept" && item.secret) {
        const trace = scrubHeld([...state.reply.trace], value).filter(isTraceItem);
        set({ reply: { ...state.reply, trace } });
      }
      try {
        await answerElicit(chat, item.id, action, field ?? item.fieldName, value);
      } catch (err) {
        // The agent never got it. While it still asks, give the card back.
        if (state.turn === "here" || item.helper) mark(null, 1);
        else set({ asks: state.asks.filter((ask) => ask.item.id !== item.id) });
        set({ error: errorText(err) });
      }
    },
  };
}

export type PrintLabChatStore = ReturnType<typeof createPrintLabChat>;

export const printLabChat = createPrintLabChat();
