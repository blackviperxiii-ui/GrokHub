// How the model's thinking folds in a chat, as the cabin drew it
// (nyx_core::chat_view). A thought starts folded in every chat, the same
// way a Used N tools row does. Expand opens just the one; Collapse folds
// every thought in the chat. The legacy alwaysCollapseThoughts value is
// ignored: it no longer decides the start.
import type { Item } from "./Chat";

/** A thought's fold, once the person chose one. No fold follows the chat's start. */
export type Fold = "expanded" | "minimized";

/** Over an open thought. */
export const THOUGHT_LABEL = "Thought process";
/** The one line a folded thought keeps. */
export const THOUGHT_ROW_LABEL = "Thought";
export const COLLAPSE = "Collapse";
export const EXPAND = "Expand";

/** Thoughts start folded in every chat. */
export function startsCollapsed(): boolean {
  return true;
}

/** Hangout thoughts wait until settings load. A missing Show thinking value
 * still reads as on, matching a desktop older than the setting. Code's agent
 * window always shows thoughts, even when Show thinking is off. */
export function thoughtsShown(
  settings: { showThinking?: boolean } | null,
  embedded: boolean,
): boolean {
  return embedded || (settings !== null && settings.showThinking !== false);
}

/** A fold chosen by hand wins; otherwise thoughts start collapsed. */
export function foldOf(stored: Fold | undefined, startCollapsed: boolean): Fold {
  return stored ?? (startCollapsed ? "minimized" : "expanded");
}

/** Collapse: every thought in the chat folds. */
export function collapseAll(items: Item[]): Item[] {
  return items.map((item) => (item.kind === "thought" ? { ...item, fold: "minimized" } : item));
}

/** Nothing new in the log, only thoughts folded or opened (or the same rows
 * again): the view stays where the person is reading. */
export function onlyFoldsChanged(before: readonly Item[], after: readonly Item[]): boolean {
  return (
    before.length === after.length &&
    after.every((item, i) => {
      const was = before[i];
      return (
        item === was ||
        (item.kind === "thought" && was.kind === "thought" && item.text === was.text) ||
        // Dismiss hides a panel in place: no new content to follow.
        (item.kind === "panel" && was.kind === "panel" && item.id === was.id && item.spec === was.spec)
      );
    })
  );
}

/** Expand: only the thought at `index` opens; the rest keep their fold. */
export function expandOne(items: Item[], index: number): Item[] {
  return items.map((item, i) => (i === index && item.kind === "thought" ? { ...item, fold: "expanded" } : item));
}
