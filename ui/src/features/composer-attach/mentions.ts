/** Helpers for `@file`, `@symbol`, and other project-chat mentions in the composer. */

const MENTION_WITHOUT_PROJECT = /(?:^|[\s([{"'])@(?:file(?::\S*)?|folder:\S*|symbol:\S*|diff\b|staged\b|git:\d*)/i;
const ACTIVE_FILE_MENTION = /(?:^|[\s([{"'])(@file:([^\s]*))$/i;

export interface MentionRange {
  start: number;
  end: number;
  query: string;
}

/** True when the draft contains a workspace `@`-mention (such as `@file` or `@symbol:`)
 * that only resolves once a project is attached. Ignores emails like `user@file.com`. */
export function hasUnattachedMention(draft: string): boolean {
  return MENTION_WITHOUT_PROJECT.test(draft);
}

/** When the caret sits inside or at the end of an `@file:<query>` token, returns its
 * span and query text so the project file picker can filter live. */
export function activeFileMention(draft: string, caret: number): MentionRange | null {
  const safeCaret = Math.max(0, Math.min(caret, draft.length));
  const before = draft.slice(0, safeCaret);
  const match = ACTIVE_FILE_MENTION.exec(before);
  if (!match) return null;
  const token = match[1];
  const query = match[2] ?? "";
  const start = safeCaret - token.length;
  return { start, end: safeCaret, query };
}

/** Inserts `@file:<relPath>` into `draft`, replacing `replaceRange` when picking from
 * a typed `@file:` prefix, or inserting cleanly at `caret` with surrounding space. */
export function insertFileMention(
  draft: string,
  caret: number,
  relPath: string,
  replaceRange?: { start: number; end: number },
): { text: string; caret: number } {
  const token = `@file:${relPath}`;
  const start = replaceRange ? Math.max(0, Math.min(replaceRange.start, draft.length)) : Math.max(0, Math.min(caret, draft.length));
  const end = replaceRange ? Math.max(start, Math.min(replaceRange.end, draft.length)) : start;
  const before = draft.slice(0, start);
  const after = draft.slice(end);
  const lead = before.length > 0 && !/\s$/.test(before) ? " " : "";
  const trail = after.length === 0 || !/^\s/.test(after) ? " " : "";
  const inserted = `${lead}${token}${trail}`;
  const nextText = `${before}${inserted}${after}`;
  const nextCaret = before.length + lead.length + token.length + (trail ? 1 : after.startsWith(" ") ? 1 : 0);
  return { text: nextText, caret: nextCaret };
}
