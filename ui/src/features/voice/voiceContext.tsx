import { createContext, useContext, type ComponentType } from "react";
import type { DesktopNyxTalk } from "../../desktopNyxApi";

/** Minimal session surface Chat needs; matches VoiceSession's public calls. */
export type ChatVoiceSession = {
  feed: (text: string, chatId: string) => void;
  replyDone: (text: string, chatId: string) => void;
  handlers: (send: (words: string) => void, onNote: (note: string) => void) => void;
  forChat: (id: string | null) => void;
  talkTo: (talk: ((talk: DesktopNyxTalk | null) => void) | null | undefined) => void;
  start: () => Promise<void>;
  tap: () => void | Promise<void>;
  stop: (msg?: string) => void | Promise<void>;
};

export type ChatVoiceState = "off" | "listening" | "thinking" | "speaking";

export type ChatVoiceValue = {
  state: ChatVoiceState;
  session: ChatVoiceSession;
  caption: string;
  line: string;
  VoiceButton: ComponentType<{ state: ChatVoiceState; session: ChatVoiceSession; disabled?: boolean }>;
  VoiceCaption: ComponentType<{ text: string; state: ChatVoiceState }>;
  VoiceLine: ComponentType<{ text: string }>;
};

const SILENT_SESSION: ChatVoiceSession = {
  feed() {},
  replyDone() {},
  handlers() {},
  forChat() {},
  talkTo() {},
  async start() {},
  tap() {},
  async stop() {},
};

function NullVoiceUi() {
  return null;
}

/** Used when voice is remote-disabled or the lazy provider has not mounted. */
export const SILENT_VOICE: ChatVoiceValue = {
  state: "off",
  session: SILENT_SESSION,
  caption: "",
  line: "",
  VoiceButton: NullVoiceUi,
  VoiceCaption: NullVoiceUi,
  VoiceLine: NullVoiceUi,
};

export const VoiceContext = createContext<ChatVoiceValue | null>(null);

export function useChatVoice(): ChatVoiceValue {
  return useContext(VoiceContext) ?? SILENT_VOICE;
}
