import { describe, expect, it } from "vitest";
import {
  RAIL_GAP,
  RAIL_MIN_WIDTH,
  RAIL_WIDE_WIDTH,
  layoutRail,
  type RailCardSpec,
} from "./railLayout";

const CARDS: RailCardSpec[] = [
  { id: "needs-you", priority: 0, value: "critical", hasContent: true, minHeight: 80, maxHeight: 160 },
  { id: "objectives", priority: 1, value: "core", hasContent: true, minHeight: 96, maxHeight: 240, narrowMinHeight: 84 },
  { id: "pc", priority: 2, value: "core", hasContent: true, minHeight: 88, maxHeight: 180, narrowMinHeight: 72 },
  { id: "pulse", priority: 3, value: "filler", hasContent: true, minHeight: 88, maxHeight: 200, narrowMinHeight: 72 },
];

describe("layoutRail", () => {
  it("hides all cards below RAIL_MIN_WIDTH (180px)", () => {
    const out = layoutRail(CARDS, { width: RAIL_MIN_WIDTH - 1, height: 900 });
    expect(Object.values(out).every((p) => !p.visible && p.mode === "hidden")).toBe(true);
  });

  it("lays out compact narrow cards at 180px width without dropping active core cards when height fits", () => {
    const out = layoutRail(CARDS, { width: 180, height: 600 });
    expect(out["needs-you"].visible).toBe(true);
    expect(out["needs-you"].narrow).toBe(true);
    expect(out.objectives.visible).toBe(true);
    expect(out.pc.visible).toBe(true);
    expect(out.pulse.visible).toBe(true);
  });

  it("drops filler first and sets omitFiller under tight vertical height, never overflowing bounds.height", () => {
    const bounds = { width: RAIL_WIDE_WIDTH, height: 300 };
    const out = layoutRail(CARDS, bounds);
    // 80 + 12 + 96 + 12 + 88 = 288 <= 300; adding pulse (12 + 88 = 100) would exceed 300.
    expect(out["needs-you"].visible).toBe(true);
    expect(out.objectives.visible).toBe(true);
    expect(out.pc.visible).toBe(true);
    expect(out.pulse.visible).toBe(false);
    expect(out.objectives.omitFiller).toBe(true);

    const visible = Object.values(out).filter((p) => p.visible);
    const totalUsed =
      visible.reduce((acc, p) => acc + p.height, 0) + RAIL_GAP * Math.max(0, visible.length - 1);
    expect(totalUsed).toBeLessThanOrEqual(bounds.height);
  });

  it("never allocates slots to cards with hasContent: false", () => {
    const cards: RailCardSpec[] = [
      { id: "objectives", priority: 1, value: "core", hasContent: false, minHeight: 96, maxHeight: 240 },
      { id: "pc", priority: 2, value: "core", hasContent: true, minHeight: 88, maxHeight: 180 },
    ];
    const out = layoutRail(cards, { width: RAIL_WIDE_WIDTH, height: 900 });
    expect(out.objectives.visible).toBe(false);
    expect(out.objectives.mode).toBe("hidden");
    expect(out.pc.visible).toBe(true);
    expect(out.pc.mode).toBe("expanded");
  });

  it("expands expandedId cleanly up to maxHeight while compressing peers within total height", () => {
    const bounds = { width: RAIL_WIDE_WIDTH, height: 340 };
    const out = layoutRail(CARDS, bounds, "objectives");
    expect(out.objectives.visible).toBe(true);
    expect(out.objectives.mode).toBe("expanded");
    expect(out.objectives.height).toBeGreaterThan(out.objectives.height === 0 ? 0 : 96);
    expect(out["needs-you"].mode).toBe("compact");
    expect(out.pc.mode).toBe("compact");

    const visible = Object.values(out).filter((p) => p.visible);
    const totalUsed =
      visible.reduce((acc, p) => acc + p.height, 0) + RAIL_GAP * Math.max(0, visible.length - 1);
    expect(totalUsed).toBeLessThanOrEqual(bounds.height);
  });
});
