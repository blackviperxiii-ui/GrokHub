import { useEffect, useSyncExternalStore } from "react";
import { codeTestPlan, codeTestRun, getQueue, type CodeTestResult, type Queue, type Review } from "../../api";
import { errorText } from "../../errorText";

export type ChatAction = "changes" | "review" | "test" | "ship";

export const CHAT_ACTIONS: { action: ChatAction; label: string; hint: string }[] = [
  { action: "changes", label: "Changes", hint: "See and undo what the last reply changed" },
  { action: "review", label: "Review", hint: "Have a helper read the change, without editing" },
  { action: "test", label: "Test", hint: "Run this project's tests" },
  { action: "ship", label: "Ship", hint: "Commit and push, asking you first" },
];

/** The same words as the Tasks panel's Review button. */
export const REVIEW_ASK = "Review the change: start one helper with type review, then tell me what it found.";

/** `/changes`, `/diff`, `/review`, `/test`, `/ship` or `/commit` typed alone. */
export function chatActionOf(line: string): ChatAction | null {
  const m = /^\s*\/(changes|diff|review|test|ship|commit)\s*$/.exec(line);
  if (!m) return null;
  if (m[1] === "diff") return "changes";
  if (m[1] === "commit") return "ship";
  return m[1] as ChatAction;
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

/** A run's work. It gets a signal that aborts once no card shows the run;
 * work that can't stop ignores it and keeps its outcome for the next card. */
export type RunStart<T> = (signal: AbortSignal) => Promise<T>;

interface Entry {
  run: Run<unknown>;
  start: RunStart<unknown>;
  abort: AbortController;
  /** Cards that show this run now. */
  users: number;
}

const runs = new Map<string, Entry>();
const listeners = new Set<() => void>();

function notify() {
  for (const l of listeners) l();
}

function subscribe(l: () => void) {
  listeners.add(l);
  return () => listeners.delete(l);
}

function launch(key: string, start: RunStart<unknown>, users: number) {
  const entry: Entry = { run: { state: "running" }, start, abort: new AbortController(), users };
  runs.set(key, entry);
  notify();
  const { signal } = entry.abort;
  start(signal).then(
    (value) => settle(key, entry, { state: "done", value }),
    (err) => {
      if (!signal.aborted || err !== signal.reason) {
        settle(key, entry, { state: "failed", error: errorText(err) });
        return;
      }
      if (runs.get(key) !== entry) return;
      if (entry.users > 0) launch(key, start, entry.users);
      else runs.delete(key);
    },
  );
}

function settle(key: string, entry: Entry, run: Run<unknown>) {
  if (runs.get(key) !== entry) return;
  entry.run = run;
  notify();
}

function hold<T>(key: string, start: RunStart<T>) {
  const entry = runs.get(key);
  if (entry) entry.users += 1;
  else launch(key, start, 1);
  return () => {
    const now = runs.get(key);
    if (!now) return;
    now.users -= 1;
    if (now.users === 0 && now.run.state === "running") now.abort.abort();
  };
}

/** Starts a run again: a failed run for Retry, or a finished one for Run
 * again. A run that is still going is left alone. */
export function retryRun(key: string) {
  const entry = runs.get(key);
  if (entry && entry.run.state !== "running") launch(key, entry.start, entry.users);
}

/** A short prompt for the chat to fix tests that just failed. */
export function fixFailingTestsAsk(command: string, failed: string[], exit: number): string {
  const names = failed.length > 0 ? ` Failing: ${failed.join(", ")}.` : "";
  return `Fix the failing tests.${names} ${command} exited ${exit}.`;
}

/** A short prompt for the chat to fix a review's blockers. */
export function fixReviewBlockersAsk(findings: { severity: string; text: string }[]): string {
  const blockers = findings.filter((f) => f.severity === "high").map((f) => f.text);
  if (blockers.length === 0) return "Fix the review blockers.";
  return `Fix the review blockers. ${blockers.join(" ")}`;
}

const RUNNING: Run<never> = { state: "running" };

/** Starts `start` once per key and keeps its outcome, so a card that scrolls
 * out and back shows the same run instead of starting another. Once no card
 * shows a run that is still going, its signal aborts; a run that stops for
 * it is dropped and starts again when a card shows it. Pass a `start` that
 * keeps its identity (useCallback), or each render holds the run anew. */
export function useRunOnce<T>(key: string, start: RunStart<T>): Run<T> {
  useEffect(() => hold(key, start), [key, start]);
  return useSyncExternalStore(subscribe, () => (runs.get(key)?.run as Run<T> | undefined) ?? RUNNING);
}

export const NO_TEST_COMMAND = "This project has no test command I can find.";

export async function runTests(conversationId: string): Promise<CodeTestResult> {
  const plan = await codeTestPlan(null, conversationId, true);
  if (!plan.command) throw new Error(NO_TEST_COMMAND);
  return codeTestRun(plan.command, conversationId);
}

export const REVIEW_POLL_MS = 4000;
export const REVIEW_WAIT_MS = 20 * 60 * 1000;
export const REVIEW_TIMED_OUT = "No review came back in 20 minutes.";
export const REVIEW_STOPPED = "The chat stopped before a helper wrote the review.";
/** Polls in a row that fail before the wait gives up. */
export const REVIEW_FAILS_IN_A_ROW = 3;
/** Polls in a row with nothing running before the wait gives up: after the
 * review's turn was seen running, and when it never was. */
export const REVIEW_IDLE_AFTER_TURN = 2;
export const REVIEW_IDLE_NEVER_STARTED = 15;

function sleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal.aborted) return reject(signal.reason);
    const done = () => {
      clearTimeout(timer);
      signal.removeEventListener("abort", stop);
      resolve();
    };
    const stop = () => {
      clearTimeout(timer);
      reject(signal.reason);
    };
    const timer = setTimeout(done, ms);
    signal.addEventListener("abort", stop, { once: true });
  });
}

