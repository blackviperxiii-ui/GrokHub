import { useEffect, useRef, useState } from "react";
import { FLOW_STEPS, type Flow } from "./flowSteps";

/** Expandable raw slicer CLI output with a Copy button. */
export function SlicerErrorDetails({ details }: { details: string }) {
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  useEffect(() => () => clearTimeout(timer.current), []);

  function handleCopy() {
    void navigator.clipboard?.writeText(details).then(
      () => {
        setCopied(true);
        clearTimeout(timer.current);
        timer.current = setTimeout(() => setCopied(false), 1800);
      },
      () => undefined,
    );
  }

  return (
    <details className="studio-flow-details">
      <summary>Details</summary>
      <div className="studio-flow-details-body">
        <div className="studio-flow-details-head">
          <span>Raw slicer output</span>
          <button type="button" className="quiet" onClick={handleCopy}>
            {copied ? "Copied" : "Copy"}
          </button>
        </div>
        <pre role="region" aria-label="Raw slicer output" tabIndex={0}>
          <code>{details}</code>
        </pre>
      </div>
    </details>
  );
}

/** Where the one-click run is, whichever pane is open. */
export function StudioFlow({ flow, percent, onCancel, onReview, onDismiss }: {
  flow: Flow;
  /** How far the slice is. */
  percent: number | null;
  onCancel: () => void;
  onReview?: () => void;
  onDismiss: () => void;
}) {
  const at = flow.kind === "running" ? FLOW_STEPS.findIndex((s) => s.id === flow.step) : FLOW_STEPS.length;

  function renderBody() {
    switch (flow.kind) {
      case "running":
        return (
          <>
            <div className="studio-flow-row">
              <p role="status">{FLOW_STEPS[at].label}</p>
              {flow.step === "slice" && percent !== null && (
                <span className="studio-flow-percent">{Math.round(percent)}%</span>
              )}
              <button type="button" className="quiet" onClick={onCancel}>Cancel</button>
            </div>
            {flow.repairNote && <p className="studio-flow-note">{flow.repairNote}</p>}
          </>
        );
      case "ready":
        if (!onReview && flow.repairNote) {
          return (
            <div className="studio-flow-row">
              <p role="status">{flow.repairNote}</p>
              <button type="button" className="quiet" onClick={onDismiss}>Dismiss</button>
            </div>
          );
        }
        return (
          <>
            <div className="studio-flow-row">
              <p role="status">The print is ready to review. The printer waits for your OK.</p>
              {onReview ? (
                <button type="button" onClick={onReview}>Review and confirm</button>
              ) : (
                <button type="button" className="quiet" onClick={onDismiss}>Dismiss</button>
              )}
            </div>
            {flow.repairNote && <p className="studio-flow-note">{flow.repairNote}</p>}
          </>
        );
      case "stopped":
        return (
          <>
            <div className="studio-flow-row">
              <p role="alert">Stopped before the print. {flow.reason}</p>
              <button type="button" className="quiet" onClick={onDismiss}>Dismiss</button>
            </div>
            {flow.repairNote && <p className="studio-flow-note">{flow.repairNote}</p>}
            {flow.details && <SlicerErrorDetails details={flow.details} />}
          </>
        );
      default: {
        const _exhaustive: never = flow;
        return _exhaustive;
      }
    }
  }

  return (
    <section className="studio-flow" aria-label="Prepare to print" data-kind={flow.kind}>
      {(flow.kind === "running" || (flow.kind === "ready" && Boolean(onReview))) && (
        <ol aria-label="Steps">
          {FLOW_STEPS.map(({ id, label }, i) => (
            <li
              key={id}
              data-state={i < at ? "done" : i === at ? "now" : "next"}
              aria-current={i === at ? "step" : undefined}
            >
              <span className="sr-only">{label.replace("…", "")}{i < at ? ", done" : ""}</span>
            </li>
          ))}
        </ol>
      )}
      {renderBody()}
    </section>
  );
}
