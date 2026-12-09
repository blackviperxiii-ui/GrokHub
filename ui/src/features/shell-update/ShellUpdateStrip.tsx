import {
  DOWNLOADING,
  progressCaption,
  RESTART,
  RETRY,
  stripVisible,
  type ShellUpdatePhase,
} from "./phase";

/**
 * Quiet app-update row above the composer. Never shows Stop and never
 * disables chat — download runs in the background until Restart.
 */
export function ShellUpdateStrip({
  phase,
  onRestart,
  onRetry,
  restarting = false,
}: {
  phase: ShellUpdatePhase;
  onRestart: () => void;
  onRetry: () => void;
  restarting?: boolean;
}) {
  if (!stripVisible(phase)) return null;

  if (phase.kind === "downloading") {
    const caption = progressCaption(phase.pct);
    return (
      <section className="helper-strip" aria-label="App update" role="status">
        <ul>
          <li className="helper-strip-row">
            <span className="helper-strip-title">{DOWNLOADING}</span>
            {caption && <span className="helper-strip-progress">{caption}</span>}
          </li>
        </ul>
      </section>
    );
  }

  if (phase.kind === "ready") {
    return (
      <section className="helper-strip" aria-label="App update" role="status">
        <ul>
          <li className="helper-strip-row">
            <span className="helper-strip-title">{phase.version} is ready</span>
            <button type="button" onClick={onRestart} disabled={restarting}>
              {restarting ? "Restarting…" : RESTART}
            </button>
          </li>
        </ul>
      </section>
    );
  }

  if (phase.kind !== "failed") return null;

  return (
    <section className="helper-strip" aria-label="App update" role="status">
      <ul>
        <li className="helper-strip-row">
          <span className="helper-strip-title">{phase.note}</span>
          <button type="button" onClick={onRetry}>
            {RETRY}
          </button>
        </li>
      </ul>
    </section>
  );
}
