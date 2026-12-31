import {
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
  type RefObject,
} from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { laneCount, shouldVirtualize } from "./flattenGroups";
import "./VirtualList.css";

export function useLaneCount(
  ref: RefObject<HTMLElement | null>,
  minItemWidthPx: number,
  gapPx = 16,
): number {
  const [lanes, setLanes] = useState(1);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const read = () => {
      setLanes(laneCount(el.clientWidth, minItemWidthPx, gapPx));
    };
    read();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(read);
    observer.observe(el);
    return () => observer.disconnect();
  }, [gapPx, minItemWidthPx, ref]);
  return lanes;
}

export type VirtualGridProps<T> = {
  items: T[];
  itemKey: (item: T, index: number) => string;
  minItemWidthPx: number;
  gapPx?: number;
  estimateSize: (index: number, item: T | undefined) => number;
  renderItem: (item: T, index: number) => ReactNode;
  getScrollElement: () => HTMLElement | null;
  scrollMargin?: number;
  className?: string;
  ariaLabel?: string;
  forceVirtual?: boolean;
};

function observeScrollElementRect(
  instance: {
    scrollElement: Element | null;
    options: { initialRect?: { width: number; height: number } };
  },
  cb: (rect: { width: number; height: number }) => void,
) {
  const el = instance.scrollElement;
  if (!el) return;
  const readRect = () => {
    const rect = el.getBoundingClientRect();
    const width = Math.round(rect.width || (el as HTMLElement).clientWidth);
    const height = Math.round(rect.height || (el as HTMLElement).clientHeight);
    if (width === 0 && height === 0) {
      return instance.options.initialRect ?? { width: 800, height: 600 };
    }
    return { width: width || 800, height: height || 600 };
  };
  cb(readRect());
  if (typeof ResizeObserver === "undefined") return;
  const observer = new ResizeObserver(() => cb(readRect()));
  observer.observe(el);
  return () => observer.disconnect();
}

export function VirtualGrid<T>({
  items,
  itemKey,
  minItemWidthPx,
  gapPx = 16,
  estimateSize,
  renderItem,
  getScrollElement,
  scrollMargin = 0,
  className,
  ariaLabel,
  forceVirtual = false,
}: VirtualGridProps<T>) {
  const gridRef = useRef<HTMLDivElement>(null);
  const lanes = useLaneCount(gridRef, minItemWidthPx, gapPx);
  const useVirtual = forceVirtual || shouldVirtualize(items.length);
  const rowCount = Math.max(1, Math.ceil(items.length / Math.max(lanes, 1)));

  // eslint-disable-next-line react-hooks/incompatible-library -- TanStack Virtual manages its own memoization
  const virtualizer = useVirtualizer({
    count: items.length,
    lanes,
    laneAssignmentMode: "measured",
    enabled: useVirtual,
    getScrollElement,
    getItemKey: (index) => itemKey(items[index] as T, index),
    estimateSize: (index) => estimateSize(index, items[index]),
    scrollMargin,
    overscan: 4,
    initialRect: { width: 800, height: 600 },
    observeElementRect: observeScrollElementRect,
    scrollToFn: (offset, { behavior }, instance) => {
      const el = instance.scrollElement ?? getScrollElement();
      if (!el) return;
      if (behavior === "smooth" && typeof el.scrollTo === "function") {
        el.scrollTo({ top: offset, behavior });
        return;
      }
      (el as HTMLElement).scrollTop = offset;
    },
    measureElement: (el) => {
      const h = el.getBoundingClientRect().height;
      if (h > 0) return h;
      const offsetHeight = (el as HTMLElement).offsetHeight;
      if (offsetHeight > 0) return offsetHeight;
      return Number((el as HTMLElement).dataset.estSize) || 120;
    },
  });

  if (!useVirtual) {
    const staticStyle: CSSProperties = {
      gridTemplateColumns: `repeat(auto-fill, minmax(min(100%, ${minItemWidthPx}px), 1fr))`,
      gap: gapPx,
    };
    return (
      <div
        ref={gridRef}
        className={className ? `virtual-grid-static ${className}` : "virtual-grid-static"}
        role="grid"
        aria-label={ariaLabel}
        aria-rowcount={rowCount}
        style={staticStyle}
      >
        {items.map((item, index) => (
          <GridCell
            key={itemKey(item, index)}
            item={item}
            index={index}
            lanes={lanes}
            rowCount={rowCount}
            renderItem={renderItem}
          />
        ))}
      </div>
    );
  }

  const virtualItems = virtualizer.getVirtualItems();
  const totalSize = virtualizer.getTotalSize();
  const laneStyle = (lane: number): CSSProperties => ({
    width: `calc(${100 / lanes}% - ${((lanes - 1) * gapPx) / lanes}px)`,
    left: `calc(${(100 / lanes) * lane}% + ${gapPx * lane}px)`,
  });

  return (
    <div
      ref={gridRef}
      className={className ? `virtual-grid ${className}` : "virtual-grid"}
      role="grid"
      aria-label={ariaLabel}
      aria-rowcount={rowCount}
      style={{ height: totalSize, position: "relative" }}
    >
      {virtualItems.map((virtualRow) => {
        const item = items[virtualRow.index];
        if (!item) return null;
        const gridRow = Math.floor(virtualRow.index / lanes) + 1;
        const gridCol = virtualRow.lane + 1;
        const style: CSSProperties = {
          ...laneStyle(virtualRow.lane),
          transform: `translateY(${virtualRow.start}px)`,
        };
        return (
          <div
            key={itemKey(item, virtualRow.index)}
            ref={virtualizer.measureElement}
            data-index={virtualRow.index}
            data-est-size={virtualRow.size}
            className="virtual-grid-cell"
            style={style}
            role="gridcell"
            aria-rowindex={gridRow}
            aria-colindex={gridCol}
          >
            {renderItem(item, virtualRow.index)}
          </div>
        );
      })}
    </div>
  );
}

function GridCell<T>({
  item,
  index,
  lanes,
  rowCount,
  renderItem,
}: {
  item: T;
  index: number;
  lanes: number;
  rowCount: number;
  renderItem: (item: T, index: number) => ReactNode;
}) {
  const gridRow = Math.floor(index / lanes) + 1;
  const gridCol = (index % lanes) + 1;
  return (
    <div role="gridcell" aria-rowindex={Math.min(gridRow, rowCount)} aria-colindex={gridCol}>
      {renderItem(item, index)}
    </div>
  );
}