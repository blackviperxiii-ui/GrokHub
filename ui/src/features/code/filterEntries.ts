import { matchSorter } from "match-sorter";
import type { CodeFileEntry } from "../../api";

/** Filter folder entries by name/path. Empty query keeps the listing order. */
export function filterEntries(entries: readonly CodeFileEntry[], query: string): CodeFileEntry[] {
  const q = query.trim();
  if (!q) return [...entries];
  return matchSorter(entries, q, { keys: ["name", "path"] });
}
