import { useEffect, useSyncExternalStore } from "react";
import { codeTestPlan, codeTestRun, getQueue, type CodeTestResult, type Review } from "../../api";

export type ChatAction = "changes" | "review" | "test" | "ship";

export const CHAT_ACTIONS: { action: ChatAction; label: string; hint: string }[] = [
  { action: "changes", label: "Changes", hint: "See and undo what the last reply changed" },
  { action: "review", label: "Review", hint: "Have a helper read the change, without editing" },
  { action: "test", label: "Test", hint: "Run this project's tests" },
  { action: "ship", label: "Ship", hint: "Commit and push, asking you first" },
];

/** The same words as the Tasks panel's Review button. */
export const REVIEW_ASK = "Review the change: start one helper with type review, then tell me what it found.";

/** `/changes`, `/review`, `/test` or `/ship` typed alone. */
export function chatActionOf(line: string): ChatAction | null {
  const m = /^\s*\/(changes|review|test|ship)\s*$/.exec(line);
  return m ? (m[1] as ChatAction) : null;
}

/** Names of the failed tests in a run's output: Rust, Vitest or Jest, pytest and Go. */
export function failingTests(output: string): string[] {
  const names = new Set<string>();
  for (const raw of output.split("\n")) {
    if (/^(?:FAIL|ok)\t/.test(raw)) continue;
    const line = raw.trim();
    const hit =
      /^test (\S+) \.\.\. FAILED$/.exec(line) ??
      /^FAILED (\S+?)(?: - .*)?$/.exec(line) ??
      /^--- FAIL: (\S+)/.exec(line) ??
      /^(?:FAIL|×|✗)\s+(.+?)(?:\s+\d+m?s)?$/.exec(line);
    if (hit) names.add(hit[1]);
  }
  return [...names];
}

export type Run<T> = { state: "running" } | { state: "done"; value: T } | { state: "failed"; error: string };

const runs = new Map<string, Run<unknown>>();
const listeners = new Set<() => void>();

function set(key: string, run: Run<unknown>) {
  runs.set(key, run);
  for (const l of listeners) l();
}

function subscribe(l: () => void) {
  listeners.add(l);
  return () => listeners.delete(l);
}

function begin<T>(key: string, start: () => Promise<T>) {
  if (runs.has(key)) return;
  set(key, { state: "running" });
  start().then(
    (value) => set(key, { state: "done", value }),
    (err) => set(key, { state: "failed", error: err instanceof Error ? err.message : String(err) }),
  );
}

const RUNNING: Run<never> = { state: "running" };

/** Starts `start` once per key and keeps its outcome, so a card that scrolls
 * out and back shows the same run instead of starting another. */
export function useRunOnce<T>(key: string, start: () => Promise<T>): Run<T> {
  useEffect(() => begin(key, start), [key, start]);
  return useSyncExternalStore(subscribe, () => (runs.get(key) as Run<T> | undefined) ?? RUNNING);
}

export const NO_TEST_COMMAND = "This project has no test command I can find.";

export async function runTests(conversationId: string): Promise<CodeTestResult> {
  const plan = await codeTestPlan(null, conversationId);
  if (!plan.command) throw new Error(NO_TEST_COMMAND);
  return codeTestRun(plan.command, conversationId);
}

export const REVIEW_POLL_MS = 4000;
export const REVIEW_WAIT_MS = 20 * 60 * 1000;
export const REVIEW_TIMED_OUT = "No review came back in 20 minutes.";

/** Waits for a review written after `since`. */
export async function awaitReview(conversationId: string, since: number): Promise<Review> {
  const end = Date.now() + REVIEW_WAIT_MS;
  for (;;) {
    const queue = await getQueue(conversationId);
    if (queue.review && queue.review.atMs >= since) return queue.review;
    if (queue.reviewError) throw new Error(queue.reviewError);
    if (Date.now() >= end) throw new Error(REVIEW_TIMED_OUT);
    await new Promise((r) => setTimeout(r, REVIEW_POLL_MS));
  }
}
