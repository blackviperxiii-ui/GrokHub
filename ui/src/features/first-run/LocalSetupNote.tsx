import { useEffect } from "react";
import "./FirstRun.css";
import { READY, STOPPED, WORKING } from "./localSetup";
import type { SetupPhase } from "./useLocalSetup";

/** A "ready" note leaves on its own after this. */
export const READY_MS = 15 * 1000;

/** The one progress line for the helper that gets ready on this PC. */
export function LocalSetupNote({
  phase,
  onStop,
  onResume,
  onClose,
}: {
  phase: SetupPhase;
  onStop: () => void;
  onResume: () => void;
  onClose: () => void;
}) {
  useEffect(() => {
    if (phase.kind !== "ready") return;
    const timer = window.setTimeout(onClose, READY_MS);
    return () => window.clearTimeout(timer);
  }, [phase.kind, onClose]);

  if (phase.kind === "idle") return null;
  return (
    <div className="card local-setup-note" role="status" aria-live="polite">
      {phase.kind === "working" && (
        <>
          <strong>{WORKING}</strong>
          <progress
            aria-label={WORKING}
            max={100}
            {...(phase.pct === null ? {} : { value: phase.pct })}
          />
          <span className="note">
            {phase.pct === null ? "Starting…" : `${phase.pct}%`} You can keep
            using the app while this runs.
          </span>
          <div className="local-setup-buttons">
            <button type="button" className="chip" onClick={onStop}>
              Stop
            </button>
          </div>
        </>
      )}
      {phase.kind === "ready" && (
        <>
          <strong>{READY}</strong>
          <div className="local-setup-buttons">
            <button type="button" className="chip" onClick={onClose}>
              OK
            </button>
          </div>
        </>
      )}
      {phase.kind === "stopped" && (
        <>
          <strong>{STOPPED}</strong>
          <div className="local-setup-buttons">
            <button type="button" onClick={onResume}>
              Continue
            </button>
            <button type="button" className="chip" onClick={onClose}>
              Not now
            </button>
          </div>
        </>
      )}
      {phase.kind === "trouble" && (
        <>
          <strong>{phase.line}</strong>
          <div className="local-setup-buttons">
            {phase.canRetry && (
              <button type="button" onClick={onResume}>
                Try again
              </button>
            )}
            <button type="button" className="chip" onClick={onClose}>
              Not now
            </button>
          </div>
        </>
      )}
    </div>
  );
}
