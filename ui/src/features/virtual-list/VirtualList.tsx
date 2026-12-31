import {
  forwardRef,
  useCallback,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  type CSSProperties,
  type ReactNode,
} from "react";
import {
  defaultRangeExtractor,
  observeElementOffset,
  useVirtualizer,
  type Range,
  type Virtualizer,
} from "@tanstack/react-virtual";
import { itemCount, shouldVirtualize, type FlatRow } from "./flattenGroups";
import "./VirtualList.css";

export type VirtualListHandle = {
  scrollToIndex: (index: number) => void;
  scrollToItemKey: (key: string) => void;
};

export type VirtualListProps<T> = {
  rows: FlatRow<T>[];
  estimateSize: (index: number, row: FlatRow<T> | undefined) => number;
  renderRow: (row: FlatRow<T>, index: number) => ReactNode;
  getScrollElement: () => HTMLElement | null;
  className?: string;
  role?: string;
  overscan?: number;
  scrollMargin?: number;
  stickyHeader?: boolean;
  forceVirtual?: boolean;
};

function observeScrollElementRect<TScroll extends Element>(
  instance: Virtualizer<TScroll, Element>,
  cb: (rect: { width: number; height: number }) => void,
) {
  const el = instance.scrollElement;
  if (!el) return;
  const readRect = () => {
    const rect = el.getBoundingClientRect();
    const htmlEl = el as unknown as HTMLElement;
    const width = Math.round(rect.width || htmlEl.clientWidth);
    const height = Math.round(rect.height || htmlEl.clientHeight);
    if (width === 0 && height === 0) {
      return instance.options.initialRect ?? { width: 800, height: 600 };
    }
    return {
      width: width || 800,
      height: height || 600,
    };
  };
  cb(readRect());
  if (typeof ResizeObserver === "undefined") return;
  const observer = new ResizeObserver(() => cb(readRect()));
  observer.observe(el);
  return () => observer.disconnect();
}

