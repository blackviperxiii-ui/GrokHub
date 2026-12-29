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
  allowRetry = true,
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
  allowRetry?: boolean;
  onRetryFrontier?: () => void;
  onKeepLocal?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [pinned, setPinned] = useState(false);
  const shown = open || pinned;
  const label = pillLabel(place, text);
  const tip = routeWhy(reason, why);
  const local = place === "local" || (!place && reason?.startsWith("local"));
  const cloud = place === "cloud";
  const privateStay =
    reason === "adult:local_only" ||
    reason === "adult:voice_local" ||
    reason === "privacy:local_only" ||
    reason === "mode:always_local" ||
    reason === "stage0:local_only";
  const showRetry = local && allowRetry && !privateStay && Boolean(onRetryFrontier);
  const showKeep = cloud && resourcesFree && Boolean(onKeepLocal);

  return (
    <div className="route-pill-wrap model-badge-wrap" data-role="model-line">
      {text.trim() !== "" && (
        <span
          className="route-pill-anchor"
          onMouseEnter={() => setOpen(true)}
          onMouseLeave={() => setOpen(false)}
        >
          <button
            type="button"
            className={underBar ? "badge model-badge route-pill under-bar" : "badge model-badge route-pill"}
            data-role="model-badge"
            data-under-bar={underBar ? "true" : undefined}
            title={tip}
            aria-label={`${label}. ${tip}`}
            aria-expanded={shown}
            onClick={() => setPinned((v) => !v)}
            onFocus={() => setOpen(true)}
            onBlur={() => setOpen(false)}
          >
            {label}
            {underBar && (
              <span className="model-under-bar-mark" aria-hidden="true">
                ·
              </span>
            )}
          </button>
          {shown && (
            <span className="route-pill-tip" role="tooltip">
              {tip}
            </span>
          )}
        </span>
      )}
      {showRetry && cloudReady && (
        <button type="button" className="route-pill-recover" onClick={onRetryFrontier}>
          Retry on Frontier
        </button>
      )}
      {showRetry && !cloudReady && (
        <span className="note" title="Sign in to the cloud to retry this reply there.">
          Cloud isn't signed in
        </span>
      )}
      {showKeep && (
        <button type="button" className="route-pill-recover" onClick={onKeepLocal}>
          Keep Local
        </button>
      )}
      {warning ? (
        <p className="note warn model-warning" data-role="model-warning">
          {warning}
        </p>
      ) : null}
    </div>
  );
}
