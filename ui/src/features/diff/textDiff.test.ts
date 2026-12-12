import { describe, expect, it } from "vitest";
import { parseDiff } from "./diffModel";
import { textDiff } from "./textDiff";

describe("textDiff", () => {
  it("is empty for the same text", () => {
    expect(textDiff("a\nb\n", "a\nb\n")).toBe("");
  });

  it("keeps three shared lines around the changed ones, numbered from the first kept line", () => {
    const before = "1\n2\n3\n4\n5\nold\n7\n8\n9\n10\n";
    const after = "1\n2\n3\n4\n5\nnew\nadded\n7\n8\n9\n10\n";
    expect(textDiff(before, after)).toBe("@@ -3,7 +3,8 @@\n 3\n 4\n 5\n-old\n+new\n+added\n 7\n 8\n 9\n");
  });

  it("reads back as numbered lines", () => {
    const hunk = parseDiff(textDiff("a\nb\nc\n", "a\nB\nc\n")).hunks[0];
    expect(hunk.lines.map((line) => [line.kind, line.text, line.old, line.new])).toEqual([
      ["ctx", "a", 1, 1],
      ["del", "b", 2, null],
      ["add", "B", null, 2],
      ["ctx", "c", 3, 3],
      ["ctx", "", 4, 4],
    ]);
  });
});
