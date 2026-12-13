// Ranking, fuzzy matching, and synonym helpers for the lazy Command Palette.
import { matchSorter } from "match-sorter";
import { type Capabilities, type QuickChip } from "./api";
import { keyLabel } from "./features/rail/keyLabel";
import {
  COMMANDS,
  COMPOSER_SLASH,
  NO_CHATS,
  NO_SLASH,
  SETTINGS_KEYS,
  shellKeys,
  type ChatHit,
  type ChatSource,
  type CommandId,
  type CommandRunners,
  type CommandState,
  type PaletteRow,
  type SlashHit,
  type SlashSource,
} from "./features/rail/paletteShell";
import SYNONYMS from "./paletteSynonyms.json";

export type { ChatHit, ChatSource, CommandId, CommandRunners, CommandState, SlashHit, SlashSource };
export { COMMANDS, COMPOSER_SLASH, NO_CHATS, NO_SLASH, SETTINGS_KEYS, shellKeys };

/** The sources' rows for one query, already looked up. */
export interface PaletteExtras {
  runners: CommandRunners;
  signedOut: boolean;
  chats: readonly ChatHit[];
  slash: readonly SlashHit[];
  chips?: readonly QuickChip[];
  showDeveloper?: boolean;
}

export function commandRows(caps: Capabilities, state: CommandState): PaletteRow[] {
  return COMMANDS.filter((c) => state.runners[c.id] && c.shows(caps, state)).map((c) => ({
    label: c.labelOn?.(caps) ?? c.label,
    keys: c.keys ? keyLabel(c.keys, { literal: c.literalKeys }) : undefined,
    action: { kind: "command", id: c.id },
  }));
}

/** Rows of recent chats the palette lists at most. */
export const CHAT_ROWS = 5;

export function chatRows(hits: readonly ChatHit[]): PaletteRow[] {
  return hits.slice(0, CHAT_ROWS).map((hit) => ({
    label: `Chat: ${hit.title}`,
    action: { kind: "chat", id: hit.id },
  }));
}

/** A slash pick puts the command in the chat box, where Enter runs it. */
export function slashRows(hits: readonly SlashHit[]): PaletteRow[] {
  return hits.map((hit) => ({ label: hit.name, action: { kind: "ask", text: hit.insert } }));
}

/** The older words the cabin's palette also answers to, by the row they find.
 * paletteSynonyms.json is shared with a Rust test that checks each word finds
 * the same row in the cabin. */
export const PALETTE_SYNONYMS: readonly { word: string; row: string }[] = SYNONYMS;

/** The label contains `q` (trimmed, lower case). Exact tier for ranking. */
export function isExactAnswer(label: string, q: string): boolean {
  return label.toLowerCase().includes(q);
}

/** A cabin synonym of this row starts with `q`. Synonym tier for ranking. */
export function isSynonymAnswer(label: string, q: string): boolean {
  return PALETTE_SYNONYMS.some((s) => s.row === label && s.word.startsWith(q));
}

/** Whether a row labelled `label` answers to `q` (trimmed, lower case): the
 * label contains it, or a synonym of the row starts with it, as in the cabin. */
export function answersTo(label: string, q: string): boolean {
  return isExactAnswer(label, q) || isSynonymAnswer(label, q);
}

/** Rank rows for a non-empty query: exact, then synonym, then match-sorter
 * fuzzy only when neither exact nor synonym hit (true fallback). `synonymOf`
 * adds shell-only synonym hits (Settings section words). Exact equality with
 * `q` sits ahead of other exact hits. */
export function rankPaletteRows<T extends { label: string }>(
  rows: readonly T[],
  q: string,
  synonymOf: (row: T) => boolean = (row) => isSynonymAnswer(row.label, q),
): T[] {
  const exact: T[] = [];
  const synonym: T[] = [];
  const rest: T[] = [];
  for (const row of rows) {
    if (isExactAnswer(row.label, q)) exact.push(row);
    else if (synonymOf(row) || isSynonymAnswer(row.label, q)) synonym.push(row);
    else rest.push(row);
  }
  const equal = exact.filter((row) => row.label.toLowerCase() === q);
  const otherExact = exact.filter((row) => row.label.toLowerCase() !== q);
  if (exact.length > 0 || synonym.length > 0) return [...equal, ...otherExact, ...synonym];
  // Short queries produce too many MATCHES hits (e.g. "sign" → Settings rows).
  if (q.length < 5) return [];
  return matchSorter(rest, q, { keys: ["label"] });
}
