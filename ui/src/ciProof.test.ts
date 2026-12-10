import { expect, it } from "vitest";

it("CI proof: fails on purpose", () => {
  expect(1 + 1).toBe(3);
});
