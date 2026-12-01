// Consecutive tool cards fold into one "Used N tools" row, same deck fold
// as thoughts.ts (Fold, foldOf, Expand / Collapse).
import type { Fold } from "./thoughts";
import { foldOf } from "./thoughts";

export type ToolRow = {
  kind: "tool";
  id: string;
  title: string;
  status: string;
  detail: string;
  picture?: string;
  video?: string;
};

/** The one line a folded tools group keeps. */
export function usedToolsLabel(n: number): string {
  return n === 1 ? "Used 1 tool" : `Used ${n} tools`;
}

export type ToolsMarker = "running" | "failed" | null;

function statusOf(status: string): "running" | "failed" | "done" {
  const s = status.toLowerCase();
  if (s === "failed" || s === "error") return "failed";
  if (s === "pending" || s === "running" || s === "in_progress") return "running";
  return "done";
}

/** Marker on the collapsed row while any call runs, or after one fails. */
export function toolsMarker(tools: readonly { status: string }[]): ToolsMarker {
  if (tools.some((t) => statusOf(t.status) === "running")) return "running";
  if (tools.some((t) => statusOf(t.status) === "failed")) return "failed";
  return null;
}

export const TOOLS_MARKER_RUNNING = "Running";
export const TOOLS_MARKER_FAILED = "Failed";

/** A fold chosen by hand wins; tools groups start collapsed. */
export function toolsFoldOf(stored: Fold | undefined): Fold {
  return foldOf(stored, true);
}

export type LogViewRow =
  | { type: "single"; index: number }
  | { type: "tools"; start: number; end: number };

/** Consecutive `kind: "tool"` rows become one group. Permission, elicit,
 * media, thought and the rest stay as their own rows. */
export function groupToolRows(items: readonly { kind: string }[]): LogViewRow[] {
  const rows: LogViewRow[] = [];
  let i = 0;
  while (i < items.length) {
    if (items[i].kind === "tool") {
      let end = i;
      while (end + 1 < items.length && items[end + 1].kind === "tool") end += 1;
      rows.push({ type: "tools", start: i, end });
      i = end + 1;
    } else {
      rows.push({ type: "single", index: i });
      i += 1;
    }
  }
  return rows;
}

/** A saved "tools" line's names as one collapsed group's tool rows. */
export function toolsFromNames(text: string): ToolRow[] {
  return text
    .split(",")
    .map((name) => name.trim())
    .filter(Boolean)
    .map((title, i) => ({
      kind: "tool" as const,
      id: `saved-tool-${i}-${title}`,
      title,
      status: "done",
      detail: "",
    }));
}
