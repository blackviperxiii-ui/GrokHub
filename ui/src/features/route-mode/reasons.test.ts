import { describe, expect, it } from "vitest";
import { ROUTE_REASON_CODES, ROUTE_WHY, ROUTE_WHY_FALLBACK, pillLabel, routeWhy, savedLine } from "./reasons";

describe("route why tooltip", () => {
  it.each(ROUTE_REASON_CODES)("maps %s to plain English", (code) => {
    expect(routeWhy(code)).toBe(ROUTE_WHY[code]);
    expect(routeWhy(code)).not.toMatch(/VRAM|quant|GPU/i);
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
