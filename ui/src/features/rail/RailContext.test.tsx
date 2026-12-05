import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  RailProvider,
  useMaybeRail,
  useRailSlot,
} from "./RailContext";
import { HOVER_EXPAND_DEBOUNCE_MS, RAIL_MIN_WIDTH, type RailValue } from "./railLayout";

function Probe({
  id,
  priority,
  value,
  hasContent = true,
  label,
}: {
  id: string;
  priority: number;
  value: RailValue;
  hasContent?: boolean;
  label: string;
}) {
  const slot = useRailSlot({
    id,
    priority,
    value,
    hasContent,
    minHeight: 80,
    maxHeight: 220,
  });
  if (!slot.visible) return null;
  return (
    <section aria-label={label} {...slot.slotProps}>
      <h4>{label}</h4>
      <button type="button">Action</button>
    </section>
  );
}

function MaybeProbe() {
  const ctx = useMaybeRail();
  return <p data-testid="maybe">{ctx ? `bounds:${ctx.bounds.width}x${ctx.bounds.height}` : "null"}</p>;
}

describe("RailContext", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("useMaybeRail is null outside a provider and reports bounds inside one", () => {
    const { rerender } = render(<MaybeProbe />);
    expect(screen.getByTestId("maybe")).toHaveTextContent("null");

    rerender(
      <RailProvider bounds={{ width: 320, height: 480 }} ariaLabel="Side rail">
        <MaybeProbe />
      </RailProvider>,
    );
    expect(screen.getByTestId("maybe")).toHaveTextContent("bounds:320x480");
    expect(screen.getByLabelText("Side rail")).toHaveAttribute("data-rail-narrow", "false");
  });

  it("registers cards and expands only the focused card immediately", () => {
    render(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 240 }}>
        <Probe id="a" priority={0} value="core" label="Card A" />
        <Probe id="b" priority={1} value="core" label="Card B" />
      </RailProvider>,
    );

    const cardA = screen.getByRole("region", { name: "Card A" });
    const cardB = screen.getByRole("region", { name: "Card B" });
    expect(cardA.getAttribute("data-rail-mode")).toBe("compact");
    expect(cardB.getAttribute("data-rail-mode")).toBe("compact");
    expect(cardA.getAttribute("data-rail-card")).toBe("a");

    fireEvent.focus(cardB.querySelector("button")!);
    expect(cardB.getAttribute("data-rail-mode")).toBe("expanded");
    expect(cardA.getAttribute("data-rail-mode")).toBe("compact");
  });

  it("debounces hover expand at the literal HOVER_EXPAND_DEBOUNCE_MS", () => {
    render(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 240 }}>
        <Probe id="a" priority={0} value="core" label="Card A" />
        <Probe id="b" priority={1} value="core" label="Card B" />
      </RailProvider>,
    );

    const cardB = screen.getByRole("region", { name: "Card B" });
    fireEvent.mouseEnter(cardB);
    act(() => {
      vi.advanceTimersByTime(HOVER_EXPAND_DEBOUNCE_MS - 20);
    });
    expect(cardB.getAttribute("data-rail-mode")).toBe("compact");

    act(() => {
      vi.advanceTimersByTime(25);
    });
    expect(cardB.getAttribute("data-rail-mode")).toBe("expanded");
  });

  it("hides cards when the rail is narrower than RAIL_MIN_WIDTH", () => {
    const { rerender } = render(
      <RailProvider bounds={{ width: RAIL_MIN_WIDTH, height: 400 }}>
        <Probe id="core" priority={0} value="core" label="Core" />
      </RailProvider>,
    );
    expect(screen.getByRole("region", { name: "Core" })).toHaveAttribute(
      "data-rail-narrow",
      "true",
    );

    rerender(
      <RailProvider bounds={{ width: RAIL_MIN_WIDTH - 1, height: 400 }}>
        <Probe id="core" priority={0} value="core" label="Core" />
      </RailProvider>,
    );
    expect(screen.queryByRole("region", { name: "Core" })).toBeNull();
  });
});
