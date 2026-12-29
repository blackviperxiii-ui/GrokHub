import { describe, expect, it } from "vitest";
import { ROUTE_REASON_CODES, ROUTE_WHY, ROUTE_WHY_FALLBACK, pillLabel, routeWhy, savedLine } from "./reasons";

describe("route why tooltip", () => {
  it.each(ROUTE_REASON_CODES)("maps %s to plain English", (code) => {
    expect(routeWhy(code)).toBe(ROUTE_WHY[code]);
    expect(routeWhy(code)).not.toMatch(/VRAM|quant|GPU/i);
  });

  // `cost_aware_tests.rs` holds the router to the same words.
  it.each([
    ["cost:local_warm", "Ran locally — this computer could handle it."],
    ["cost:free_local_cold", "Used a free cloud model — local model wasn't loaded."],
    ["cost:free_local_limit", "Used a free cloud model — task exceeded the local limit."],
    ["cost:free_local_busy", "Used a free cloud model — this computer was busy."],
    ["cost:frontier_hard", "Used frontier — this task needs a stronger model."],
    ["cost:frontier_free_quota", "Used frontier — free requests are used up or saved for larger tasks."],
    ["cost:escalate_free_rate_limit", "Switched — the free model hit a rate limit."],
    ["cost:escalate_free_weak", "Switched — the free model's answer needed a stronger model."],
    ["cost:escalate_free_error", "Switched — the free model failed."],
    ["cost:escalate_local_to_free", "Switched to a free cloud model — local attempts didn't complete."],
    ["cost:privacy_local", "Ran locally — private chat or sensitive content."],
    ["cost:free_disabled", "Free cloud models are turned off."],
    ["cost:strongest_local", "Ran locally — the strongest model available right now."],
    ["cost:strongest_free", "Used a free cloud model — the strongest model available right now."],
  ])("words %s as the router does", (code, text) => {
    expect(routeWhy(code)).toBe(text);
  });

  it("falls back for an unknown code", () => {
    expect(routeWhy("not:a:real:code")).toBe(ROUTE_WHY_FALLBACK);
    expect(routeWhy(undefined, "already warm on this computer")).toBe(
      "already warm on this computer",
    );
  });

  it("tells an estimate only when there is one", () => {
    expect(savedLine(2400)).toBe("Estimated 2,400 frontier tokens saved");
    expect(savedLine(0)).toBeNull();
    expect(savedLine(undefined)).toBeNull();
  });

  it("labels local, free and cloud pills and keeps a bare name", () => {
    expect(pillLabel("local", "Gemma 4 E2B")).toBe("Local · Gemma 4 E2B");
    expect(pillLabel("free", "GLM 5.3")).toBe("Free · GLM 5.3");
    expect(pillLabel("cloud", "Grok 4.7")).toBe("Cloud · Grok 4.7");
    expect(pillLabel(undefined, "Grok 4.7")).toBe("Grok 4.7");
  });
});
