import { useEffect, useRef, useState } from "react";
import { copyText } from "../clipboard/copyText";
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

/** A reason longer than this folds away under its first line. */
const LONG = 180;

/** The first line of a long reason, cut at a word when that line is long too. */
export function headline(reason: string): string {
  const first = reason.split("\n").map((line) => line.trim()).find((line) => line !== "") ?? "";
  if (first.length <= LONG) return first;
  const cut = first.slice(0, LONG);
  const space = cut.lastIndexOf(" ");
  return `${cut.slice(0, space > LONG / 2 ? space : LONG).trimEnd()}…`;
}

type Copied = "no" | "yes" | "failed";

const COPY_LABEL: Record<Copied, string> = { no: "Copy error", yes: "Copied", failed: "Couldn't copy" };
const COPY_SAID: Record<Copied, string> = { no: "", yes: "Error copied.", failed: "Couldn't copy the error." };

/** Why the run stopped, in full, with a way to start it again. */
function Stopped({ flow, onRetry, onDismiss }: {
  flow: Extract<Flow, { kind: "stopped" }>;
  onRetry: () => void;
  onDismiss: () => void;
}) {
  const { reason, details, repairNote } = flow;
  const [copied, setCopied] = useState<Copied>("no");
  useEffect(() => {
    if (copied === "no") return;
    const timer = setTimeout(() => setCopied("no"), 2000);
    return () => clearTimeout(timer);
  }, [copied]);
  const long = reason.length > LONG;
  // Everything there is to read or paste into a report: the reason, then what the slicer printed.
  const all = details ? `${reason}\n\n${details}` : reason;
  return (
    <>
      <div className="studio-flow-row">
        <p role="alert">Stopped before the print. {long ? headline(reason) : reason}</p>
        <div className="studio-flow-actions">
          <button type="button" onClick={onRetry}>Retry</button>
          <button type="button" className="quiet studio-flow-copy"
            onClick={() => void copyText(all).then((ok) => setCopied(ok ? "yes" : "failed"))}>
            {COPY_LABEL[copied]}
          </button>
          <button type="button" className="quiet" onClick={onDismiss}>Dismiss</button>
          <span className="sr-only" role="status">{COPY_SAID[copied]}</span>
        </div>
      </div>
      {repairNote && <p className="studio-flow-note">{repairNote}</p>}
      {long && (
        <details className="studio-flow-more">
          <summary>Full error</summary>
          {/* Long enough to scroll, so the keyboard has to reach it. */}
          <pre tabIndex={0} aria-label="Full error text">{all}</pre>
        </details>
      )}
      {/* One fold at most, so the strip keeps the main button in the window. */}
      {details && !long && <SlicerErrorDetails details={details} />}
    </>
  );
}

/** Where the one-click run is, whichever pane is open. */
export function StudioFlow({ flow, percent, onCancel, onReview, onRetry, onDismiss }: {
  flow: Flow;
  /** How far the slice is. */
  percent: number | null;
  onCancel: () => void;
  onReview?: () => void;
  /** Starts the whole run again. */
  onRetry: () => void;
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
        return <Stopped key={flow.id} flow={flow} onRetry={onRetry} onDismiss={onDismiss} />;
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
