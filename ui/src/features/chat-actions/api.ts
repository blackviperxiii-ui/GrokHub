import { call } from "../../transport";
import type { CodeDiff, CodeRangeChanges } from "../../api";

/** Marks the start of this chat's turn in its project folder: Changes
 * lists what the turn changed from here. */
export function chatTurnMark(conversationId: string): Promise<void> {
  return call<void>("code_turn_mark", { conversationId });
}

export function chatTurnChanges(conversationId: string): Promise<CodeRangeChanges> {
  return call<CodeRangeChanges>("code_range_changes", { range: "turn", conversationId });
}

export function chatTurnDiff(conversationId: string, path: string): Promise<CodeDiff> {
  return call<CodeDiff>("code_range_diff", { path, range: "turn", conversationId });
}

/** Puts one file back on disk as the turn found it. */
export function chatTurnUndo(conversationId: string, path: string): Promise<void> {
  return call<void>("code_range_undo", { path, conversationId });
}

/** Keeps one file as it is now, so Changes no longer lists it. */
export function chatTurnKeep(conversationId: string, path: string): Promise<void> {
  return call<void>("code_range_keep", { path, conversationId });
}
