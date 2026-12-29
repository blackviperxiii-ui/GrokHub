import { useLayoutEffect, useRef, useState } from "react";
import { pillLabel, routeWhy, savedLine } from "./reasons";
import "./route-mode.css";

/** Keeps a tip `GAP` px inside the window and the list it scrolls with: moved
 * left when it would run off the right, under the pill when there is no room above. */
const GAP = 8;
function fit(tip: HTMLElement): void {
  tip.style.left = "";
  delete tip.dataset.below;
  let list = tip.parentElement;
  while (list && !/auto|scroll/.test(getComputedStyle(list).overflowY)) list = list.parentElement;
  const room = list?.getBoundingClientRect();
  const right = Math.min(window.innerWidth, room?.right ?? window.innerWidth) - GAP;
  const box = tip.getBoundingClientRect();
  if (box.right > right) tip.style.left = `${Math.floor(right - box.right)}px`;
  if (box.top < Math.max(0, room?.top ?? 0) + GAP) tip.dataset.below = "";
}

export function RoutePill({
  text,
  place,
  reason,
  why,
  underBar = false,
  warning,
  savedTokens,
  cloudReady,
  frontierReady,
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
  savedTokens?: number;
  cloudReady: boolean;
  frontierReady: boolean;
  resourcesFree: boolean;
  allowRetry?: boolean;
  onRetryFrontier?: () => void;
  onKeepLocal?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [pinned, setPinned] = useState(false);
  const shown = open || pinned;
  const label = pillLabel(place, text);
  const because = routeWhy(reason, why);
  const saved = savedLine(savedTokens);
  const tip = saved ? `${because} ${saved}.` : because;
  const free = place === "free";
  const local = place === "local" || (!place && reason?.startsWith("local"));
  const cloud = place === "cloud";
  const privateStay =
    reason === "adult:local_only" ||
    reason === "adult:voice_local" ||
    reason === "privacy:local_only" ||
    reason === "mode:always_local" ||
    reason === "stage0:local_only";
  const mayRetry = (local || free) && allowRetry && !privateStay && Boolean(onRetryFrontier);
  const showKeep = (cloud || free) && resourcesFree && Boolean(onKeepLocal);

  const tipBox = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    if (shown && tipBox.current) fit(tipBox.current);
  }, [shown, tip]);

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
            <span ref={tipBox} className="route-pill-tip" role="tooltip">
              {because}
              {saved && <span className="route-pill-saved">{saved}</span>}
            </span>
          )}
        </span>
      )}
      {mayRetry && frontierReady && (
        <button type="button" className="route-pill-recover" onClick={onRetryFrontier}>
          Retry on Frontier
        </button>
      )}
      {mayRetry && local && !cloudReady && (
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
