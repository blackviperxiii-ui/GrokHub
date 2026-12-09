import { matchSorter } from "match-sorter";
import type { CodeFileEntry } from "../../api";

/** Rank project files for the Ctrl+P quick-open query. Empty query keeps walk order. */
export function rankQuickOpen(files: readonly CodeFileEntry[], query: string): CodeFileEntry[] {
  const q = query.trim();
  if (!q) return [...files];
  return matchSorter(files, q, { keys: ["path", "name"] });
}
