import { describe, expect, it } from "vitest";
import { DOWNLOADING, progressCaption, stripVisible, type ShellUpdatePhase } from "./phase";

describe("shell update phase copy", () => {
  it("names the quiet downloading line", () => {
    expect(DOWNLOADING).toBe("Updating, downloading in the background");
  });

  it("shows a percent only when known", () => {
    expect(progressCaption(null)).toBe("");
    expect(progressCaption(42)).toBe("42%");
  });

  it("hides the strip while idle", () => {
    const idle: ShellUpdatePhase = { kind: "idle" };
    expect(stripVisible(idle)).toBe(false);
    expect(stripVisible({ kind: "downloading", version: "3.5.0", pct: null })).toBe(true);
    expect(stripVisible({ kind: "ready", version: "3.5.0" })).toBe(true);
    expect(stripVisible({ kind: "failed", note: "nope" })).toBe(true);
  });
});
