import { useEffect, useState } from "react";

/** How long a Suspense wait must last before Loading appears (avoids a flash). */
export const LOADING_DELAY_MS = 300;

/** Suspense fallback that stays blank until the delay, then announces Loading. */
export function DelayedLoading({ delayMs = LOADING_DELAY_MS }: { delayMs?: number }) {
  const [show, setShow] = useState(false);

  useEffect(() => {
    const id = window.setTimeout(() => setShow(true), delayMs);
    return () => window.clearTimeout(id);
  }, [delayMs]);

  if (!show) return null;
  return (
    <p className="note" role="status">
      Loading…
    </p>
  );
}
