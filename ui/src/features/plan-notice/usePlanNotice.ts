import { useEffect } from "react";
import { startPoll } from "../poll/startPoll";
import { planNudge, type PlanNudge } from "./api";

/** How often the window looks for a nudge until one arrives. */
const LOOK_MS = 60_000;

/** Hands the plan nudge to `onNudge` once, then stops looking for good: a
 * notice you dismissed or answered never comes back while the app is open.
 * The shell itself waits 30 days between nudges. */
export function usePlanNotice(enabled: boolean, onNudge: (nudge: PlanNudge) => void): void {
  useEffect(() => {
    if (!enabled) return;
    let done = false;
    let stop = () => {};
    const look = () => {
      planNudge().then(
        (nudge) => {
          if (done || !nudge) return;
          done = true;
          stop();
          onNudge(nudge);
        },
        () => {}, // The next look tries again.
      );
    };
    look();
    stop = startPoll(look, { intervalMs: LOOK_MS });
    return () => {
      done = true;
      stop();
    };
  }, [enabled, onNudge]);
}
