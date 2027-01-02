// Unsent composer text, kept by chat across switches, reloads and restarts.
import { useEffect, useEffectEvent, type RefObject } from "react";

export const COMPOSER_DRAFTS_KEY = "chat.composer.drafts";
export const MAX_COMPOSER_DRAFTS = 50;
export const DRAFT_SAVE_MS = 250;

export type ComposerDraft = {
  text: string;
  /** What the window put in the box: not typed, so its `@` references stay text. */
  untyped: string[];
  /** The chat had no message yet, so it is in no chat list to go back to. */
  unsent: boolean;
};

type StoredDraft = ComposerDraft & { chat: string };

function isStoredDraft(value: unknown): value is StoredDraft {
  if (!value || typeof value !== "object") return false;
  const row = value as Record<string, unknown>;
  return (
    typeof row.chat === "string" &&
    typeof row.text === "string" &&
    typeof row.unsent === "boolean" &&
    Array.isArray(row.untyped) &&
    row.untyped.every((piece) => typeof piece === "string")
  );
}

/** Newest first. */
function load(): StoredDraft[] {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(COMPOSER_DRAFTS_KEY) ?? "[]");
    return Array.isArray(parsed) ? parsed.filter(isStoredDraft) : [];
  } catch {
    return [];
  }
}

function store(rows: StoredDraft[]): void {
  try {
    if (rows.length === 0) localStorage.removeItem(COMPOSER_DRAFTS_KEY);
    else localStorage.setItem(COMPOSER_DRAFTS_KEY, JSON.stringify(rows.slice(0, MAX_COMPOSER_DRAFTS)));
  } catch {
    // Private mode or a full disk quota: the draft still lives in the page.
  }
}

export function readComposerDraft(chat: string): ComposerDraft | null {
  const row = load().find((r) => r.chat === chat);
  return row ? { text: row.text, untyped: row.untyped, unsent: row.unsent } : null;
}

/** Blank text clears the chat's draft. */
export function writeComposerDraft(chat: string, draft: ComposerDraft): void {
  if (!draft.text.trim()) {
    clearComposerDrafts([chat]);
    return;
  }
  store([{ chat, ...draft }, ...load().filter((r) => r.chat !== chat)]);
}

/** Puts `lines` under the draft `chat` already has. `kept` is the page's own
 * copy of that draft, which wins over the stored one. */
export function appendComposerDraft(
  chat: string,
  lines: readonly string[],
  untyped: readonly string[],
  kept?: { text: string; untyped: string[] },
): { text: string; untyped: string[] } {
  const stored = readComposerDraft(chat);
  const was = kept ?? stored ?? { text: "", untyped: [] };
  const back = lines.join("\n\n");
  const next = {
    text: was.text.trim() ? `${was.text.trimEnd()}\n\n${back}` : back,
    untyped: [...was.untyped, ...untyped],
  };
  writeComposerDraft(chat, { ...next, unsent: stored?.unsent ?? false });
  return next;
}

export function clearComposerDrafts(chats: readonly string[]): void {
  const rows = load();
  const kept = rows.filter((r) => !chats.includes(r.chat));
  if (kept.length !== rows.length) store(kept);
}

/** Takes out the newest draft typed in a chat that never got a message. */
export function takeUnsentDraft(): ComposerDraft | null {
  const row = load().find((r) => r.unsent);
  if (!row) return null;
  clearComposerDrafts([row.chat]);
  return { text: row.text, untyped: row.untyped, unsent: true };
}

/** Saves the box shortly after typing stops, and at once when it empties or
 * the page goes away. */
export function useSavedComposerDraft(
  chat: string,
  text: string,
  untyped: RefObject<string[]>,
  unsent: boolean,
): void {
  const save = useEffectEvent(() => writeComposerDraft(chat, { text, untyped: untyped.current, unsent }));

  useEffect(() => {
    if (!text.trim()) {
      save();
      return;
    }
    const timer = window.setTimeout(() => save(), DRAFT_SAVE_MS);
    return () => window.clearTimeout(timer);
  }, [chat, text]);

  useEffect(() => {
    const flush = () => save();
    window.addEventListener("pagehide", flush);
    return () => {
      window.removeEventListener("pagehide", flush);
      flush();
    };
  }, []);
}
