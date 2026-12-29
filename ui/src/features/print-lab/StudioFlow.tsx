import { FLOW_STEPS, type Flow } from "./studioFlow";

/** Where the one-click run is, whichever pane is open. */
export function StudioFlow({ flow, percent, onCancel, onReview, onDismiss }: {
  flow: Flow;
  /** How far the slice is. */
  percent: number | null;
  onCancel: () => void;
  onReview: () => void;
  onDismiss: () => void;
}) {
  const at = flow.kind === "running" ? FLOW_STEPS.findIndex((s) => s.id === flow.step) : FLOW_STEPS.length;
  return (
    <section className="studio-flow" aria-label="Prepare to print" data-kind={flow.kind}>
      {flow.kind !== "stopped" && (
        <ol aria-label="Steps">
          {FLOW_STEPS.map(({ id, label }, i) => (
            <li key={id} data-state={i < at ? "done" : i === at ? "now" : "next"} aria-current={i === at ? "step" : undefined}>
              <span className="sr-only">{label.replace("…", "")}{i < at ? ", done" : ""}</span>
            </li>
          ))}
        </ol>
      )}
      <div className="studio-flow-row">
        {flow.kind === "running" && (
          <>
            <p role="status">{FLOW_STEPS[at].label}</p>
            {flow.step === "slice" && percent !== null && <span className="studio-flow-percent">{Math.round(percent)}%</span>}
            <button type="button" className="quiet" onClick={onCancel}>Cancel</button>
          </>
        )}
        {flow.kind === "ready" && (
          <>
            <p role="status">The print is ready to review. The printer waits for your OK.</p>
            <button type="button" onClick={onReview}>Review and confirm</button>
          </>
        )}
        {flow.kind === "stopped" && (
          <>
            <p role="alert">Stopped before the print. {flow.reason}</p>
            <button type="button" className="quiet" onClick={onDismiss}>Dismiss</button>
          </>
        )}
      </div>
    </section>
  );
}