function VirtualListInner<T>(
  {
    rows,
    estimateSize,
    renderRow,
    getScrollElement,
    className,
    role = "list",
    overscan = 4,
    scrollMargin = 0,
    stickyHeader = true,
    forceVirtual = false,
  }: VirtualListProps<T>,
  ref: React.Ref<VirtualListHandle>,
) {
  const activeStickyIndexRef = useRef(0);
  const headerIndexes = useMemo(
    () => rows.flatMap((row, index) => (row.type === "header" ? [index] : [])),
    [rows],
  );

  const useVirtual = forceVirtual || shouldVirtualize(itemCount(rows));

  const rangeExtractor = useCallback(
    (range: Range) => {
      if (!stickyHeader || headerIndexes.length === 0) {
        return defaultRangeExtractor(range);
      }
      const reversed = [...headerIndexes].reverse();
      activeStickyIndexRef.current =
        reversed.find((index) => range.startIndex >= index) ?? headerIndexes[0] ?? 0;
      const next = new Set([activeStickyIndexRef.current, ...defaultRangeExtractor(range)]);
      return [...next].sort((a, b) => a - b);
    },
    [headerIndexes, stickyHeader],
  );

  // eslint-disable-next-line react-hooks/incompatible-library -- TanStack Virtual manages its own memoization
  const virtualizer = useVirtualizer({
    count: rows.length,
    useFlushSync: false,
    enabled: useVirtual,
    getScrollElement,
    getItemKey: (index) => rows[index]?.key ?? index,
    estimateSize: (index) => estimateSize(index, rows[index]),
    overscan,
    scrollMargin,
    rangeExtractor,
    initialRect: { width: 800, height: 600 },
    observeElementRect: observeScrollElementRect,
    observeElementOffset: (instance, cb) => {
      const el = instance.scrollElement ?? getScrollElement();
      if (!el) return;
      return observeElementOffset(
        { ...instance, scrollElement: el } as Virtualizer<HTMLElement, Element>,
        cb,
      );
    },
    scrollToFn: (offset, { behavior }, instance) => {
      const el = instance.scrollElement ?? getScrollElement();
      if (!el) return;
      if (behavior === "smooth" && typeof el.scrollTo === "function") {
        el.scrollTo({ top: offset, behavior });
        return;
      }
      (el as HTMLElement).scrollTop = offset;
      const inJsdom =
        typeof navigator !== "undefined" && /jsdom/i.test(navigator.userAgent ?? "");
      if (
        (inJsdom ||
          ((el as HTMLElement).scrollHeight === 0 && (el as HTMLElement).clientHeight === 0)) &&
        typeof Event !== "undefined"
      ) {
        el.dispatchEvent(new Event("scroll"));
      }
    },
    measureElement: (el) => {
      const rectHeight = el.getBoundingClientRect().height;
      if (rectHeight > 0) return rectHeight;
      const offsetHeight = (el as HTMLElement).offsetHeight;
      if (offsetHeight > 0) return offsetHeight;
      return Number((el as HTMLElement).dataset.estSize) || 48;
    },
  });

  useLayoutEffect(() => {
    if (useVirtual) virtualizer.measure();
  }, [useVirtual, virtualizer, rows]);

  useImperativeHandle(
    ref,
    () => ({
      scrollToIndex: (index: number) => {
        if (!useVirtual) return;
        virtualizer.scrollToIndex(index, { align: "start" });
      },
      scrollToItemKey: (key: string) => {
        const index = rows.findIndex((row) => row.type === "item" && row.key === key);
        if (index < 0 || !useVirtual) return;
        virtualizer.scrollToIndex(index, { align: "start" });
      },
    }),
    [rows, useVirtual, virtualizer],
  );

  if (!useVirtual) {
    return (
      <div className={className ? `virtual-list-static ${className}` : "virtual-list-static"} role={role}>
        {rows.map((row, index) => (
          <StaticRow key={row.key} row={row} index={index} renderRow={renderRow} stickyHeader={stickyHeader} />
        ))}
      </div>
    );
  }

  const virtualItems = virtualizer.getVirtualItems();
  const totalSize = virtualizer.getTotalSize();
  const activeSticky = stickyHeader ? activeStickyIndexRef.current : -1;

  return (
    <div className={className ? `virtual-list ${className}` : "virtual-list"} role={role}>
      <div className="virtual-list-spacer" style={{ height: totalSize }}>
        {virtualItems.map((virtualRow) => {
          const row = rows[virtualRow.index];
          if (!row) return null;
          const isHeader = row.type === "header";
          const isActiveSticky = isHeader && virtualRow.index === activeSticky;
          // Active sticky headers must not use transform — it creates a
          // containing block and breaks position:sticky against the scroller.
          const style: CSSProperties = isActiveSticky
            ? { zIndex: 1 }
            : {
                position: "absolute",
                top: 0,
                left: 0,
                width: "100%",
                transform: `translateY(${virtualRow.start}px)`,
              };
          const itemA11y =
            row.type === "item"
              ? {
                  role: "listitem" as const,
                  "aria-setsize": row.setSize,
                  "aria-posinset": row.posInSet,
                  "data-item-key": row.key,
                }
              : {};
          return (
            <div
              key={row.key}
              ref={virtualizer.measureElement}
              data-index={virtualRow.index}
              data-est-size={virtualRow.size}
              className={isActiveSticky ? "virtual-list-header" : "virtual-list-row"}
              style={style}
              {...itemA11y}
            >
              {renderRow(row, virtualRow.index)}
            </div>
          );
        })}
      </div>
    </div>
  );
}

function StaticRow<T>({
  row,
  index,
  renderRow,
  stickyHeader,
}: {
  row: FlatRow<T>;
  index: number;
  renderRow: (row: FlatRow<T>, index: number) => ReactNode;
  stickyHeader: boolean;
}) {
  const isHeader = row.type === "header";
  const className = isHeader && stickyHeader ? "virtual-list-header" : undefined;
  if (row.type === "item") {
    return (
      <div
        className={className}
        role="listitem"
        aria-setsize={row.setSize}
        aria-posinset={row.posInSet}
        data-item-key={row.key}
      >
        {renderRow(row, index)}
      </div>
    );
  }
  return <div className={className}>{renderRow(row, index)}</div>;
}

export const VirtualList = forwardRef(VirtualListInner) as <T>(
  props: VirtualListProps<T> & { ref?: React.Ref<VirtualListHandle> },
) => ReturnType<typeof VirtualListInner>;