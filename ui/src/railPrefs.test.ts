import { afterEach, describe, expect, it } from "vitest";
import type { Capabilities } from "./api";
import { railSections, railViews, VIEW_LABELS } from "./Palette";
import {
  DEFAULT_RAIL_PREFS,
  loadRailPrefs,
  OVERFLOW_RAIL_SECTIONS,
  PRIMARY_RAIL_SECTIONS,
  RAIL_PREFS_EVENT,
  RAIL_SECTIONS,
  saveRailPrefs,
} from "./railPrefs";

afterEach(() => {
  localStorage.clear();
});

describe("railPrefs", () => {
  it("loads empty pins and folds when nothing is stored", () => {
    expect(loadRailPrefs()).toEqual({ pinned: [], collapsed: [] });
    expect(DEFAULT_RAIL_PREFS).toEqual({ pinned: [], collapsed: [] });
    expect(PRIMARY_RAIL_SECTIONS).toEqual(["core", "you"]);
    expect(OVERFLOW_RAIL_SECTIONS).toEqual(["work", "make", "pc"]);
  });

  it("round-trips pins and folds and drops a settings pin", () => {
    saveRailPrefs({
      pinned: ["automations", "settings" as never, "skills"],
      collapsed: ["make", "nope" as never],
    });
    expect(loadRailPrefs()).toEqual({
      pinned: ["automations", "skills"],
      collapsed: ["make"],
    });
  });

  it("drops saved pins for the removed Command line and Meetings pages, keeping the rest in order", () => {
    localStorage.setItem(
      "shell.railPrefs",
      JSON.stringify({ pinned: ["command", "automations", "meetings", "skills"], collapsed: ["you"] }),
    );
    expect(loadRailPrefs()).toEqual({ pinned: ["automations", "skills"], collapsed: ["you"] });
  });

  it("keeps pins and folds from a legacy simple-mode save and drops mode", () => {
    localStorage.setItem(
      "shell.railPrefs",
      JSON.stringify({ mode: "simple", pinned: ["mods"], collapsed: ["pc"] }),
    );
    expect(loadRailPrefs()).toEqual({ pinned: ["mods"], collapsed: ["pc"] });
    expect(loadRailPrefs()).not.toHaveProperty("mode");
  });

  it("fires shell-rail-prefs after a save", () => {
    const seen: unknown[] = [];
    const onPrefs = (event: Event) => seen.push((event as CustomEvent).detail);
    window.addEventListener(RAIL_PREFS_EVENT, onPrefs);
    saveRailPrefs({ pinned: ["mods"], collapsed: [] });
    window.removeEventListener(RAIL_PREFS_EVENT, onPrefs);
    expect(seen).toEqual([{ pinned: ["mods"], collapsed: [] }]);
  });

  it("keeps one rail entry per list with no duplicate view ids or labels", () => {
    const sectionViews = RAIL_SECTIONS.flatMap((s) => s.views);
    expect(new Set(sectionViews).size).toBe(sectionViews.length);
    expect(RAIL_SECTIONS.find((s) => s.id === "make")?.views).toEqual([
      "skills",
      "connectors",
      "marketplace",
      "mods",
      "print-lab",
    ]);

    const desktop: Capabilities = {
      desktopControl: true,
      pulse: true,
      localAi: true,
      tray: true,
      webAccess: true,
      plugins: true,
      library: true,
      autoSetup: true,
      code: true,
      mods: true,
    };
    const views = railViews(desktop);
    expect(new Set(views).size).toBe(views.length);
    const labels = views.map((v) => VIEW_LABELS[v]);
    expect(new Set(labels).size).toBe(labels.length);
    const grouped = railSections(desktop, { pinned: ["skills"] }).flatMap((s) => s.views);
    expect(grouped).not.toContain("skills");
    expect(new Set(grouped).size).toBe(grouped.length);
  });

  it("keeps saved agents and team pins valid and resolves them to the renamed labels", () => {
    localStorage.setItem("shell.railPrefs", JSON.stringify({ pinned: ["agents", "team"], collapsed: [] }));
    const loaded = loadRailPrefs();
    expect(loaded.pinned).toEqual(["agents", "team"]);
    expect(loaded.pinned.map((v) => VIEW_LABELS[v])).toEqual(["Running now", "Agents"]);
  });
});
