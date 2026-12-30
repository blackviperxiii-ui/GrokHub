import { useCallback, useState, type KeyboardEvent } from "react";

export interface GridCellRef<T> {
  item: T;
  index: number;
}

/** True when keyboard focus sits inside an editable form control or contenteditable node. */
export function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return true;
  return target.isContentEditable;
}

function spanForSize(size: string, cols: number): number {
  if (size === "large" || size === "medium") return Math.min(2, cols);
  return 1;
}

/** Group tiles into visual rows matching Home's bento grid at `cols` columns so
 * ArrowUp/ArrowDown navigate between rows predictably. */
export function chunkGridRows<T extends { size: string }>(
  items: readonly T[],
  cols: number = 4,
): GridCellRef<T>[][] {
  const rows: GridCellRef<T>[][] = [];
  let current: GridCellRef<T>[] = [];
  let used = 0;

  items.forEach((item, index) => {
    const span = spanForSize(item.size, cols);
    if (current.length > 0 && used + span > cols) {
      rows.push(current);
      current = [];
      used = 0;
    }
    current.push({ item, index });
    used += span;
  });

  if (current.length > 0) rows.push(current);
  return rows;
}

function findRowPos(
  rows: readonly (readonly { index: number }[])[],
  targetIndex: number,
): { row: number; col: number } | null {
  for (let r = 0; r < rows.length; r += 1) {
    const row = rows[r]!;
    for (let c = 0; c < row.length; c += 1) {
      if (row[c]!.index === targetIndex) return { row: r, col: c };
    }
  }
  return null;
}

/** WAI-ARIA 2D roving-tabindex hook for Home's tile layout grid.
 * Arrow/Home/End keys move across cells; Tab is never intercepted so it leaves the grid. */
export function useRovingGrid(
  count: number,
  rows: readonly (readonly { index: number }[])[],
) {
  const [rawActive, setRawActive] = useState(0);
  const activeIndex = count <= 0 ? 0 : Math.max(0, Math.min(rawActive, count - 1));

  const setActiveIndex = useCallback((index: number) => {
    setRawActive(index);
  }, []);

  const onKeyDown = useCallback(
    (event: KeyboardEvent<HTMLElement>) => {
      if (count <= 0) return;
      if (event.ctrlKey || event.metaKey || event.altKey) return;
      if (isEditableTarget(event.target)) return;

      const targetEl = event.target instanceof HTMLElement ? event.target : null;
      const cellEl = targetEl?.closest<HTMLElement>("[data-grid-index]");
      if (!cellEl || !event.currentTarget.contains(cellEl)) return;
      const current = Number(cellEl.dataset.gridIndex);
      if (!Number.isInteger(current)) return;

      if ((event.key === "Enter" || event.key === " ") && targetEl === cellEl) {
        const primary =
          cellEl.querySelector<HTMLButtonElement>("button.home-go:not(:disabled)") ??
          cellEl.querySelector<HTMLButtonElement>("button:not(:disabled)");
        if (primary) {
          event.preventDefault();
          primary.click();
        }
        return;
      }

      let next: number | null = null;
      if (event.key === "ArrowRight") {
        next = Math.min(current + 1, count - 1);
      } else if (event.key === "ArrowLeft") {
        next = Math.max(current - 1, 0);
      } else if (event.key === "Home") {
        next = 0;
      } else if (event.key === "End") {
        next = count - 1;
      } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        const pos = findRowPos(rows, current);
        if (pos) {
          const targetRowIdx = event.key === "ArrowDown" ? pos.row + 1 : pos.row - 1;
          const targetRow = rows[targetRowIdx];
          if (targetRow && targetRow.length > 0) {
            const targetCell = targetRow[Math.min(pos.col, targetRow.length - 1)]!;
            next = targetCell.index;
          }
        }
      }

      if (next === null) return;
      event.preventDefault();
      setRawActive(next);
      const nextEl = event.currentTarget.querySelector<HTMLElement>(`[data-grid-index="${next}"]`);
      nextEl?.focus();
      nextEl?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    },
    [count, rows],
  );

  return { activeIndex, setActiveIndex, onKeyDown };
}
