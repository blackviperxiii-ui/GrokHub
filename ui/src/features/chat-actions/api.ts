import { call } from "../../transport";
import type { CodeDiff, CodeRangeChanges } from "../../api";

/** Marks the start of this chat's turn in its project folder: Changes
 * lists what the turn changed from here. */
export function chatTurnMark(conversationId: string): Promise<void> {
  return call<void>("code_turn_mark", { conversationId });
}

/** What Changes compares the files with: the turn's start, or the branch's base. */
export type ChangesRange = "turn" | "branch";

export function chatRangeChanges(conversationId: string, range: ChangesRange): Promise<CodeRangeChanges> {
  return call<CodeRangeChanges>("code_range_changes", { range, conversationId });
}

export function chatRangeDiff(conversationId: string, path: string, range: ChangesRange): Promise<CodeDiff> {
  return call<CodeDiff>("code_range_diff", { path, range, conversationId });
}

/** Accepts or rejects one hunk of the last turn's diff, given as it was shown. */
export function chatTurnHunk(
  conversationId: string,
  path: string,
  hunk: string,
  choice: "accept" | "reject",
): Promise<void> {
  return call<void>("code_range_hunk", { path, hunk, choice, conversationId });
}

/** What Undo all did. */
export interface Undone {
  /** Files left alone, such as one git ignored when the turn started. */
  left: string[];
  /** The folder with the files it removed or wrote over, as they were. */
  kept: string | null;
}

/** Puts every file back on disk as the turn found it. */
export function chatTurnUndoAll(conversationId: string): Promise<Undone> {
  return call<Undone>("code_range_undo_all", { conversationId });
}

/** One saved step of the agent's file edits, as `/rewind step` lists it. */
export interface RewindStep {
  step: number;
  /** Seconds since 1970. */
  createdAt: number;
  /** Empty when the step saved nothing, so it can't be restored. */
  files: string[];
  /** What the step could not save. */
  partial: string | null;
}

export function chatRewindSteps(conversationId: string): Promise<RewindStep[]> {
  return call<RewindStep[]>("code_rewind_steps", { conversationId });
}

/** Puts a step's files back and says what it did and how to undo it. */
export function chatRewindRestore(conversationId: string, step: number): Promise<string> {
  return call<string>("code_rewind_restore", { conversationId, step });
}

/** Puts one file back on disk as the turn found it. */
export function chatTurnUndo(conversationId: string, path: string): Promise<void> {
  return call<void>("code_range_undo", { path, conversationId });
}

/** Keeps one file as it is now, so Changes no longer lists it. */
export function chatTurnKeep(conversationId: string, path: string): Promise<void> {
  return call<void>("code_range_keep", { path, conversationId });
}
