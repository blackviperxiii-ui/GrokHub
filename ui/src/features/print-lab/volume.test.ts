import { describe, expect, it } from "vitest";
import { fitsBuildVolume, isOnBed, K2_PLUS_VOLUME_MM } from "./volume";

describe("fitsBuildVolume", () => {
  it("accepts a model inside the K2 Plus 350 mm cube and rejects one that is larger", () => {
    expect(K2_PLUS_VOLUME_MM).toBe(350);
    expect(fitsBuildVolume({ x: 20, y: 20, z: 20 })).toBe(true);
    expect(fitsBuildVolume({ x: 350, y: 350, z: 350 })).toBe(true);
    expect(fitsBuildVolume({ x: 351, y: 20, z: 20 })).toBe(false);
  });
});

describe("isOnBed", () => {
  it("takes a footprint up to every edge of the bed and none past one", () => {
    expect(isOnBed({ x: -175, y: -175 }, { x: 175, y: 175 })).toBe(true);
    expect(isOnBed({ x: -176, y: 0 }, { x: 0, y: 1 })).toBe(false);
    expect(isOnBed({ x: 0, y: 0 }, { x: 176, y: 1 })).toBe(false);
    expect(isOnBed({ x: 0, y: -176 }, { x: 1, y: 0 })).toBe(false);
    expect(isOnBed({ x: 0, y: 0 }, { x: 1, y: 176 })).toBe(false);
  });
});
