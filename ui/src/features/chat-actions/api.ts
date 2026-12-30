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

/** One commit on the project's branch. */
export interface RevertCommit {
  sha: string;
  short: string;
  subject: string;
  /** A merge commit isn't reverted here. */
  merge: boolean;
}

/** What a revert would run, or why it won't. */
export interface RevertPlan {
  sha: string;
  short: string;
  subject: string;
  branch: string | null;
  revertCommand: string;
  /** Null when the revert stays on this computer: the branch has other commits that aren't on origin. */
  pushCommand: string | null;
  /** The branch that keeps the commit from before the revert. */
  backup: string;
  blocked: string | null;
}

export interface Reverted {
  commit: string;
  backup: string;
  summary: string;
  output: string;
}

export function chatRevertList(conversationId: string): Promise<RevertCommit[]> {
  return call<RevertCommit[]>("code_revert_list", { conversationId });
}

export function chatRevertPlan(conversationId: string, sha: string): Promise<RevertPlan> {
  return call<RevertPlan>("code_revert_plan", { conversationId, sha });
}

/** Runs after a yes to `plan`. The app refuses when it would now run anything else. */
export function chatRevertRun(conversationId: string, plan: RevertPlan): Promise<Reverted> {
  const { sha, revertCommand, pushCommand, backup } = plan;
  return call<Reverted>("code_revert_run", {
    conversationId,
    sha,
    confirmed: true,
    seen: { revertCommand, pushCommand, backup },
  });
}

/** One file git left in conflict. */
export interface ConflictFile {
  path: string;
  /** What the file on disk holds now. */
  holds: "markers" | "ours" | "theirs" | "edited";
  oursDeleted: boolean;
  theirsDeleted: boolean;
  /** Why it can't be resolved here. */
  blocked: string | null;
}

export interface Conflicts {
  operation: "merge" | "rebase" | "cherryPick" | "revert" | "patches" | null;
  /** The command that finishes the operation once no file is in conflict. */
  finish: string | null;
  files: ConflictFile[];
}

export type ConflictPick = "ours" | "theirs" | "manual";

export function chatConflicts(conversationId: string): Promise<Conflicts> {
  return call<Conflicts>("code_conflicts", { conversationId });
}

/** Writes one version of the file. It stays in conflict until it is marked resolved. */
export function chatConflictPick(
  conversationId: string,
  path: string,
  pick: ConflictPick,
): Promise<{ conflicts: Conflicts; kept: string | null }> {
  return call("code_conflict_pick", { conversationId, path, pick });
}

export function chatConflictResolved(conversationId: string, path: string): Promise<Conflicts> {
  return call<Conflicts>("code_conflict_resolved", { conversationId, path });
}
