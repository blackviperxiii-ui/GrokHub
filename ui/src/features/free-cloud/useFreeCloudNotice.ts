import { useEffect, useRef } from "react";
import { PRODUCT_NAME } from "../../brand";
import { PROVIDERS_CHANGED } from "../openrouter/providersChanged";
import { startPoll } from "../poll/startPoll";
import { askFreeCloud, type FreeCloudAsk } from "./api";

export const FREE_CLOUD_QUESTION =
  `${PRODUCT_NAME} can use free cloud models to reduce costs when local models aren't the best fit. Use free cloud models?`;

/** How often the window looks while OpenRouter isn't connected. */
const LOOK_MS = 60_000;

/** Calls `onAsk` once per person, when OpenRouter is connected. The shell
 * remembers that it asked, so the question never comes back. */
export function useFreeCloudNotice(enabled: boolean, onAsk: () => void): void {
  // The shell says "now" once, so an effect that restarts while it asks takes
  // over the same answer.
  const asking = useRef<Promise<FreeCloudAsk> | null>(null);
  useEffect(() => {
    if (!enabled) return;
    let done = false;
    let stopPoll = () => {};
    const stop = () => {
      done = true;
      stopPoll();
      window.removeEventListener(PROVIDERS_CHANGED, look);
    };
    function look() {
      const answered = (asking.current ??= askFreeCloud());
      answered.then(
        (answer) => {
          if (done) return;
          if (answer === "later") {
            asking.current = null;
            return;
          }
          asking.current = Promise.resolve("never");
          stop();
          if (answer === "now") onAsk();
        },
        () => {
          asking.current = null; // The next look tries again.
        },
      );
    }
    look();
    stopPoll = startPoll(look, { intervalMs: LOOK_MS });
    window.addEventListener(PROVIDERS_CHANGED, look);
    return stop;
  }, [enabled, onAsk]);
}