/** Resolves at once when the page shows, else when it shows again. */
function whenShown(signal: AbortSignal): Promise<void> {
  if (typeof document === "undefined" || document.visibilityState !== "hidden") return Promise.resolve();
  return new Promise((resolve, reject) => {
    const shown = () => {
      if (document.visibilityState === "hidden") return;
      document.removeEventListener("visibilitychange", shown);
      signal.removeEventListener("abort", stop);
      resolve();
    };
    const stop = () => {
      document.removeEventListener("visibilitychange", shown);
      reject(signal.reason);
    };
    document.addEventListener("visibilitychange", shown);
    signal.addEventListener("abort", stop, { once: true });
  });
}

/** Waits for a review written after `since`. It polls only while the page
 * shows and stops when `signal` aborts. A review error the first poll saw is
 * the last review's, so it doesn't end the wait; a new one, or a poll that
 * fails, ends it only after REVIEW_FAILS_IN_A_ROW in a row. */
export async function awaitReview(conversationId: string, since: number, signal: AbortSignal): Promise<Review> {
  const end = Date.now() + REVIEW_WAIT_MS;
  let stale: string | undefined;
  let first = true;
  let fails = 0;
  let lastError = "";
  let seenTurn = false;
  let idle = 0;
  for (;;) {
    await whenShown(signal);
    let queue: Queue | null = null;
    try {
      queue = await getQueue(conversationId);
    } catch (err) {
      lastError = errorText(err);
    }
    signal.throwIfAborted();
    if (queue?.review && queue.review.atMs >= since) return queue.review;
    if (queue && first) stale = queue.reviewError;
    if (queue) first = false;
    const error = !queue ? lastError : queue.reviewError && queue.reviewError !== stale ? queue.reviewError : "";
    if (error) {
      lastError = error;
      fails += 1;
      if (fails >= REVIEW_FAILS_IN_A_ROW) throw new Error(lastError);
    } else {
      fails = 0;
    }
    if (queue) {
      const running = !!queue.working || queue.tasks.some((t) => t.live);
      seenTurn ||= running;
      idle = running ? 0 : idle + 1;
      if (idle >= (seenTurn ? REVIEW_IDLE_AFTER_TURN : REVIEW_IDLE_NEVER_STARTED)) throw new Error(REVIEW_STOPPED);
    }
    if (Date.now() >= end) throw new Error(REVIEW_TIMED_OUT);
    await sleep(REVIEW_POLL_MS, signal);
  }
}
