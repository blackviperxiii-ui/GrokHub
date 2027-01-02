import { describe, expect, it } from "vitest";
import cases from "../../../../crates/nyx-core/testdata/visible_reply/reply_filters.json";
import { scrubToolIds } from "./scrubToolIds";

// crates/nyx-core/src/harness_view.rs runs the same cases.
describe("scrubToolIds", () => {
  it.each(cases.toolIds)("$input", ({ input, output }) => {
    expect(scrubToolIds(input)).toBe(output);
  });
});
