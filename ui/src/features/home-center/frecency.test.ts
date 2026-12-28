import { beforeEach, describe, expect, it } from "vitest";
import {
  FRECENCY_HALF_LIFE_MS,
  frecencyScore,
  loadFrecencyStore,
  rankByFrecency,
  recordFrecencyUse,
  resetFrecencyRanking,
  SHORTCUT_FRECENCY_KEY,
  toggleFrecencyPin,
} from "./frecency";

describe("shortcut frecency store", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it("scores frequency and recency with 7-day half-life decay", () => {
    const now = 1_750_000_000_000;
    const recent = frecencyScore({ id: "a", count: 2, lastUsedMs: now - 10_000, pinned: false }, now);
    const weekOld = frecencyScore(
      { id: "b", count: 2, lastUsedMs: now - FRECENCY_HALF_LIFE_MS, pinned: false },
      now,
    );
    const frequent = frecencyScore({ id: "c", count: 10, lastUsedMs: now - 10_000, pinned: false }, now);

    expect(frequent).toBeGreaterThan(recent);
    expect(recent).toBeGreaterThan(weekOld);
    expect(frecencyScore(undefined, now)).toBe(0);
    // Exact half-life check for two stale entries (no recency bonus after 24h).
    const twoDays = frecencyScore({ id: "d", count: 4, lastUsedMs: now - 2 * 86_400_000, pinned: false }, now);
    const nineDays = frecencyScore(
      { id: "e", count: 4, lastUsedMs: now - 2 * 86_400_000 - FRECENCY_HALF_LIFE_MS, pinned: false },
      now,
    );
    expect(nineDays).toBeCloseTo(twoDays / 2, 6);
  });

  it("persists uses under shortcut_frecency and falls back on corrupt JSON", () => {
    const now = 1_750_000_000_000;
    recordFrecencyUse("view:pulse", { label: "Pulse", kind: "view" }, now);
    recordFrecencyUse("view:pulse", { label: "Pulse", kind: "view" }, now + 1000);

    const raw = window.localStorage.getItem(SHORTCUT_FRECENCY_KEY);
    expect(raw).toBeTruthy();
    const store = loadFrecencyStore();
    expect(store.entries["view:pulse"]?.count).toBe(2);

    window.localStorage.setItem(SHORTCUT_FRECENCY_KEY, "{not valid json");
    expect(loadFrecencyStore()).toEqual({ version: 1, entries: {} });
  });

  it("ranks pinned items first, then by frecency score, then untouched order; reset clears all", () => {
    const now = 1_750_000_000_000;
    const items = [{ id: "a" }, { id: "b" }, { id: "c" }, { id: "d" }];

    recordFrecencyUse("c", undefined, now);
    recordFrecencyUse("c", undefined, now + 1);
    recordFrecencyUse("c", undefined, now + 2);
    recordFrecencyUse("b", undefined, now);
    toggleFrecencyPin("d", undefined, now);

    const ranked = rankByFrecency(items, (x) => x.id, loadFrecencyStore(), now + 100);
    expect(ranked.map((x) => x.id)).toEqual(["d", "c", "b", "a"]);

    toggleFrecencyPin("d", undefined, now);
    const unpinned = rankByFrecency(items, (x) => x.id, loadFrecencyStore(), now + 100);
    expect(unpinned.map((x) => x.id)).toEqual(["c", "b", "a", "d"]);

    const reset = resetFrecencyRanking();
    expect(reset.entries).toEqual({});
    expect(window.localStorage.getItem(SHORTCUT_FRECENCY_KEY)).toBeNull();
    expect(rankByFrecency(items, (x) => x.id, reset, now + 100).map((x) => x.id)).toEqual([
      "a",
      "b",
      "c",
      "d",
    ]);
  });
});
