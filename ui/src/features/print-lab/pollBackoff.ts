/** The longest a printer that doesn't answer waits for its next check. */
export const MAX_POLL_MS = 60_000;

/** How long to wait before the next check, after `failures` in a row without an
 * answer. Each one doubles the wait. */
export function nextPollMs(everyMs: number, failures: number): number {
  return Math.min(everyMs * 2 ** failures, MAX_POLL_MS);
}
