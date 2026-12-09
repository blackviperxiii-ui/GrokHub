import { errorText } from "../../errorText";
import { useCallback, useEffect, useState } from "react";
import {
  getShellUpdatePhase,
  installShellUpdate,
  onShellUpdateProgress,
  restartShellUpdate,
} from "../../api";
import type { ShellUpdatePhase } from "./phase";

/** App-level shell update phase for the chat strip. Never sets chat busy. */
export function useShellUpdate(enabled: boolean) {
  const [phase, setPhase] = useState<ShellUpdatePhase>({ kind: "idle" });
  const [restarting, setRestarting] = useState(false);

  useEffect(() => {
    if (!enabled) return;
    let dropped = false;
    getShellUpdatePhase().then(
      (next) => {
        if (!dropped) setPhase(next);
      },
      () => {},
    );
    const off = onShellUpdateProgress((next) => {
      if (!dropped) setPhase(next);
    });
    return () => {
      dropped = true;
      void off.then((stop) => stop());
    };
  }, [enabled]);

  const restart = useCallback(() => {
    setRestarting(true);
    restartShellUpdate().then(
      () => {},
      (err) => {
        setRestarting(false);
        setPhase({
          kind: "failed",
          note: errorText(err),
        });
      },
    );
  }, []);

  const retry = useCallback(() => {
    setPhase({ kind: "downloading", version: "", pct: null });
    installShellUpdate().then(
      () => {},
      (err) => {
        setPhase({ kind: "failed", note: errorText(err) });
      },
    );
  }, []);

  return { phase, restarting, restart, retry };
}
