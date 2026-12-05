import { describe, expect, it } from "vitest";

const sources = import.meta.glob<string>(["./**/*.{ts,tsx,css}", "!./**/*.test.*"], {
  query: "?raw",
  import: "default",
  eager: true,
});

/** Card 0.0897 test 3: every chip location renders QuickChips; leftovers fail. */
describe("QuickChips location audit", () => {
  it("finds no ChipRow, chip-row, or reply-chips leftovers under ui/src", () => {
    const hits: string[] = [];
    for (const [path, text] of Object.entries(sources)) {
      for (const [i, line] of text.split("\n").entries()) {
        if (/\bChipRow\b/.test(line) || /chip-row/.test(line) || /reply-chips/.test(line)) {
          hits.push(`${path}:${i + 1}:${line.trim()}`);
        }
      }
    }
    expect(hits).toEqual([]);
  });
});
