import { act, render, screen, waitFor } from "@testing-library/react";
import { createRef, useRef, type RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  flattenGroups,
  findItemIndex,
  itemCount,
  laneCount,
  shouldVirtualize,
  VIRTUALIZE_THRESHOLD,
} from "./flattenGroups";
import { VirtualGrid, useLaneCount } from "./VirtualGrid";
import { pageShellOf, scrollMarginOf } from "./scrollParent";
import { VirtualList, type VirtualListHandle } from "./VirtualList";

type ResizeCb = (entries: ResizeObserverEntry[]) => void;

describe("virtual-list flattenGroups", () => {
  it("produces header and item rows with setSize and posInSet", () => {
    const rows = flattenGroups(
      [
        { key: "a", label: "Group A", items: ["one", "two"] },
        { key: "b", label: "Group B", items: ["three"] },
      ],
      (item, index) => `item-${index}-${item}`,
    );

    expect(rows.map((r) => r.type)).toEqual(["header", "item", "item", "header", "item"]);
    const firstItem = rows[1];
    const secondItem = rows[2];
    const thirdItem = rows[4];
    expect(firstItem?.type === "item" && firstItem.setSize).toBe(2);
    expect(firstItem?.type === "item" && firstItem.posInSet).toBe(1);
    expect(firstItem?.type === "item" && firstItem.itemIndex).toBe(0);
    expect(secondItem?.type === "item" && secondItem.posInSet).toBe(2);
    expect(thirdItem?.type === "item" && thirdItem.setSize).toBe(1);
    expect(thirdItem?.type === "item" && thirdItem.posInSet).toBe(1);
    expect(thirdItem?.type === "item" && thirdItem.itemIndex).toBe(2);
    expect(itemCount(rows)).toBe(3);
  });

  it("findItemIndex returns the flat row index of the first matching item", () => {
    const rows = flattenGroups(
      [{ key: "g", label: "G", items: [{ id: 1 }, { id: 2 }] }],
      (item) => `k-${item.id}`,
    );
    const idx = findItemIndex(rows, (item) => item.id === 2);
    expect(idx).toBe(2);
  });
});

describe("page-shell scroll parent", () => {
  it("finds the nearest page-shell and measures scroll margin", () => {
    const shell = document.createElement("div");
    shell.className = "page-shell";
    const list = document.createElement("div");
    shell.append(list);
    document.body.append(shell);
    Object.defineProperty(shell, "scrollTop", { value: 12, configurable: true });
    list.getBoundingClientRect = () =>
      ({ top: 80, left: 0, width: 100, height: 40, right: 100, bottom: 120, x: 0, y: 80, toJSON: () => ({}) }) as DOMRect;
    shell.getBoundingClientRect = () =>
      ({ top: 40, left: 0, width: 100, height: 400, right: 100, bottom: 440, x: 0, y: 40, toJSON: () => ({}) }) as DOMRect;

    expect(pageShellOf(list)).toBe(shell);
    expect(scrollMarginOf(list, shell)).toBe(52);

    shell.remove();
  });
});

describe("shouldVirtualize and laneCount", () => {
  it("respects the virtualization threshold", () => {
    expect(VIRTUALIZE_THRESHOLD).toBe(48);
    expect(shouldVirtualize(47)).toBe(false);
    expect(shouldVirtualize(48)).toBe(true);
    expect(shouldVirtualize(100)).toBe(true);
  });

  it("computes lane count for common widths with min width 340", () => {
    expect(laneCount(1280, 340)).toBe(3);
    expect(laneCount(3440, 340)).toBe(9);
  });
});

