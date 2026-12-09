import { useEffect, useEffectEvent } from "react";
import { startPoll } from "./startPoll";

export type UsePollOptions = {
  /** Milliseconds between ticks while visible. */
  intervalMs: number;
  /** When false, no timer. Default true. */
  enabled?: boolean;
};

/**
 * Shared poll timer. Ticks on `intervalMs` while the window is visible, pauses
 * when hidden or tray-minimized, flushes once on resume, and clears on unmount.
 */
export function usePoll(tick: () => void, { intervalMs, enabled = true }: UsePollOptions): void {
  const onTick = useEffectEvent(tick);

  useEffect(() => {
    if (!enabled) return;
    return startPoll(() => onTick(), { intervalMs });
  }, [intervalMs, enabled]);
}
