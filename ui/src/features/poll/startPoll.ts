/** True when the document is shown (not hidden or tray-minimized). */
export function documentIsVisible(): boolean {
  if (typeof document === "undefined") return true;
  return document.visibilityState !== "hidden";
}

export type StartPollOptions = {
  /** Milliseconds between ticks while visible. */
  intervalMs: number;
};

/**
 * Runs `tick` every `intervalMs` while the document is visible. Clears the
 * timer when hidden or minimized to the tray. On becoming visible again,
 * flushes one tick immediately, then waits a full interval for the next.
 * The first start does not flush: the first tick is after `intervalMs`, or
 * on becoming visible when it started hidden.
 * Returns a stop function that clears the timer and drops the listener.
 */
export function startPoll(tick: () => void, { intervalMs }: StartPollOptions): () => void {
  let timer: number | undefined;
  let pausedByHide = !documentIsVisible();
  let stopped = false;

  function clear() {
    if (timer !== undefined) {
      window.clearInterval(timer);
      timer = undefined;
    }
  }

  function arm() {
    clear();
    // The tick before this may have stopped the poll.
    if (stopped || !documentIsVisible()) return;
    timer = window.setInterval(() => {
      if (!documentIsVisible()) {
        pausedByHide = true;
        clear();
        return;
      }
      tick();
    }, intervalMs);
  }

  function onVisibility() {
    if (documentIsVisible()) {
      if (pausedByHide) {
        pausedByHide = false;
        tick();
      }
      arm();
      return;
    }
    pausedByHide = true;
    clear();
  }

  arm();
  document.addEventListener("visibilitychange", onVisibility);
  return () => {
    stopped = true;
    document.removeEventListener("visibilitychange", onVisibility);
    clear();
  };
}
