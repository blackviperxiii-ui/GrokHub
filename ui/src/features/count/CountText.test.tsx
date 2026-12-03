import "@testing-library/jest-dom/vitest";
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Xp } from "../../api";
import { UsageMeter, UsageRing } from "../../Progress";
import { XpBar } from "../../xp";
import { usedOf } from "../../Fleet";
import { CountText } from "./CountText";
import { COUNT_MS } from "./useCountTo";

const xp = (n: number): Xp => ({
  level: 3,
  title: "Rookie",
  xp: n,
  nextLevelXp: 1500,
  frac: 0.1,
  today: 0,
  week: { days: [], today: 0, active: 0, target: 0, inARow: 0, played: 0, freezes: 0 },
});

function readPct(el: Element | null): number {
  return Number((el?.textContent ?? "").replace("%", ""));
}

function stubReducedMedia(matches: boolean) {
  vi.stubGlobal(
    "matchMedia",
    vi.fn().mockImplementation((query: string) => ({
      matches: matches && query.includes("prefers-reduced-motion"),
      media: query,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    })),
  );
}

beforeEach(() => {
  vi.useFakeTimers();
  stubReducedMedia(false);
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  delete document.documentElement.dataset.reduceMotion;
});

describe("CountText", () => {
  it("shows the first value at once and counts through in-between values to the new one", () => {
    const { rerender, container } = render(<CountText value={25} format={(n) => `${n}%`} />);
    expect(container).toHaveTextContent("25%");

    rerender(<CountText value={90} format={(n) => `${n}%`} />);
    act(() => {
      vi.advanceTimersByTime(COUNT_MS / 2);
    });
    const mid = readPct(container);
    expect(mid).toBeGreaterThan(25);
    expect(mid).toBeLessThan(90);

    act(() => {
      vi.advanceTimersByTime(COUNT_MS);
    });
    expect(container).toHaveTextContent("90%");
  });

  it("retargets from where it is when the value changes mid-count", () => {
    const { rerender, container } = render(<CountText value={0} />);
    rerender(<CountText value={100} />);
    act(() => {
      vi.advanceTimersByTime(COUNT_MS / 2);
    });
    const mid = Number(container.textContent);
    expect(mid).toBeGreaterThan(0);
    rerender(<CountText value={10} />);
    act(() => {
      vi.advanceTimersByTime(COUNT_MS * 2);
    });
    expect(container).toHaveTextContent("10");
  });

  it("jumps to the end value with no timer under prefers-reduced-motion", () => {
    stubReducedMedia(true);
    const { rerender, container } = render(<CountText value={25} format={(n) => `${n}%`} />);
    rerender(<CountText value={90} format={(n) => `${n}%`} />);
    expect(container).toHaveTextContent("90%");
    expect(vi.getTimerCount()).toBe(0);
  });

  it("jumps to the end value with no timer under data-reduce-motion", () => {
    document.documentElement.dataset.reduceMotion = "true";
    const { rerender, container } = render(<CountText value={10} />);
    rerender(<CountText value={80} />);
    expect(container).toHaveTextContent("80");
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("Fleet usage counts", () => {
  it("counts a Grok ring from 25% to 90% and ends on the literal 90% with the ring filled to usedOf", () => {
    const from = usedOf(750, 1000)!;
    const to = usedOf(100, 1000)!;
    expect(from).toBe(0.25);
    expect(to).toBe(0.9);
    const { rerender, container } = render(<UsageRing frac={from} label="Grok requests used" />);
    const pct = () => container.querySelector(".usage-ring-pct");
    expect(pct()).toHaveTextContent("25%");

    rerender(<UsageRing frac={to} label="Grok requests used" />);
    const ring = screen.getByRole("progressbar", { name: "Grok requests used" });
    expect(ring).toHaveAttribute("aria-valuenow", "90");
    act(() => {
      vi.advanceTimersByTime(COUNT_MS / 2);
    });
    expect(readPct(pct())).toBeGreaterThan(25);
    expect(readPct(pct())).toBeLessThan(90);

    act(() => {
      vi.advanceTimersByTime(COUNT_MS);
    });
    expect(pct()).toHaveTextContent("90%");
    const circumference = 2 * Math.PI * 15.5;
    const fill = container.querySelector(".usage-ring-fill");
    expect(Number(fill?.getAttribute("stroke-dashoffset"))).toBeCloseTo(circumference * 0.1, 5);
  });

  it("counts the meter ring too, and snaps to 90% under reduced motion", () => {
    document.documentElement.dataset.reduceMotion = "true";
    const { rerender, container } = render(<UsageMeter frac={0.25} label="Grok tokens used" />);
    expect(container.querySelector(".usage-ring-pct")).toHaveTextContent("25%");
    rerender(<UsageMeter frac={0.9} label="Grok tokens used" />);
    expect(container.querySelector(".usage-ring-pct")).toHaveTextContent("90%");
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("Home XP count", () => {
  it("counts the XP amount to its new value and keeps the progressbar at the end state", () => {
    const { rerender, container } = render(<XpBar xp={xp(10)} />);
    const amount = () => container.querySelector(".xp-amount");
    expect(amount()).toHaveTextContent("10 XP");

    rerender(<XpBar xp={xp(1240)} />);
    act(() => {
      vi.advanceTimersByTime(COUNT_MS / 2);
    });
    const mid = Number((amount()?.textContent ?? "").replace(/[^0-9]/g, ""));
    expect(mid).toBeGreaterThan(10);
    expect(mid).toBeLessThan(1240);

    act(() => {
      vi.advanceTimersByTime(COUNT_MS);
    });
    expect(amount()).toHaveTextContent("1,240 XP");
  });

  it("shows the full XP line at once under reduced motion", () => {
    document.documentElement.dataset.reduceMotion = "true";
    const { rerender, container } = render(<XpBar xp={xp(10)} full />);
    rerender(<XpBar xp={xp(80)} full />);
    expect(container.querySelector(".xp-amount")).toHaveTextContent("80 / 1,500 XP");
    expect(vi.getTimerCount()).toBe(0);
  });
});
