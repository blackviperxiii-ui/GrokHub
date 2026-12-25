import { describe, expect, it } from "vitest";
import { fitsBuildVolume, K2_PLUS_VOLUME_MM } from "./volume";

describe("fitsBuildVolume", () => {
  it("accepts a model inside the K2 Plus 350 mm cube and rejects one that is larger", () => {
    expect(K2_PLUS_VOLUME_MM).toBe(350);
    expect(fitsBuildVolume({ x: 20, y: 20, z: 20 })).toBe(true);
    expect(fitsBuildVolume({ x: 350, y: 350, z: 350 })).toBe(true);
    expect(fitsBuildVolume({ x: 351, y: 20, z: 20 })).toBe(false);
  });
});
