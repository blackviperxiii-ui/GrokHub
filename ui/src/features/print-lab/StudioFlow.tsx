import { useEffect, useState } from "react";
import { copyText } from "../clipboard/copyText";
import { FLOW_STEPS, type Flow } from "./flowSteps";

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
function Stopped({ reason, onRetry, onDismiss }: { reason: string; onRetry: () => void; onDismiss: () => void }) {
  const [copied, setCopied] = useState<Copied>("no");
  useEffect(() => {
    if (copied === "no") return;
    const timer = setTimeout(() => setCopied("no"), 2000);
    return () => clearTimeout(timer);
  }, [copied]);
  const long = reason.length > LONG;
  return (
    <>
      <div className="studio-flow-row">
        <p role="alert">Stopped before the print. {long ? headline(reason) : reason}</p>
        <div className="studio-flow-actions">
          <button type="button" onClick={onRetry}>Retry</button>
          <button type="button" className="quiet studio-flow-copy"
            onClick={() => void copyText(reason).then((ok) => setCopied(ok ? "yes" : "failed"))}>
            {COPY_LABEL[copied]}
          </button>
          <button type="button" className="quiet" onClick={onDismiss}>Dismiss</button>
          <span className="sr-only" role="status">{COPY_SAID[copied]}</span>
        </div>
      </div>
      {long && (
        <details className="studio-flow-more">
          <summary>Full error</summary>
          {/* Long enough to scroll, so the keyboard has to reach it. */}
          <pre tabIndex={0} aria-label="Full error text">{reason}</pre>
        </details>
      )}
    </>
  );
}

/** Where the one-click run is, whichever pane is open. */
export function StudioFlow({ flow, percent, onCancel, onReview, onRetry, onDismiss }: {
  flow: Flow;
  /** How far the slice is. */
  percent: number | null;
  onCancel: () => void;
  onReview: () => void;
  /** Starts the whole run again. */
  onRetry: () => void;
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
      {flow.kind === "running" && (
        <div className="studio-flow-row">
          <p role="status">{FLOW_STEPS[at].label}</p>
          {flow.step === "slice" && percent !== null && <span className="studio-flow-percent">{Math.round(percent)}%</span>}
          <button type="button" className="quiet" onClick={onCancel}>Cancel</button>
        </div>
      )}
      {flow.kind === "ready" && (
        <div className="studio-flow-row">
          <p role="status">The print is ready to review. The printer waits for your OK.</p>
          <button type="button" onClick={onReview}>Review and confirm</button>
        </div>
      )}
      {flow.kind === "stopped" && <Stopped key={flow.id} reason={flow.reason} onRetry={onRetry} onDismiss={onDismiss} />}
    </section>
  );
}
