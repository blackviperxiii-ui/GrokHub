import { describe, expect, it } from "vitest";
import { compareReleases } from "./releaseOrder";

describe("compareReleases", () => {
  it("puts a release after its own beta builds and before the next version's", () => {
    const inOrder = ["3.17.9", "3.18.0-beta.2", "3.18.0-beta.10", "3.18.0-rc.1", "3.18.0", "3.18.1-beta.1", "3.19.0", "3.100.0"];
    for (let i = 0; i < inOrder.length; i++) {
      for (let j = 0; j < inOrder.length; j++) {
        expect([inOrder[i], inOrder[j], compareReleases(inOrder[i], inOrder[j])]).toEqual([
          inOrder[i],
          inOrder[j],
          Math.sign(i - j),
        ]);
      }
    }
  });

  it("reads a leading v, a short version and build metadata as the same release", () => {
    expect(compareReleases("v3.18.0", "3.18")).toBe(0);
    expect(compareReleases("3.18.0+build.7", "3.18.0")).toBe(0);
    expect(compareReleases("3.18.0-beta.1", "3.18.0-beta.1.1")).toBe(-1);
    expect(compareReleases("3.18.0-beta", "3.18.0-beta.1")).toBe(-1);
    expect(compareReleases("3.18.0-2", "3.18.0-beta")).toBe(-1);
  });
});
