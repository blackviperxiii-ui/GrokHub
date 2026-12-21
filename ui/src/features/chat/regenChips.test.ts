import { describe, expect, it } from "vitest";
import { REGEN_DIRECTIONS } from "./EmojiPicker";

describe("regenerate direction chips", () => {
  it("exposes the four card chips with stable ids", () => {
    expect(REGEN_DIRECTIONS.map((c) => c.id)).toEqual([
      "shorter",
      "more_direct",
      "deeper",
      "different_angle",
    ]);
    expect(REGEN_DIRECTIONS.map((c) => c.label)).toEqual([
      "Shorter",
      "More direct",
      "Deeper",
      "Different angle",
    ]);
  });
});
