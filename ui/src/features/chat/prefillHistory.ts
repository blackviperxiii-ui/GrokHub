// The saved messages of a chat another page opens with text to fill or send.
import { loadChat, type Transcript } from "../../api";

/** Whether chat `id` may have saved messages to show: Journal, Resume and
 * Pulse reopen chats under `shell-` ids. The web app has no saved chats. */
export function mayHaveHistory(id: string, remote?: boolean): boolean {
  return !remote && id.startsWith("shell-");
}

/** The saved chat, or null for an id nothing was saved under yet. */
export async function loadPrefillHistory(id: string): Promise<Transcript | null> {
  try {
    const saved = await loadChat(id);
    return saved?.id === id ? saved : null;
  } catch {
    return null;
  }
}

/** Saved messages go above whatever landed while they loaded. */
export function withHistory<T>(saved: readonly T[], now: readonly T[]): T[] {
  return [...saved, ...now];
}
