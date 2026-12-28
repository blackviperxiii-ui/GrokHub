import { useLayoutEffect, useRef, useState, type RefObject } from "react";

/** Home's grid width before layout has run (and in tests without layout). */
const DEFAULT_COLUMNS = 4;

/** Column count in a computed `grid-template-columns` value such as
 * `"210px 210px"`. Null when the value is not a resolved track list. */
export function countTracks(computed: string): number | null {
  const tracks = computed.trim().split(/\s+/);
  return tracks.every((track) => /^[\d.]+px$/.test(track)) ? tracks.length : null;
}

/** How many columns the stylesheet is giving `ref`'s grid right now. The CSS
 * container queries own the breakpoints; reading them back keeps the arrow keys
 * and `role="row"` groups in step with what is on screen. `ready` is true once
 * the grid is mounted. A tile that changes row is mounted again, so focus inside
 * it is put back on the same tile. */
export function useGridColumns(ref: RefObject<HTMLElement | null>, ready: boolean): number {
  const [columns, setColumns] = useState(DEFAULT_COLUMNS);
  const focused = useRef<string | null>(null);
  useLayoutEffect(() => {
    const grid = ref.current;
    if (!ready || !grid) return;
    const read = () => {
      const active = document.activeElement;
      const cell = grid.contains(active) ? active?.closest<HTMLElement>("[data-grid-index]") : null;
      focused.current = cell?.dataset.gridIndex ?? null;
      setColumns(countTracks(getComputedStyle(grid).gridTemplateColumns) ?? DEFAULT_COLUMNS);
    };
    read();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(read);
    observer.observe(grid);
    return () => observer.disconnect();
  }, [ref, ready]);
  useLayoutEffect(() => {
    const grid = ref.current;
    if (focused.current === null || !grid || grid.contains(document.activeElement)) return;
    grid
      .querySelector<HTMLElement>(`[data-grid-index="${focused.current}"]`)
      ?.focus({ preventScroll: true });
  }, [ref, columns]);
  return columns;
}
