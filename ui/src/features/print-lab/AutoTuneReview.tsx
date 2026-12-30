import { useId, useState, type KeyboardEvent } from "react";
import { Check, ChevronDown, ChevronUp, Pin, RotateCcw, ShieldAlert, X } from "lucide-react";
import type {
  AiReviewDropped,
  AiReviewProposal,
  ConfidenceLevel,
  ProposalDecision,
  ReviewModelSource,
  SafetyFinding,
  SettingState,
  SettingValue,
} from "./sessionApi";
import type { AiReviewPhase } from "./useSlicerSession";

/** Display helper for numeric or string confidence (supports legacy ledger floats). */
export function confidenceLabel(confidence: ConfidenceLevel | number): "High" | "Medium" | "Low" {
  if (typeof confidence === "string") {
    if (confidence === "high") return "High";
    if (confidence === "medium") return "Medium";
    return "Low";
  }
  if (confidence >= 0.8) return "High";
  if (confidence >= 0.5) return "Medium";
  return "Low";
}

export function formatReviewValue(value: SettingValue | null | undefined, unit?: string): string {
  if (value === null || value === undefined) return "default";
  if (typeof value === "boolean") return value ? "on" : "off";
  if (Array.isArray(value)) {
    return value.map((c) => `filament ${c.filament} from ${c.z} mm`).join(", ") || "none";
  }
  const text = String(value);
  return unit && unit.trim() ? `${text} ${unit.trim()}` : text;
}

function sourceBadgeText(modelSource?: ReviewModelSource): string | null {
  if (modelSource === "local") return "Local AI review";
  if (modelSource === "online") return "Online AI review";
  return null;
}

function isTypingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName.toLowerCase();
  return tag === "input" || tag === "textarea" || tag === "select" || target.isContentEditable;
}

export interface AutoTuneReviewDecisionPayload {
  reviewId: string;
  acceptedKeys: string[];
  rejectedKeys: string[];
  pinKeys: string[];
  unpinKeys: string[];
}

export interface AutoTuneReviewProps {
  phase: AiReviewPhase;
  reviewId?: string;
  modelSource?: ReviewModelSource;
  proposals: AiReviewProposal[];
  dropped?: AiReviewDropped[];
  adjusted?: string[];
  blockingWarnings?: SafetyFinding[];
  settings?: SettingState[];
  note?: string | null;
  /** `"slice"` in the one-click flow, `"apply"` for Auto-Tune only. */
  mode?: "apply" | "slice";
  /** True when the user can undo the last applied review batch. */
  canUndo?: boolean;
  /** Number of changes applied in the last batch. */
  appliedCount?: number;
  /** Override the heading label (e.g., when reusing for print-in-place fixes). */
  heading?: string;
  defaultCollapsed?: boolean;
  onSkip?: () => void;
  onSliceBaseline?: () => void;
  onApply?: (payload: AutoTuneReviewDecisionPayload) => void;
  onUndo?: () => void;
  onRevertOne?: (key: string) => void;
  onPin?: (key: string, value: SettingValue, reviewId?: string) => void;
  onUnpin?: (key: string) => void;
}

/** Single inline collapsible pre-slice review used for AI review proposals and
 * print-in-place fix suggestions. Rows start undecided and never mutate
 * settings until accepted and applied. No confirmation popups. */