describe("VirtualList", () => {
  let resizeCallbacks: ResizeCb[] = [];
  let clientHeightOverride = 400;
  let scrollTopValue = 0;
  const origClientHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
  const origScrollHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollHeight");
  const origScrollTopDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollTop");

  beforeEach(() => {
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      cb(performance.now());
      return 1;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});
    resizeCallbacks = [];
    clientHeightOverride = 400;
    scrollTopValue = 0;
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      get() {
        return this.dataset?.scrollViewport === "true" ? clientHeightOverride : (this as HTMLElement).offsetHeight || 0;
      },
      configurable: true,
    });
    Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
      get() {
        if (this.dataset?.scrollViewport !== "true") return 0;
        const inner = this.querySelector(".virtual-list-spacer") as HTMLElement | null;
        return inner ? Math.max(clientHeightOverride, Number.parseInt(inner.style.height || "0", 10)) : clientHeightOverride;
      },
      configurable: true,
    });
    Object.defineProperty(HTMLElement.prototype, "scrollTop", {
      get() {
        return this.dataset?.scrollViewport === "true" ? scrollTopValue : 0;
      },
      set(value: number) {
        if (this.dataset?.scrollViewport === "true") scrollTopValue = value;
      },
      configurable: true,
    });
    class MockResizeObserver {
      constructor(cb: ResizeCb) {
        resizeCallbacks.push(cb);
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal("ResizeObserver", MockResizeObserver);
  });

  afterEach(() => {
    if (origClientHeightDesc) {
      Object.defineProperty(HTMLElement.prototype, "clientHeight", origClientHeightDesc);
    }
    if (origScrollHeightDesc) {
      Object.defineProperty(HTMLElement.prototype, "scrollHeight", origScrollHeightDesc);
    }
    if (origScrollTopDesc) {
      Object.defineProperty(HTMLElement.prototype, "scrollTop", origScrollTopDesc);
    }
    vi.unstubAllGlobals();
  });

  it("mounts a bounded DOM window for 100 virtual rows and scrollToIndex reveals far items", async () => {
    const items = Array.from({ length: 100 }, (_, i) => ({ id: i, label: `row-${i}` }));
    const rows = flattenGroups([{ key: "all", label: "All", items }], (item) => `k-${item.id}`);
    const listRef = createRef<VirtualListHandle>();

    function ScrollListHarness({
      listRef: handleRef,
    }: {
      listRef: RefObject<VirtualListHandle | null>;
    }) {
      const scrollRef = useRef<HTMLDivElement>(null);
      return (
        <div ref={scrollRef} data-scroll-viewport="true" style={{ height: 400, overflow: "auto" }}>
          <VirtualList
            ref={handleRef}
            rows={rows}
            forceVirtual
            estimateSize={() => 48}
            getScrollElement={() => scrollRef.current}
            renderRow={(row) =>
              row.type === "header" ? (
                <h3>{row.label}</h3>
              ) : (
                <span>{row.item.label}</span>
              )
            }
          />
        </div>
      );
    }

    const { container } = render(<ScrollListHarness listRef={listRef} />);

    act(() => {
      for (const cb of resizeCallbacks) cb([]);
    });

    await screen.findByText("row-0");

    const itemNodes = container.querySelectorAll("[data-item-key]");
    expect(itemNodes.length).toBeGreaterThan(0);
    expect(itemNodes.length).toBeLessThan(100);
    expect(screen.queryByText("row-99")).toBeNull();

    const farIndex = findItemIndex(rows, (item) => item.id === 99);
    expect(farIndex).toBeGreaterThan(0);
    expect(listRef.current).not.toBeNull();
    act(() => {
      listRef.current?.scrollToIndex(farIndex);
    });
    act(() => {
      for (const cb of resizeCallbacks) cb([]);
    });

    await waitFor(() => {
      expect(screen.getByText("row-99")).toBeTruthy();
    });
  });
});

describe("VirtualGrid useLaneCount", () => {
  let resizeCallbacks: ResizeCb[] = [];

  beforeEach(() => {
    resizeCallbacks = [];
    class MockResizeObserver {
      constructor(cb: ResizeCb) {
        resizeCallbacks.push(cb);
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal("ResizeObserver", MockResizeObserver);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("updates lane count when container width changes", () => {
    function Probe({ width }: { width: number }) {
      const ref = createRef<HTMLDivElement>();
      const lanes = useLaneCount(ref, 340, 16);
      return (
        <div ref={ref} data-testid="grid-host" style={{ width }} data-lanes={lanes}>
          lanes={lanes}
        </div>
      );
    }

    Object.defineProperty(HTMLElement.prototype, "clientWidth", {
      get() {
        const w = this.style?.width;
        if (w?.endsWith("px")) return Number.parseInt(w, 10);
        return 1280;
      },
      configurable: true,
    });

    const { rerender } = render(<Probe width={1280} />);
    act(() => {
      for (const cb of resizeCallbacks) cb([]);
    });
    expect(screen.getByTestId("grid-host").getAttribute("data-lanes")).toBe("3");

    rerender(<Probe width={3440} />);
    act(() => {
      for (const cb of resizeCallbacks) cb([]);
    });
    expect(screen.getByTestId("grid-host").getAttribute("data-lanes")).toBe("9");
  });
});

describe("VirtualGrid rendering", () => {
  let resizeCallbacks: ResizeCb[] = [];

  beforeEach(() => {
    resizeCallbacks = [];
    class MockResizeObserver {
      constructor(cb: ResizeCb) {
        resizeCallbacks.push(cb);
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal("ResizeObserver", MockResizeObserver);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("exposes grid role and rowcount for virtualized cells", () => {
    const items = Array.from({ length: 60 }, (_, i) => ({ id: i }));
    const scrollRef = createRef<HTMLDivElement>();
    Object.defineProperty(HTMLElement.prototype, "clientWidth", {
      get() {
        return 1280;
      },
      configurable: true,
    });

    render(
      <div ref={scrollRef} data-scroll-viewport="true" style={{ height: 400, overflow: "auto" }}>
        <VirtualGrid
          items={items}
          itemKey={(item) => `cell-${item.id}`}
          minItemWidthPx={340}
          forceVirtual
          estimateSize={() => 100}
          getScrollElement={() => scrollRef.current}
          renderItem={(item) => <span>tile-{item.id}</span>}
          ariaLabel="Tiles"
        />
      </div>,
    );

    act(() => {
      for (const cb of resizeCallbacks) cb([]);
    });

    const grid = screen.getByRole("grid", { name: "Tiles" });
    expect(grid.getAttribute("aria-rowcount")).toBe("20");
    const cells = document.querySelectorAll("[role='gridcell']");
    expect(cells.length).toBeGreaterThan(0);
    expect(cells.length).toBeLessThan(60);
  });
});