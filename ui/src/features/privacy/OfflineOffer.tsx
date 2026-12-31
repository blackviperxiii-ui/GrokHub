import { useEffect, useRef } from "react";
import type { LibraryStatus } from "../../api";
import { errorText } from "../../errorText";
import "./OfflineOffer.css";

export const OFFLINE_OFFER_QUESTION = "Get the recommended local model first, then go offline?";
export const OFFLINE_CANCELLED_MESSAGE = "Download cancelled. Offline only stayed off.";
export const OFFLINE_STILL_NOT_READY =
  "No local model is ready yet — check that Local AI is turned on and its runtime is installed.";
export const OFFLINE_NO_LINEUP =
  "No recommended local model is ready on this PC yet — check Local AI settings to pick a model or install its runtime.";

export type OfflineOfferPhase =
  | { kind: "idle" }
  | { kind: "asking" }
  | { kind: "checking" }
  | {
      kind: "downloading";
      pct: number;
      line: string;
      queued: number;
      canceling: boolean;
    }
  | { kind: "notReady"; reason: string }
  | { kind: "error"; message: string };

const STOP_MESSAGE_RE = /\b(cancelled|canceled|paused|failed|didn't download|not safe)\b/i;

/** Pull a plain error message for the requested lineup ids (or the queue stop line). */
export function statusErrorFor(ids: readonly string[], status: LibraryStatus): string | null {
  for (const id of ids) {
    const err = status.errors[id];
    if (err) return errorText(err.message || err.detail);
  }
  const anyErr = Object.values(status.errors)[0];
  if (anyErr) return errorText(anyErr.message || anyErr.detail);
  if (status.message && STOP_MESSAGE_RE.test(status.message)) {
    return status.message;
  }
  return null;
}

export interface OfflineOfferProps {
  phase: OfflineOfferPhase;
  onAccept: () => void;
  onDecline: () => void;
  onCancelDownload: () => void;
  onOpenLocalAi?: () => void;
}

/** Inline offer, download progress, and outcome rows under the Offline only switch. */
export function OfflineOffer({
  phase,
  onAccept,
  onDecline,
  onCancelDownload,
  onOpenLocalAi,
}: OfflineOfferProps) {
  const prevKindRef = useRef<OfflineOfferPhase["kind"]>("idle");
  const statusLineRef = useRef<HTMLParagraphElement>(null);

  useEffect(() => {
    const prev = prevKindRef.current;
    prevKindRef.current = phase.kind;
    if (phase.kind === prev) return;
    if (
      phase.kind === "checking" ||
      phase.kind === "downloading" ||
      phase.kind === "notReady" ||
      phase.kind === "error"
    ) {
      statusLineRef.current?.focus();
    }
  }, [phase.kind]);

  if (phase.kind === "idle") return null;

  if (phase.kind === "asking") {
    return (
      <div className="offline-offer" role="group" aria-label="Local model offer">
        <div className="offline-offer-row">
          <p className="offline-offer-question">{OFFLINE_OFFER_QUESTION}</p>
          <div className="offline-offer-actions">
            <button type="button" className="primary" onClick={onAccept}>
              Yes
            </button>
            <button type="button" className="quiet" onClick={onDecline}>
              No
            </button>
          </div>
        </div>
        {onOpenLocalAi && (
          <div className="offline-offer-foot">
            <button type="button" className="link offline-offer-link" onClick={onOpenLocalAi}>
              Set up Local AI
            </button>
          </div>
        )}
      </div>
    );
  }

  if (phase.kind === "checking") {
    return (
      <div className="offline-offer">
        <p ref={statusLineRef} tabIndex={-1} className="note offline-offer-line" role="status">
          Checking which local model fits this PC…
        </p>
      </div>
    );
  }

  if (phase.kind === "downloading") {
    const pct = Math.max(0, Math.min(100, Math.floor(phase.pct)));
    return (
      <div className="offline-offer">
        <div className="offline-offer-progress-head">
          <p ref={statusLineRef} tabIndex={-1} className="note offline-offer-line" role="status">
            {phase.line} ({pct}%)
          </p>
          <button
            type="button"
            className="quiet"
            disabled={phase.canceling}
            onClick={onCancelDownload}
          >
            {phase.canceling ? "Cancelling…" : "Cancel download"}
          </button>
        </div>
        <progress
          className="offline-offer-progress-bar"
          max={100}
          value={pct}
          aria-label="Recommended local model download"
        />
        {phase.queued > 0 && (
          <p className="note">
            {phase.queued === 1
              ? "1 more model queued after this one."
              : `${phase.queued} more models queued after this one.`}
          </p>
        )}
      </div>
    );
  }

  if (phase.kind === "notReady") {
    return (
      <div className="offline-offer">
        <p ref={statusLineRef} tabIndex={-1} className="note offline-offer-line" role="status">
          {phase.reason}
        </p>
        {onOpenLocalAi && (
          <div className="offline-offer-foot">
            <button type="button" className="link offline-offer-link" onClick={onOpenLocalAi}>
              Set up Local AI
            </button>
          </div>
        )}
      </div>
    );
  }

  return (
    <div className="offline-offer offline-offer--error">
      <p
        ref={statusLineRef}
        tabIndex={-1}
        className="note offline-offer-line offline-offer-error-text"
        role="status"
      >
        {phase.message}
      </p>
      {onOpenLocalAi && (
        <div className="offline-offer-foot">
          <button type="button" className="link offline-offer-link" onClick={onOpenLocalAi}>
            Set up Local AI
          </button>
        </div>
      )}
    </div>
  );
}
