import { beforeEach, describe, expect, it } from "vitest";
import type { FleetRow, FleetUsage } from "../../api";
import {
  BLENDER_MISSING_NOTE,
  blenderStatusLine,
  blenderVersionSupported,
  cleaveStatusLine,
  detectCodingPlans,
  detectDeveloperSettings,
  hasManualRowActivity,
  loadCodeTabOpened,
  loadShowDeveloperSettings,
  markCodeTabOpened,
  parseBlenderStatus,
  resetDeveloperSettingsFlags,
  saveShowDeveloperSettings,
} from "./detectedTools";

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

describe("parseBlenderStatus", () => {
  it("treats a missing or empty payload as Blender not installed", () => {
    expect(parseBlenderStatus(null)).toEqual({
      kind: "missing",
      note: "Blender status could not be read.",
    });
    expect(parseBlenderStatus({ found: false })).toEqual({
      kind: "missing",
      note: BLENDER_MISSING_NOTE,
    });
    expect(parseBlenderStatus({ found: true })).toEqual({
      kind: "missing",
      note: BLENDER_MISSING_NOTE,
    });
  });

  it("shows version, supported range, and live or idle bridge", () => {
    expect(blenderVersionSupported("4.2.3")).toBe(true);
    expect(blenderVersionSupported("5.2.0")).toBe(true);
    expect(blenderVersionSupported("4.1.1")).toBe(false);
    expect(blenderVersionSupported("5.3.0")).toBe(false);

    const live = parseBlenderStatus({
      found: true,
      version: "4.2.3",
      bridge: "live",
      cleaveInstalled: false,
    });
    expect(live).toEqual({
      kind: "found",
      version: "4.2.3",
      supported: true,
      bridge: "live",
      cleaveInstalled: false,
    });
    expect(blenderStatusLine(live)).toBe("Blender 4.2.3. Bridge live.");
    expect(cleaveStatusLine(live)).toBe(
      "Optional 3D splitting add-on is not installed. Nyx Agent never buys add-ons.",
    );
    expect(cleaveStatusLine(live)).not.toContain("Cleave");

    const idle = parseBlenderStatus({ version: "5.1.0", bridge: "idle", cleaveInstalled: true });
    expect(blenderStatusLine(idle)).toBe("Blender 5.1.0. Bridge idle.");
    expect(cleaveStatusLine(idle)).toBe(
      "Optional 3D splitting add-on is installed. Nyx Agent never buys add-ons.",
    );
    expect(cleaveStatusLine(idle)).not.toContain("Cleave");

    const old = parseBlenderStatus({ version: "3.6.0" });
    expect(blenderStatusLine(old)).toBe("Blender 3.6.0 is outside 4.2–5.2. Bridge idle.");
  });
});

describe("detectDeveloperSettings", () => {
  beforeEach(() => {
    resetDeveloperSettingsFlags();
  });

  it("stays false in fresh state and becomes true when a project exists, project chat opens, or toggle is on", () => {
    expect(detectDeveloperSettings({})).toBe(false);
    expect(detectDeveloperSettings({ codeProjectsCount: 0, codeTabOpened: false, showDeveloper: false })).toBe(false);
    expect(detectDeveloperSettings({ codeProjectsCount: 1 })).toBe(true);
    expect(detectDeveloperSettings({ codeTabOpened: true })).toBe(true);
    expect(detectDeveloperSettings({ showDeveloper: true })).toBe(true);
  });

  it("persists show-developer and code-tab-opened flags and resets cleanly", () => {
    expect(loadShowDeveloperSettings()).toBe(false);
    expect(loadCodeTabOpened()).toBe(false);

    saveShowDeveloperSettings(true);
    expect(loadShowDeveloperSettings()).toBe(true);

    markCodeTabOpened();
    expect(loadCodeTabOpened()).toBe(true);

    resetDeveloperSettingsFlags();
    expect(loadShowDeveloperSettings()).toBe(false);
    expect(loadCodeTabOpened()).toBe(false);
  });
});
