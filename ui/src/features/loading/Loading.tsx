import { useEffect, useState } from "react";

/** Wait this long before painting a Suspense fallback, so a fast chunk
 * never flashes "Loading…". */
export const LOADING_DELAY_MS = 200;

/** Shared delayed Suspense fallback for lazy first-run, emoji, and voice. */
export function Loading({ label = "Loading…" }: { label?: string }) {
  const [show, setShow] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setShow(true), LOADING_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, []);
  if (!show) return null;
  return (
    <p className="note" role="status">
      {label}
    </p>
  );
}
