// Whether the window is at least `px` wide, as a store: React reads the width
// again once it is listening, so a resize between the first render and the
// listener isn't lost. Listen to both matchMedia and window resize: WebView2
// can miss matchMedia "change" across a DPI or monitor switch. Prefer the live
// innerWidth when it is available so a stale MediaQueryList cannot hide the dock.
import { useCallback, useSyncExternalStore } from "react";

export function useMinWidth(px: number): boolean {
  const query = `(min-width: ${px}px)`;
  const subscribe = useCallback(
    (update: () => void) => {
      const stops: Array<() => void> = [];
      if (typeof window.matchMedia === "function") {
        const list = window.matchMedia(query);
        list.addEventListener("change", update);
        stops.push(() => list.removeEventListener("change", update));
      }
      window.addEventListener("resize", update);
      stops.push(() => window.removeEventListener("resize", update));
      const viewport = window.visualViewport;
      if (viewport) {
        viewport.addEventListener("resize", update);
        stops.push(() => viewport.removeEventListener("resize", update));
      }
      return () => {
        for (const stop of stops) stop();
      };
    },
    [query],
  );
  const read = useCallback(() => {
    if (typeof window === "undefined") return false;
    if (window.innerWidth > 0) return window.innerWidth >= px;
    if (typeof window.matchMedia === "function") return window.matchMedia(query).matches;
    return false;
  }, [query, px]);
  return useSyncExternalStore(subscribe, read, () => false);
}
