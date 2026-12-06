import { describe, expect, it } from "vitest";
import type { FleetRow, FleetUsage } from "../../api";
import { detectCodingPlans, hasManualRowActivity } from "./detectedTools";

const EMPTY_CURSOR: FleetRow = {
  id: "cursor",
  windowPct: null,
  windowResetsAtMs: null,
  periodPct: null,
  periodResetsAtMs: null,
  updatedAt: 0,
};

const EMPTY_AGY: FleetRow = {
  id: "antigravity",
  windowPct: null,
  windowResetsAtMs: null,
  periodPct: null,
  periodResetsAtMs: null,
  updatedAt: 0,
};

const SAMPLE_USAGE: FleetUsage = {
  claude: {
    window: { input: 100, output: 50, cacheWrite: 0, cacheRead: 0 },
    windowResetsAtMs: null,
    windowRolling: false,
    week: { input: 100, output: 50, cacheWrite: 0, cacheRead: 0 },
    lastAtMs: 1_000,
  },
  grok: null,
};

describe("detectCodingPlans", () => {
  it("hides every plan on a fresh install with no detected tools", () => {
    expect(hasManualRowActivity(EMPTY_CURSOR)).toBe(false);
    const out = detectCodingPlans({
      usage: { claude: null, grok: null },
      rows: [EMPTY_CURSOR, EMPTY_AGY],
    });
    expect(out.any).toBe(false);
    expect(out.count).toBe(0);
    expect(out.visibleRows).toEqual([]);
  });

  it("shows only the matching detected tools and supports external presence flags", () => {
    const filledCursor: FleetRow = { ...EMPTY_CURSOR, windowPct: 35, updatedAt: 10_000 };
    const out = detectCodingPlans({
      usage: SAMPLE_USAGE,
      rows: [filledCursor, EMPTY_AGY],
      installed: { antigravity: true },
    });
    expect(out.claude).toBe(true);
    expect(out.grok).toBe(false);
    expect(out.cursor).toBe(true);
    expect(out.antigravity).toBe(true);
    expect(out.count).toBe(3);
    expect(out.visibleRows.map((r) => r.id)).toEqual(["cursor", "antigravity"]);
  });
});
