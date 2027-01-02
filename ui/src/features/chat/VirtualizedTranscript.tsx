import {
  forwardRef,
  useEffect,
  useEffectEvent,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import type { Item } from "../../Chat";
import { onlyFoldsChanged, type Fold, type TraceEntry } from "../trace-tree/trace";
import { REVEAL_IN_LOG } from "./revealInLog";

export type VirtualLogRow =
  | {
      type: "trace";
      key: string;
      segmentKey: string;
      start: number;
      end: number;
      itemIndices: number[];
      items: TraceEntry[];
      fold: Fold | undefined;
      live: boolean;
      active: boolean;
      grouped: boolean;
    }
  | {
      type: "single";
      key: string;
      index: number;
      item: Item;
    };

export type VirtualizedTranscriptHandle = {
  jumpToMessage: (targetId: string) => void;
  jumpToItem: (itemIndex: number) => void;
};

type VirtualizedTranscriptProps = {
  conversationId: string;
  active: boolean;
  items: readonly Item[];
  virtualRows: readonly VirtualLogRow[];
  itemToRow: ReadonlyMap<number, number>;
  msgIdToRow: ReadonlyMap<string, number>;
  stayOpen: boolean;
  busy: boolean;
  findOpen: boolean;
  findHits: readonly number[];
  findCurrent: number;
  findSeek: number;
  captionKey: string;
  jumpLatestLabel: string;
  leading: ReactNode;
  trailing: ReactNode;
  renderRow: (row: VirtualLogRow, lastRow: boolean) => ReactNode;
};

/** The log row a find match is on: an expanded commentary node inside a group
 * matches directly; otherwise each row sits right after its hidden `data-row`
 * marker. A tools group shares one card after several markers. */
function findRow(log: HTMLElement, i: number): Element | null {
  const commentary = log.querySelector(`[data-node="commentary"][data-row="${i}"]`);
  if (commentary) return commentary;
  let next = log.querySelector(`[data-row="${i}"]`)?.nextElementSibling ?? null;
  while (next?.hasAttribute("data-row")) next = next.nextElementSibling;
  if (next?.classList.contains("msg-block")) {
    return next.querySelector(".bubble") ?? next;
  }
  return next;
}

function escapeMessageId(targetId: string): string {
  return typeof CSS !== "undefined" && typeof CSS.escape === "function"
    ? CSS.escape(targetId)
    : targetId.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
}

/** Whether `row` showed in the log before the log lost `shrunk` pixels at
 * its bottom. */
function wasInView(row: Element, log: Element, shrunk: number): boolean {
  const r = row.getBoundingClientRect();
  const l = log.getBoundingClientRect();
  return r.bottom >= l.top && r.top <= l.bottom + Math.max(shrunk, 0);
}

/** How long after a wheel or touch move its scroll events still count as the user's. */
const USER_SCROLL_MS = 400;

/** Whether the log is scrolled to (within a few pixels of) its end. */
function atLogEnd(log: HTMLElement): boolean {
  return log.scrollHeight - log.scrollTop - log.clientHeight < 24;
}

/** Snap the conversation log and end marker to the real bottom edge. */
export function scrollLogToBottom(log: HTMLElement | null, endEl: HTMLElement | null): void {
  if (log && (log.scrollHeight > 0 || log.clientHeight > 0)) {
    log.scrollTop = Math.max(0, log.scrollHeight - log.clientHeight);
  }
  endEl?.scrollIntoView?.({ block: "end" });
}

export function estimateVirtualRowHeight(row: VirtualLogRow | undefined, stayOpen: boolean): number {
  if (!row) return 60;
  if (row.type === "trace") {
    const media = row.items.filter((it) => it.kind === "tool" && (it.picture || it.video)).length * 280;
    if ((row.fold ?? (stayOpen ? "expanded" : "minimized")) === "minimized") return (row.live ? 56 : 38) + media;
    return row.items.reduce(
      (sum, it) =>
        sum +
        (it.kind === "thought" || it.kind === "commentary"
          ? Math.ceil((it.text.length || 40) / 70) * 20 + 8
          : 28),
      38 + media,
    );
  }
  const item = row.item;
  if (item.kind === "user" || item.kind === "assistant") {
    const text = item.text;
    const lineBreaks = text ? text.split("\n").length - 1 : 0;
    const approxLines = 1 + lineBreaks + Math.floor((text?.length ?? 0) / 72);
    return Math.min(480, Math.max(54, approxLines * 22 + 34));
  }
  if (item.kind === "halted" || item.kind === "interrupted" || item.kind === "retry" || item.kind === "modelLine" || item.kind === "slash") return 48;
  return 112;
}

export const VirtualizedTranscript = forwardRef<VirtualizedTranscriptHandle, VirtualizedTranscriptProps>(
  function VirtualizedTranscript(
    {
      conversationId,
      active,
      items,
      virtualRows,
      itemToRow,
      msgIdToRow,
      stayOpen,
      busy,
      findOpen,
      findHits,
      findCurrent,
      findSeek,
      captionKey,
      jumpLatestLabel,
      leading,
      trailing,
      renderRow,
    },
    ref,
  ) {
    const logRef = useRef<HTMLDivElement>(null);
    const endRef = useRef<HTMLDivElement>(null);
    const virtualizer = useVirtualizer({
      count: virtualRows.length,
      useFlushSync: false,
      getScrollElement: () => logRef.current,
      getItemKey: (rowIndex) => virtualRows[rowIndex]?.key ?? rowIndex,
      estimateSize: (rowIndex) => estimateVirtualRowHeight(virtualRows[rowIndex], stayOpen),
      overscan: 4,
      initialRect: { width: 800, height: 600 },
      observeElementRect: (instance, cb) => {
        const el = instance.scrollElement;
        if (!el) return;
        const readRect = () => {
          const rect = el.getBoundingClientRect();
          const width = Math.round(rect.width || el.clientWidth);
          const height = Math.round(rect.height || el.clientHeight);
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
      },
      scrollToFn: (offset, { behavior }, instance) => {
        const el = instance.scrollElement;
        if (!el) return;
        if (behavior === "smooth" && typeof el.scrollTo === "function") {
          el.scrollTo({ top: offset, behavior });
          return;
        }
        el.scrollTop = offset;
        const inJsdom =
          typeof navigator !== "undefined" && /jsdom/i.test(navigator.userAgent ?? "");
        if (
          (inJsdom || (el.scrollHeight === 0 && el.clientHeight === 0)) &&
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
        return Number((el as HTMLElement).dataset.estSize) || 60;
      },
    });
    const virtualItems = virtualizer.getVirtualItems();
    const virtualTotalSize = virtualizer.getTotalSize();

    function scrollToItemIndex(
      itemIndex: number,
      align: "start" | "center" | "end" = "center",
    ): boolean {
      const rowIndex = itemToRow.get(itemIndex);
      if (rowIndex === undefined || virtualRows.length === 0) return false;
      virtualizer.scrollToIndex(rowIndex, { align });
      return true;
    }

    const pendingSeekRef = useRef<number | null>(null);
    const pendingMsgJumpRef = useRef<string | null>(null);

    const scrolledFor = useRef<readonly Item[]>([]);
    const logAtEnd = useRef(true);
    const followingRef = useRef(true);
    const [following, setFollowing] = useState(true);
    const lastLogHeight = useRef(0);
    const snapping = useRef(false);
    /**
     * When the last wheel or touch move happened. Only a recent one un-pins:
     * a tick at the end long ago must not let a later layout snap read as
     * the user scrolling away.
     */
    const userScrollAt = useRef(0);
    const userScrolledJustNow = () => performance.now() - userScrollAt.current < USER_SCROLL_MS;
    const skipNextResize = useRef(false);
    const followRaf = useRef(0);
    /** True while a smooth scroll to a revealed element leaves the log's end. */
    const revealing = useRef(false);

    function setFollowingLatest(next: boolean) {
      followingRef.current = next;
      logAtEnd.current = next;
      if (next) {
        userScrollAt.current = 0;
        revealing.current = false;
      } else if (followRaf.current && typeof cancelAnimationFrame === "function") {
        // Drop a pending follow snap so it cannot re-pin after the user scrolls up.
        cancelAnimationFrame(followRaf.current);
        followRaf.current = 0;
        snapping.current = false;
      }
      setFollowing((was) => (was === next ? was : next));
    }

    function runSnap() {
      snapping.current = true;
      if (virtualRows.length > 0) {
        virtualizer.scrollToEnd();
      }
      scrollLogToBottom(logRef.current, endRef.current);
      if (logRef.current) lastLogHeight.current = logRef.current.clientHeight;
      // Programmatic snaps must not look like a user scroll-away.
      followingRef.current = true;
      logAtEnd.current = true;
      snapping.current = false;
    }
    const snapToEnd = useEffectEvent(runSnap);
    const snapIfNotFinding = useEffectEvent(() => {
      if (!findOpen) snapToEnd();
    });
    /** Re-snap after virtual measure / late layout while still following. */
    function runFollowSnap() {
      if (findOpen || !followingRef.current) return;
      snapping.current = true;
      if (virtualRows.length > 0) {
        virtualizer.scrollToEnd();
      }
      scrollLogToBottom(logRef.current, endRef.current);
      if (logRef.current) lastLogHeight.current = logRef.current.clientHeight;
      followingRef.current = true;
      logAtEnd.current = true;
      if (typeof requestAnimationFrame !== "function") {
        snapping.current = false;
        return;
      }
      if (followRaf.current) cancelAnimationFrame(followRaf.current);
      followRaf.current = requestAnimationFrame(() => {
        if (findOpen || !followingRef.current) {
          followRaf.current = 0;
          snapping.current = false;
          return;
        }
        const log = logRef.current;
        if (log && !atLogEnd(log)) {
          if (virtualRows.length > 0) virtualizer.scrollToEnd();
          scrollLogToBottom(log, endRef.current);
          if (log) lastLogHeight.current = log.clientHeight;
        }
        followRaf.current = requestAnimationFrame(() => {
          followRaf.current = 0;
          const again = logRef.current;
          if (!findOpen && followingRef.current && again) {
            if (!atLogEnd(again)) {
              if (virtualRows.length > 0) virtualizer.scrollToEnd();
              scrollLogToBottom(again, endRef.current);
              lastLogHeight.current = again.clientHeight;
            }
            followingRef.current = true;
            logAtEnd.current = true;
          }
          snapping.current = false;
          // A wheel/touch during the settle window un-pins once snapping ends.
          if (
            userScrolledJustNow() &&
            again &&
            !atLogEnd(again) &&
            followingRef.current
          ) {
            setFollowingLatest(false);
          }
        });
      });
    }
    const scheduleFollowSnap = useEffectEvent(() => {
      runFollowSnap();
    });
    const shouldSnapOnResume = useEffectEvent(() => !findOpen && followingRef.current);

    const hitRows = findHits.join(",");
    const current = findCurrent;
    useEffect(() => {
      const log = logRef.current;
      if (!log) return;
      for (const el of log.querySelectorAll("[data-find]")) el.removeAttribute("data-find");
      if (!hitRows) return;
      for (const i of hitRows.split(",").map(Number)) {
        findRow(log, i)?.setAttribute("data-find", i === current ? "current" : "hit");
      }
      if (pendingSeekRef.current === current && current >= 0) {
        const el = findRow(log, current);
        if (el) {
          pendingSeekRef.current = null;
          el.scrollIntoView?.({ block: "center" });
          logAtEnd.current = atLogEnd(log);
        }
      }
    }, [hitRows, current, items, virtualItems]);

    const centreMatch = useEffectEvent(() => {
      const log = logRef.current;
      if (!log || current < 0) return;
      pendingSeekRef.current = current;
      scrollToItemIndex(current, "center");
      const el = findRow(log, current);
      if (el) {
        pendingSeekRef.current = null;
        el.setAttribute("data-find", "current");
        el.scrollIntoView?.({ block: "center" });
      }
      logAtEnd.current = atLogEnd(log);
    });
    useEffect(() => {
      if (findSeek > 0) centreMatch();
    }, [findSeek]);

    const jumpRevealAction = useEffectEvent((targetId: string) => {
      const log = logRef.current;
      if (!log) return;
      const escaped = escapeMessageId(targetId);
      const el = log.querySelector(`[data-msg-id="${escaped}"]`);
      if (el) {
        pendingMsgJumpRef.current = null;
        if (typeof el.scrollIntoView === "function") {
          el.scrollIntoView({ behavior: "smooth", block: "center" });
        }
        logAtEnd.current = atLogEnd(log);
        return;
      }
      pendingMsgJumpRef.current = targetId;
      const rowIndex = msgIdToRow.get(targetId);
      if (rowIndex !== undefined && virtualRows.length > 0) {
        virtualizer.scrollToIndex(rowIndex, { align: "center" });
        logAtEnd.current = atLogEnd(log);
      }
    });
    const jumpItemRevealAction = useEffectEvent((itemIndex: number) => {
      const log = logRef.current;
      if (!log) return;
      scrollToItemIndex(itemIndex, "center");
      findRow(log, itemIndex)?.scrollIntoView?.({ block: "center" });
      logAtEnd.current = atLogEnd(log);
    });
    useImperativeHandle(ref, () => ({
      jumpToMessage: jumpRevealAction,
      jumpToItem: jumpItemRevealAction,
    }));
    useEffect(() => {
      const targetId = pendingMsgJumpRef.current;
      const log = logRef.current;
      if (!targetId || !log) return;
      const escaped = escapeMessageId(targetId);
      const el = log.querySelector(`[data-msg-id="${escaped}"]`);
      if (el) {
        pendingMsgJumpRef.current = null;
        if (typeof el.scrollIntoView === "function") {
          el.scrollIntoView({ behavior: "smooth", block: "center" });
        }
        logAtEnd.current = atLogEnd(log);
      }
    }, [virtualItems]);

    useLayoutEffect(() => {
      setFollowingLatest(true);
      skipNextResize.current = false;
      snapIfNotFinding();
    }, [conversationId]);
    const followEnd = useEffectEvent((before: readonly Item[]) => {
      if (findOpen) return;
      if (items.length > 0 && onlyFoldsChanged(before, items)) {
        skipNextResize.current = true;
        return;
      }
      skipNextResize.current = false;
      if (followingRef.current) scheduleFollowSnap();
    });
    useLayoutEffect(() => {
      const before = scrolledFor.current;
      scrolledFor.current = items;
      followEnd(before);
    }, [items]);
    // Virtual total size grows when measureElement catches up; keep following.
    // (Thinking / busy flips are covered by items + ResizeObserver on the log.)
    useLayoutEffect(() => {
      if (followingRef.current && !skipNextResize.current) scheduleFollowSnap();
    }, [virtualTotalSize]);
    useEffect(() => {
      return () => {
        if (followRaf.current && typeof cancelAnimationFrame === "function") {
          cancelAnimationFrame(followRaf.current);
        }
      };
    }, []);
    const wasActive = useRef(active);
    useLayoutEffect(() => {
      const resumed = !wasActive.current && active;
      wasActive.current = active;
      if (!resumed || !shouldSnapOnResume()) return;
      scheduleFollowSnap();
    }, [active]);
    useEffect(() => {
      const log = logRef.current;
      if (!log || !active) return;
      const onLateLayout = () => {
        if (skipNextResize.current) {
          skipNextResize.current = false;
          return;
        }
        if (followingRef.current) scheduleFollowSnap();
      };
      log.addEventListener("load", onLateLayout, true);
      if (typeof ResizeObserver === "undefined") {
        return () => log.removeEventListener("load", onLateLayout, true);
      }
      const ro = new ResizeObserver(() => onLateLayout());
      ro.observe(log);
      for (const child of Array.from(log.children)) ro.observe(child);
      const mo =
        typeof MutationObserver !== "undefined"
          ? new MutationObserver((records) => {
              for (const rec of records) {
                for (const node of Array.from(rec.addedNodes)) {
                  if (node instanceof Element) ro.observe(node);
                }
              }
            })
          : null;
      mo?.observe(log, { childList: true });
      return () => {
        log.removeEventListener("load", onLateLayout, true);
        mo?.disconnect();
        ro.disconnect();
      };
    }, [active, conversationId]);
    const reveal = useEffectEvent((e: Event) => {
      const log = logRef.current;
      if (!log || !(e instanceof CustomEvent) || !(e.target instanceof Element)) return;
      e.preventDefault();
      const options: ScrollIntoViewOptions = e.detail;
      // Measured where the target lands once a following log settles at its end.
      const toEnd = Math.max(0, log.scrollHeight - log.clientHeight - log.scrollTop);
      const above = log.getBoundingClientRect().top - e.target.getBoundingClientRect().top;
      if (above + (followingRef.current ? toEnd : 0) > 0) {
        virtualizer.cancelScroll();
        setFollowingLatest(false);
        revealing.current = options.behavior === "smooth" && toEnd + above >= 24;
      }
      e.target.scrollIntoView?.(options);
    });
    useEffect(() => {
      const log = logRef.current;
      if (!log) return;
      const onReveal = (e: Event) => reveal(e);
      log.addEventListener(REVEAL_IN_LOG, onReveal);
      return () => log.removeEventListener(REVEAL_IN_LOG, onReveal);
    }, []);
    // Voice mode's caption above the composer grows as they talk and makes
    // the log shorter: a log that was at its end stays there. With find open
    // a match that was in view stays in view instead; one they scrolled away
    // from stays where they left it.
    const logHeight = useRef(0);
    const keepAtEnd = useEffectEvent(() => {
      const log = logRef.current;
      const shrunk = log ? logHeight.current - log.clientHeight : 0;
      if (log) logHeight.current = log.clientHeight;
      if (findOpen) {
        const row = log && findRow(log, current);
        if (row && log && wasInView(row, log, shrunk)) row.scrollIntoView?.({ block: "nearest" });
      } else if (followingRef.current) {
        scheduleFollowSnap();
      }
    });
    useLayoutEffect(() => keepAtEnd(), [captionKey]);

    return (
      <>
        {/* Focusable so the keyboard can scroll a long conversation. */}
        <div
          ref={logRef}
          className="log"
          role="log"
          aria-live="polite"
          tabIndex={0}
          onWheel={() => {
            revealing.current = false;
            userScrollAt.current = performance.now();
          }}
          onTouchMove={() => {
            revealing.current = false;
            userScrollAt.current = performance.now();
          }}
          onScroll={(e) => {
            const el = e.currentTarget;
            // A wheel or touch scroll counts even mid-snap: the settle frames
            // must not swallow it and pull the log back to its end.
            if (snapping.current && !userScrolledJustNow()) return;
            if (el.clientHeight === 0 && el.scrollHeight === 0) return;
            const shrank = lastLogHeight.current > 0 && el.clientHeight < lastLogHeight.current;
            lastLogHeight.current = el.clientHeight;
            if (shrank && followingRef.current) {
              runFollowSnap();
              return;
            }
            const atEnd = atLogEnd(el);
            if (revealing.current && atEnd) return;
            revealing.current = false;
            logAtEnd.current = atEnd;
            if (atEnd) {
              if (!followingRef.current) setFollowingLatest(true);
              return;
            }
            // Only a real user scroll un-pins; content growth re-snaps instead.
            if (userScrolledJustNow()) {
              setFollowingLatest(false);
            } else if (followingRef.current) {
              runFollowSnap();
            }
          }}
        >
          {leading}
          {virtualRows.length > 0 && (
            <div className="log-virtual-list" style={{ height: `${virtualTotalSize}px` }}>
              {virtualItems.map((virtualRow) => {
                const row = virtualRows[virtualRow.index];
                if (!row) return null;
                const lastRow = virtualRow.index === virtualRows.length - 1;
                return (
                  <div
                    key={row.key}
                    ref={virtualizer.measureElement}
                    data-index={virtualRow.index}
                    data-est-size={virtualRow.size}
                    data-last={lastRow ? "true" : undefined}
                    className="log-virtual-row"
                    style={{ transform: `translateY(${virtualRow.start}px)` }}
                  >
                    {renderRow(row, lastRow)}
                  </div>
                );
              })}
            </div>
          )}
          {trailing}
          <div ref={endRef} data-log-end="" />
        </div>
        {!following && (items.length > 0 || busy) && (
          <button
            type="button"
            className="jump-latest"
            onClick={() => {
              setFollowingLatest(true);
              runFollowSnap();
            }}
          >
            {jumpLatestLabel}
          </button>
        )}
      </>
    );
  },
);
