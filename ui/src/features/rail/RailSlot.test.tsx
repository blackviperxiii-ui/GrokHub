import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { RailProvider, useRailSlot } from "./RailContext";
import { HOVER_EXPAND_DEBOUNCE_MS, type RailValue } from "./railLayout";

function DemoCard({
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
      {!slot.placement.omitFiller && <span data-testid={`${id}-filler`}>Extra details</span>}
      <button type="button">Action</button>
    </section>
  );
}

describe("RailProvider + useRailSlot", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("debounces hover expansion (~120ms) and expands immediately on keyboard focus", () => {
    render(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 220 }}>
        <DemoCard id="a" priority={0} value="core" label="Card A" />
        <DemoCard id="b" priority={1} value="core" label="Card B" />
      </RailProvider>,
    );

    const cardA = screen.getByRole("region", { name: "Card A" });
    const cardB = screen.getByRole("region", { name: "Card B" });
    expect(cardA.getAttribute("data-rail-mode")).toBe("compact");
    expect(cardB.getAttribute("data-rail-mode")).toBe("compact");

    fireEvent.mouseEnter(cardB);
    act(() => {
      vi.advanceTimersByTime(HOVER_EXPAND_DEBOUNCE_MS - 20);
    });
    expect(cardB.getAttribute("data-rail-mode")).toBe("compact");

    act(() => {
      vi.advanceTimersByTime(25);
    });
    expect(cardB.getAttribute("data-rail-mode")).toBe("expanded");

    fireEvent.focus(cardA.querySelector("button")!);
    expect(cardA.getAttribute("data-rail-mode")).toBe("expanded");
    expect(cardB.getAttribute("data-rail-mode")).toBe("compact");
  });

  it("drops filler cards and suppresses inner filler rows when vertical room is tight", () => {
    render(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 190 }}>
        <DemoCard id="core1" priority={0} value="core" label="Core 1" />
        <DemoCard id="core2" priority={1} value="core" label="Core 2" />
        <DemoCard id="filler1" priority={2} value="filler" label="Filler 1" />
      </RailProvider>,
    );

    expect(screen.getByRole("region", { name: "Core 1" })).toBeVisible();
    expect(screen.getByRole("region", { name: "Core 2" })).toBeVisible();
    expect(screen.queryByRole("region", { name: "Filler 1" })).toBeNull();
    expect(screen.queryByTestId("core1-filler")).toBeNull();
  });

  it("collapses all cards below 180px width and compacts cleanly at 180px", () => {
    const { rerender } = render(
      <RailProvider className="chat-side" bounds={{ width: 180, height: 500 }}>
        <DemoCard id="core1" priority={0} value="core" label="Core 1" />
      </RailProvider>,
    );
    const card = screen.getByRole("region", { name: "Core 1" });
    expect(card.getAttribute("data-rail-narrow")).toBe("true");

    rerender(
      <RailProvider className="chat-side" bounds={{ width: 160, height: 500 }}>
        <DemoCard id="core1" priority={0} value="core" label="Core 1" />
      </RailProvider>,
    );
    expect(screen.queryByRole("region", { name: "Core 1" })).toBeNull();
  });
});
