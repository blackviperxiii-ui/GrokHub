import { useEffect, useRef } from "react";
import { askLowFilament, type LowFilamentAsk } from "./lowFilamentApi";

export const LOW_FILAMENT_QUESTION =
  "Print Lab can warn before a print when a mapped spool looks short for the slice. Turn on low-filament heads-ups?";

/** Asks once while Print Lab is available, until Yes or No is answered. */
export function useLowFilamentNotice(enabled: boolean, onAsk: () => void): void {
  const asking = useRef<Promise<LowFilamentAsk> | null>(null);
  useEffect(() => {
    if (!enabled) return;
    let done = false;
    const answered = (asking.current ??= askLowFilament());
    answered.then(
      (answer) => {
        if (done) return;
        asking.current = Promise.resolve("never");
        if (answer === "now") onAsk();
      },
      () => {
        asking.current = null;
      },
    );
    return () => {
      done = true;
    };
  }, [enabled, onAsk]);
}
