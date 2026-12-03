import { useEffect, useRef, useState } from "react";

const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";

/** How long a number takes to settle on a new value. */
export const COUNT_MS = 400;

/** True under the OS setting or Settings → Appearance → Reduce motion. */
export function reducedMotion(): boolean {
  if (typeof document !== "undefined" && document.documentElement.dataset.reduceMotion === "true") return true;
  if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
    return window.matchMedia(REDUCED_MOTION_QUERY).matches;
  }
  return false;
}

/**
 * The value to show while counting toward `target`. It starts on `target` (no
 * count on first paint), eases from wherever it is to each new target, and
 * jumps straight to it under reduced motion.
 */
export function useCountTo(target: number, durationMs: number = COUNT_MS): number {
  const [value, setValue] = useState(target);
  const shown = useRef(target);
  const snap = reducedMotion() || typeof requestAnimationFrame !== "function";

  if (snap && value !== target) setValue(target);

  useEffect(() => {
    if (snap) {
      shown.current = target;
      return;
    }
    if (shown.current === target) return;
    const from = shown.current;
    let start: number | null = null;
    let frame = 0;
    const step = (now: number) => {
      start ??= now;
      const t = Math.min(1, (now - start) / durationMs);
      const next = t >= 1 ? target : from + (target - from) * (1 - (1 - t) ** 3);
      shown.current = next;
      setValue(next);
      if (t < 1) frame = requestAnimationFrame(step);
    };
    frame = requestAnimationFrame(step);
    return () => cancelAnimationFrame(frame);
  }, [target, durationMs, snap]);

  return snap ? target : value;
}
