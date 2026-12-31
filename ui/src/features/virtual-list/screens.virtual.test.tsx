import { act, render, screen, waitFor } from "@testing-library/react";
import { createRef, useRef, type RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flattenGroups, VIRTUALIZE_THRESHOLD, type VirtualListGroup } from "./flattenGroups";
import { VirtualList, type VirtualListHandle } from "./VirtualList";

type Row = { id: string; text: string };

function memoryGroups(count: number): VirtualListGroup<Row>[] {
  const items = Array.from({ length: count }, (_, i) => ({
    id: `row-${i}`,
    text: `Fact number ${i}`,
  }));
  return [{ key: "about", label: "About you", items }];
}

type ResizeCb = (entries: ResizeObserverEntry[]) => void;

describe("screen-style personal list virtualization", () => {
  let resizeCallbacks: ResizeCb[] = [];
  let clientHeightOverride = 400;
  let scrollTopValue = 0;
  const origClientHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
  const origScrollHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollHeight");
  const origScrollTopDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollTop");

  beforeEach(() => {
    resizeCallbacks = [];
    clientHeightOverride = 400;
    scrollTopValue = 0;
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      cb(performance.now());
      return 1;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      get() {
        return this.dataset?.scrollViewport === "true"
          ? clientHeightOverride
          : (this as HTMLElement).offsetHeight || 0;
      },
      configurable: true,
    });
    Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
      get() {
        if (this.dataset?.scrollViewport !== "true") return 0;
        const inner = this.querySelector(".virtual-list-spacer") as HTMLElement | null;
        return inner
          ? Math.max(clientHeightOverride, Number.parseInt(inner.style.height || "0", 10))
          : clientHeightOverride;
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

  it("renders a bounded virtual window for memory-sized personal lists", async () => {
    expect(VIRTUALIZE_THRESHOLD).toBe(48);
    const count = VIRTUALIZE_THRESHOLD + 12;
    const rows = flattenGroups(memoryGroups(count), (row) => row.id);
    const listRef = createRef<VirtualListHandle>();

    function Harness({ listRef: handleRef }: { listRef: RefObject<VirtualListHandle | null> }) {
      const scrollRef = useRef<HTMLDivElement>(null);
      return (
        <div ref={scrollRef} data-scroll-viewport="true" style={{ height: 400, overflow: "auto" }}>
          <VirtualList
            ref={handleRef}
            rows={rows}
            forceVirtual
            estimateSize={() => 120}
            getScrollElement={() => scrollRef.current}
            renderRow={(row) =>
              row.type === "header" ? (
                <h3>{row.label}</h3>
              ) : (
                <li className="card memory-card">
                  <p className="memory-card-context">{row.item.text}</p>
                </li>
              )
            }
          />
        </div>
      );
    }

    const { container } = render(<Harness listRef={listRef} />);
    act(() => {
      for (const cb of resizeCallbacks) cb([]);
    });

    await screen.findByText("Fact number 0");

    const virtualRows = container.querySelectorAll(".virtual-list-row");
    expect(virtualRows.length).toBeGreaterThan(0);
    expect(virtualRows.length).toBeLessThan(count);
    expect(screen.queryByText(`Fact number ${count - 1}`)).toBeNull();

    act(() => {
      listRef.current?.scrollToItemKey(`row-${count - 1}`);
    });
    act(() => {
      for (const cb of resizeCallbacks) cb([]);
    });

    await waitFor(() => {
      expect(screen.getByText(`Fact number ${count - 1}`)).toBeTruthy();
    });
  });
});