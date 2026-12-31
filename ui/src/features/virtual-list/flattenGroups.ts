export const VIRTUALIZE_THRESHOLD = 48;

export type FlatRow<T> =
  | {
      type: "header";
      key: string;
      label: string;
    }
  | {
      type: "item";
      key: string;
      item: T;
      itemIndex: number;
      setSize: number;
      posInSet: number;
    };

export type VirtualListGroup<T> = {
  key: string;
  label: string;
  items: T[];
};

export function flattenGroups<T>(
  groups: VirtualListGroup<T>[],
  itemKey: (item: T, itemIndex: number) => string,
): FlatRow<T>[] {
  const rows: FlatRow<T>[] = [];
  let globalItemIndex = 0;
  for (const group of groups) {
    rows.push({ type: "header", key: group.key, label: group.label });
    const setSize = group.items.length;
    for (let pos = 0; pos < group.items.length; pos++) {
      const item = group.items[pos]!;
      rows.push({
        type: "item",
        key: itemKey(item, globalItemIndex),
        item,
        itemIndex: globalItemIndex,
        setSize,
        posInSet: pos + 1,
      });
      globalItemIndex += 1;
    }
  }
  return rows;
}

export function itemCount<T>(rows: FlatRow<T>[]): number {
  let count = 0;
  for (const row of rows) {
    if (row.type === "item") count += 1;
  }
  return count;
}

export function findItemIndex<T>(
  rows: FlatRow<T>[],
  predicate: (item: T, itemIndex: number) => boolean,
): number {
  for (let i = 0; i < rows.length; i++) {
    const row = rows[i];
    if (row?.type === "item" && predicate(row.item, row.itemIndex)) return i;
  }
  return -1;
}

/** How many grid lanes fit at `widthPx` with a minimum tile width and gap. */
export function laneCount(widthPx: number, minItemWidthPx: number, gapPx = 16): number {
  return Math.max(1, Math.floor((widthPx + gapPx) / (minItemWidthPx + gapPx)));
}

export function shouldVirtualize(count: number, threshold = VIRTUALIZE_THRESHOLD): boolean {
  return count >= threshold;
}