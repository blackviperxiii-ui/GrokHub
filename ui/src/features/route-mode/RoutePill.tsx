import { useState } from "react";
import { pillLabel, routeWhy } from "./reasons";
import "./route-mode.css";

export function RoutePill({
  text,
  place,
  reason,
  why,
  underBar = false,
  warning,
  cloudReady,
  resourcesFree,
  onRetryFrontier,
  onKeepLocal,
}: {
  text: string;
  place?: string;
  reason?: string;
  why?: string;
  underBar?: boolean;
  warning?: string;
  cloudReady: boolean;
  resourcesFree: boolean;
  onRetryFrontier?: () => void;
  onKeepLocal?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const label = pillLabel(place, text);
  const tip = routeWhy(reason, why);
  const local = place === "local" || (!place && reason?.startsWith("local"));
  const cloud = place === "cloud";
  const showRetry = local && Boolean(onRetryFrontier);
  const showKeep = cloud && resourcesFree && Boolean(onKeepLocal);

  return (
    <div className="route-pill-wrap model-badge-wrap" data-role="model-line">
      {text.trim() !== "" && (
        <button
          type="button"
          className={underBar ? "badge model-badge route-pill under-bar" : "badge model-badge route-pill"}
          data-role="model-badge"
          data-under-bar={underBar ? "true" : undefined}
          title={tip}
          aria-label={`${label}. ${tip}`}
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
        >
          {label}
          {underBar && (
            <span className="model-under-bar-mark" aria-hidden="true">
              ·
            </span>
          )}
        </button>
      )}
      {open && (
        <p className="route-pill-tip" role="tooltip">
          {tip}
        </p>
      )}
      {showRetry && cloudReady && (
        <span className="route-pill-actions">
          <button type="button" className="quiet" onClick={onRetryFrontier}>
            Retry on Frontier
          </button>
        </span>
      )}
      {showRetry && !cloudReady && (
        <span className="note" title="Sign in to the cloud to retry this reply there.">
          Cloud isn't signed in
        </span>
      )}
      {showKeep && (
        <span className="route-pill-actions">
          <button type="button" className="quiet" onClick={onKeepLocal}>
            Keep Local
          </button>
        </span>
      )}
      {warning ? (
        <p className="note warn model-warning" data-role="model-warning">
          {warning}
        </p>
      ) : null}
    </div>
  );
}