export function AutoTuneReview({
  phase,
  reviewId = "review",
  modelSource,
  proposals,
  dropped = [],
  adjusted = [],
  blockingWarnings = [],
  settings = [],
  note = null,
  mode = "apply",
  canUndo = false,
  appliedCount = 0,
  heading = "AI review",
  defaultCollapsed = false,
  onSkip,
  onSliceBaseline,
  onApply,
  onUndo,
  onRevertOne,
  onPin,
  onUnpin,
}: AutoTuneReviewProps) {
  const regionId = useId();
  const [collapsed, setCollapsed] = useState(defaultCollapsed);
  const [decisionState, setDecisionState] = useState<{
    forId: string;
    map: Record<string, ProposalDecision>;
  }>({ forId: reviewId, map: {} });
  const [pinState, setPinState] = useState<{
    forId: string;
    pinned: Set<string>;
    unpinned: Set<string>;
  }>({ forId: reviewId, pinned: new Set(), unpinned: new Set() });

  if (phase === "idle") return null;

  const decisions = decisionState.forId === reviewId ? decisionState.map : {};
  const localPinned = pinState.forId === reviewId ? pinState.pinned : new Set<string>();
  const localUnpinned = pinState.forId === reviewId ? pinState.unpinned : new Set<string>();

  const sessionPinned = new Set(settings.filter((s) => s.pinned).map((s) => s.key));
  const isPinned = (key: string) =>
    localPinned.has(key) || (sessionPinned.has(key) && !localUnpinned.has(key));

  const setDecision = (key: string, value: ProposalDecision) => {
    setDecisionState((cur) => {
      const base = cur.forId === reviewId ? cur.map : {};
      return { forId: reviewId, map: { ...base, [key]: value } };
    });
  };

  const togglePin = (proposal: AiReviewProposal) => {
    const currentlyPinned = isPinned(proposal.key);
    if (currentlyPinned) {
      setPinState((cur) => {
        const pinned = new Set(cur.forId === reviewId ? cur.pinned : []);
        const unpinned = new Set(cur.forId === reviewId ? cur.unpinned : []);
        pinned.delete(proposal.key);
        unpinned.add(proposal.key);
        return { forId: reviewId, pinned, unpinned };
      });
      if (phase === "applied") onUnpin?.(proposal.key);
    } else {
      setPinState((cur) => {
        const pinned = new Set(cur.forId === reviewId ? cur.pinned : []);
        const unpinned = new Set(cur.forId === reviewId ? cur.unpinned : []);
        pinned.add(proposal.key);
        unpinned.delete(proposal.key);
        return { forId: reviewId, pinned, unpinned };
      });
      if (phase === "applied") {
        const val = decisions[proposal.key] === "accepted" ? proposal.value : (proposal.from ?? proposal.value);
        onPin?.(proposal.key, val, reviewId);
      }
    }
  };

  const acceptAll = () => {
    const next: Record<string, ProposalDecision> = {};
    for (const p of proposals) next[p.key] = "accepted";
    setDecisionState({ forId: reviewId, map: next });
  };

  const rejectAll = () => {
    const next: Record<string, ProposalDecision> = {};
    for (const p of proposals) next[p.key] = "rejected";
    setDecisionState({ forId: reviewId, map: next });
  };

  const acceptedKeys = proposals.filter((p) => decisions[p.key] === "accepted").map((p) => p.key);
  const rejectedKeys = proposals.filter((p) => decisions[p.key] === "rejected").map((p) => p.key);
  const acceptedCount = acceptedKeys.length;
  const sourceLabel = sourceBadgeText(modelSource);
  const safetyNotes = [
    ...adjusted,
    ...dropped
      .filter((d) => !adjusted.some((a) => a.toLowerCase().includes(d.key.toLowerCase())))
      .map((d) => `${d.key} removed for safety: ${d.reason}`),
  ];

  const commit = () => {
    if (!onApply) return;
    onApply({
      reviewId,
      acceptedKeys,
      rejectedKeys,
      pinKeys: [...localPinned],
      unpinKeys: [...localUnpinned],
    });
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (phase !== "proposals" || isTypingTarget(event.target)) return;
    if (!event.altKey || event.ctrlKey || event.metaKey) return;
    const key = event.key.toLowerCase();
    if (key === "a") {
      event.preventDefault();
      acceptAll();
    } else if (key === "r") {
      event.preventDefault();
      rejectAll();
    } else if (key === "enter") {
      event.preventDefault();
      commit();
    }
  };

  const primaryLabel =
    mode === "slice"
      ? `Slice with these settings (${acceptedCount})`
      : `Apply accepted changes (${acceptedCount})`;

  const removedSummary =
    dropped.length > 0
      ? `${dropped.length} ${dropped.length === 1 ? "suggestion" : "suggestions"} removed for safety`
      : `${safetyNotes.length} safety ${safetyNotes.length === 1 ? "adjustment" : "adjustments"}`;

  if (phase === "reviewing" || phase === "escalating" || phase === "slow") {
    const statusText =
      phase === "escalating"
        ? "Checking with online AI…"
        : phase === "slow"
          ? "AI review still running…"
          : "AI review in progress…";
    return (
      <section className="auto-tune-review" aria-label={heading} data-phase={phase}>
        <div className="review-head">
          <div className="review-title-group">
            <span className="review-title">{heading}</span>
            <span className="review-status" role="status" aria-live="polite">
              {statusText}
            </span>
          </div>
          <div className="review-head-actions">
            {onSliceBaseline && (
              <button type="button" className="quiet" onClick={onSliceBaseline}>
                Slice with baseline
              </button>
            )}
            {onSkip && (
              <button type="button" className="quiet" onClick={onSkip}>
                Skip AI review
              </button>
            )}
          </div>
        </div>
      </section>
    );
  }

  if (phase === "looksGood") {
    return (
      <section className="auto-tune-review" aria-label={heading} data-phase="looksGood">
        <div className="review-head">
          <div className="review-title-group">
            <span className="review-status" role="status" aria-live="polite">
              AI review: looks good. The recommended settings are ready.
            </span>
            {sourceLabel && <span className="review-source-pill">{sourceLabel}</span>}
          </div>
        </div>
        {note && <p className="review-note">{note}</p>}
      </section>
    );
  }

  if (phase === "allDropped") {
    return (
      <section className="auto-tune-review" aria-label={heading} data-phase="allDropped">
        <div className="review-head">
          <div className="review-title-group">
            <span className="review-status" role="status" aria-live="polite">
              {dropped.length > 0
                ? `${dropped.length} ${dropped.length === 1 ? "suggestion was" : "suggestions were"} removed for safety. Keeping the recommended settings.`
                : "All suggestions were removed for safety. Keeping the recommended settings."}
            </span>
            {sourceLabel && <span className="review-source-pill">{sourceLabel}</span>}
          </div>
        </div>
        {safetyNotes.length > 0 && (
          <details className="review-safety-notes">
            <summary>{removedSummary}</summary>
            <ul>
              {safetyNotes.map((line) => (
                <li key={line}>{line}</li>
              ))}
            </ul>
          </details>
        )}
      </section>
    );
  }

  if (phase === "fallback") {
    return (
      <section className="auto-tune-review" aria-label={heading} data-phase="fallback">
        <p className="review-note" role="status" aria-live="polite">
          {note ?? "Using the recommended baseline settings."}
        </p>
      </section>
    );
  }

  if (phase === "skipped") {
    return (
      <section className="auto-tune-review" aria-label={heading} data-phase="skipped">
        <p className="review-note" role="status" aria-live="polite">
          AI review skipped. Keeping the recommended baseline settings.
        </p>
      </section>
    );
  }

  if (phase === "applied") {
    const appliedRows = proposals.filter((p) => decisions[p.key] === "accepted");
    return (
      <section className="auto-tune-review" aria-label={heading} data-phase="applied">
        <div className="review-head">
          <div className="review-title-group">
            <span className="review-status" role="status" aria-live="polite">
              {appliedCount > 0
                ? `Applied ${appliedCount} ${appliedCount === 1 ? "change" : "changes"}.`
                : "Kept the recommended baseline settings."}
            </span>
            {sourceLabel && <span className="review-source-pill">{sourceLabel}</span>}
          </div>
          {canUndo && onUndo && (
            <button type="button" className="quiet" onClick={onUndo}>
              Undo
            </button>
          )}
        </div>
        {appliedRows.length > 0 && onRevertOne && (
          <ul className="review-list review-list-compact">
            {appliedRows.map((p) => (
              <li key={p.key} className="review-row" data-decision="accepted">
                <div className="review-setting">
                  <span className="review-marker-changed">{p.label}</span>
                  <span className="review-marker-tag">Changed</span>
                </div>
                <div className="review-values">
                  <span>{formatReviewValue(p.from, p.unit)}</span>
                  <span aria-hidden="true"> → </span>
                  <strong>{formatReviewValue(p.value, p.unit)}</strong>
                </div>
                <div className="review-actions">
                  <button
                    type="button"
                    className="quiet review-icon-btn"
                    aria-label={isPinned(p.key) ? `Unpin ${p.label}` : `Pin ${p.label}`}
                    aria-pressed={isPinned(p.key)}
                    onClick={() => togglePin(p)}
                  >
                    <Pin size={14} aria-hidden="true" />
                    <span>{isPinned(p.key) ? "Unpin" : "Pin"}</span>
                  </button>
                  <button
                    type="button"
                    className="quiet review-icon-btn"
                    aria-label={`Revert ${p.label}`}
                    title={`Revert ${p.label} to its pre-review value`}
                    onClick={() => {
                      setDecision(p.key, "undecided");
                      onRevertOne(p.key);
                    }}
                  >
                    <RotateCcw size={14} aria-hidden="true" />
                    <span>Revert</span>
                  </button>
                </div>
              </li>
            ))}
          </ul>
        )}
        {note && <p className="review-note">{note}</p>}
      </section>
    );
  }

  return (
    <section
      className="auto-tune-review"
      aria-label={heading}
      data-phase="proposals"
      data-collapsed={collapsed || undefined}
      onKeyDown={handleKeyDown}
    >
      <div className="review-head">
        <div className="review-title-group">
          <button
            type="button"
            className="review-collapse-btn quiet"
            aria-expanded={!collapsed}
            aria-controls={`${regionId}-body`}
            onClick={() => setCollapsed((c) => !c)}
          >
            {collapsed ? (
              <ChevronDown size={15} aria-hidden="true" />
            ) : (
              <ChevronUp size={15} aria-hidden="true" />
            )}
            <span className="review-title">{heading}</span>{" "}
            <span className="review-count">
              {proposals.length} {proposals.length === 1 ? "suggestion" : "suggestions"}
            </span>
          </button>
          {sourceLabel && <span className="review-source-pill">{sourceLabel}</span>}
        </div>
        <span className="review-status sr-only" role="status" aria-live="polite">
          {proposals.length} {proposals.length === 1 ? "suggestion" : "suggestions"} ready for review.{" "}
          {acceptedCount} accepted.
        </span>
      </div>

      <div id={`${regionId}-body`} className="review-body" hidden={collapsed}>
        {blockingWarnings.length > 0 && (
          <div className="review-blockers" role="region" aria-label="Blocking safety checks">
            {blockingWarnings.map((w) => (
              <div key={w.rule + w.message} className="slice-warning" data-severity="block">
                <ShieldAlert size={14} aria-hidden="true" />
                <span>{w.message}</span>
              </div>
            ))}
          </div>
        )}

        <ul className="review-list">
          {proposals.map((p) => {
            const decision = decisions[p.key] ?? "undecided";
            const pinned = isPinned(p.key);
            const conf = confidenceLabel(p.confidence);
            const reasonSource = p.source ? ` (${p.source})` : "";
            return (
              <li
                key={p.key}
                className="review-row"
                data-decision={decision}
                data-pinned={pinned || undefined}
                data-clamped={p.clamped || undefined}
              >
                <div className="review-setting">
                  <span className="review-marker-changed">{p.label}</span>
                  <span className="review-marker-tag">
                    {p.clamped ? "Clamped" : decision === "accepted" ? "Accepted" : "Changed"}
                  </span>
                  {pinned && <span className="review-pin-pill">Pinned</span>}
                </div>

                <div className="review-values">
                  <span className="review-val-from">{formatReviewValue(p.from, p.unit)}</span>
                  <span aria-hidden="true"> → </span>
                  <strong className="review-val-to">{formatReviewValue(p.value, p.unit)}</strong>
                </div>

                <p className="review-reason">
                  {p.reason}
                  <span className="review-reason-source">{reasonSource}</span>
                  {p.clamped && p.originalValue !== undefined && (
                    <span className="review-clamp-inline">
                      {" "}
                      (clamped from {formatReviewValue(p.originalValue, p.unit)})
                    </span>
                  )}
                </p>

                <span className="review-confidence" data-level={conf.toLowerCase()}>
                  {conf}
                </span>

                <div className="review-actions">
                  <button
                    type="button"
                    className={decision === "accepted" ? "review-btn active" : "review-btn"}
                    aria-label={`Accept ${p.label}`}
                    aria-pressed={decision === "accepted"}
                    onClick={() => setDecision(p.key, decision === "accepted" ? "undecided" : "accepted")}
                  >
                    <Check size={14} aria-hidden="true" />
                    <span>Accept</span>
                  </button>
                  <button
                    type="button"
                    className={decision === "rejected" ? "review-btn muted active" : "review-btn"}
                    aria-label={`Reject ${p.label}`}
                    aria-pressed={decision === "rejected"}
                    onClick={() => setDecision(p.key, decision === "rejected" ? "undecided" : "rejected")}
                  >
                    <X size={14} aria-hidden="true" />
                    <span>Reject</span>
                  </button>
                  <button
                    type="button"
                    className={pinned ? "review-btn active" : "review-btn quiet"}
                    aria-label={pinned ? `Unpin ${p.label}` : `Pin ${p.label}`}
                    aria-pressed={pinned}
                    onClick={() => togglePin(p)}
                  >
                    <Pin size={14} aria-hidden="true" />
                    <span>{pinned ? "Unpin" : "Pin"}</span>
                  </button>
                  <button
                    type="button"
                    className="review-btn quiet review-icon-btn"
                    aria-label={`Revert ${p.label}`}
                    title={`Revert ${p.label} to its pre-review value`}
                    onClick={() => {
                      setDecision(p.key, "undecided");
                      onRevertOne?.(p.key);
                    }}
                  >
                    <RotateCcw size={14} aria-hidden="true" />
                  </button>
                </div>
              </li>
            );
          })}
        </ul>

        {safetyNotes.length > 0 && (
          <details className="review-safety-notes">
            <summary>{removedSummary}</summary>
            <ul>
              {safetyNotes.map((line) => (
                <li key={line}>{line}</li>
              ))}
            </ul>
          </details>
        )}

        <div className="review-batch-bar">
          <div className="review-batch-secondary">
            <button
              type="button"
              className="quiet"
              title="Accept all safe suggestions (Alt+A)"
              onClick={acceptAll}
            >
              Accept all
            </button>
            <button
              type="button"
              className="quiet"
              title="Reject all remaining suggestions (Alt+R)"
              onClick={rejectAll}
            >
              Reject all
            </button>
            {onSkip && (
              <button type="button" className="quiet" onClick={onSkip}>
                Skip AI review
              </button>
            )}
            {canUndo && onUndo && (
              <button type="button" className="quiet" onClick={onUndo}>
                Undo
              </button>
            )}
          </div>
          {onApply && (
            <button
              type="button"
              className="review-primary cta"
              title={`${primaryLabel} (Alt+Enter)`}
              onClick={commit}
            >
              {primaryLabel}
            </button>
          )}
        </div>
        {note && <p className="review-note">{note}</p>}
      </div>
    </section>
  );
}
