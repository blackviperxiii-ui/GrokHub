import { useLayoutEffect, useState, type RefObject } from "react";

/** How the Slicer lays out in the room it has. "wide": canvas, inspector and
 * the chat beside them. "rail": canvas and inspector, with the chat as one of
 * the inspector's tabs. "stacked": one column that scrolls. */
export type StudioLayout = "wide" | "rail" | "stacked";

const WIDE = 1900;
/** A 1366 to 1440 px laptop leaves about 1140 to 1220 px beside the app's own
 * rail, which is room for the canvas and a 340 px inspector. */
const RAIL = 1080;
const SHORT = 680;

export function studioLayout(width: number, height = Number.POSITIVE_INFINITY): StudioLayout {
  // A short window cannot hold two scrolling panes, so the page itself scrolls.
  if (height > 0 && height < SHORT) return "stacked";
  // Not laid out yet.
  if (width === 0 || width >= WIDE) return "wide";
  return width >= RAIL ? "rail" : "stacked";
}

/** Follows the width of the Print Lab page around `inside`. */
export function useStudioLayout(inside: RefObject<HTMLElement | null>): StudioLayout {
  const [layout, setLayout] = useState<StudioLayout>("wide");
  useLayoutEffect(() => {
    const page = inside.current?.closest<HTMLElement>(".page-shell");
    if (!page) return;
    const measure = () => setLayout(studioLayout(page.clientWidth, page.clientHeight));
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const watch = new ResizeObserver(measure);
    watch.observe(page);
    return () => watch.disconnect();
  }, [inside]);
  return layout;
}
