import { useMemo, type ReactNode } from "react";
import { useVoiceMode, VoiceButton, VoiceCaption, VoiceLine } from "../../VoiceMode";
import { VoiceContext, type ChatVoiceSession, type ChatVoiceValue } from "./voiceContext";

/** Owns the VoiceMode session and UI exports for a desktop chat tree. */
export default function VoiceProvider({ children }: { children: ReactNode }) {
  const voice = useVoiceMode();
  const value = useMemo<ChatVoiceValue>(
    () => ({
      state: voice.state,
      session: voice.session as ChatVoiceSession,
      caption: voice.caption,
      line: voice.line,
      VoiceButton: VoiceButton as ChatVoiceValue["VoiceButton"],
      VoiceCaption,
      VoiceLine,
    }),
    [voice],
  );
  return <VoiceContext.Provider value={value}>{children}</VoiceContext.Provider>;
}
