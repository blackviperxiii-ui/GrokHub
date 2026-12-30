import { describe, expect, it } from "vitest";
import { planComposerChips, type ComposerRow } from "./composerChipLayout";

/** Three chips, 150 + 6 + 150 + 6 + 150 = 462px side by side. */
const three = [150, 150, 150].map((full) => ({ full, label: full - 40 }));
const plan = (over: Partial<ComposerRow>) =>
  planComposerChips({ toolbar: 1200, left: 150, right: 250, gap: 8, more: 44, chips: three, ...over });

describe("planComposerChips", () => {
  it("centers on the composer, padding the side with the smaller group", () => {
    expect(plan({})).toEqual({
      layout: "row",
      align: "center",
      shown: 3,
      firstWidth: null,
      padStart: 100,
      padEnd: 0,
    });
    expect(plan({ left: 300, right: 250 })).toMatchObject({ align: "center", padStart: 0, padEnd: 50 });
  });

  it("centers up to the last pixel the wider side allows, then leans off it", () => {
    // 462 + 2 × 250 + 2 × 8 = 978.
    expect(plan({ toolbar: 978 })).toMatchObject({ align: "center", shown: 3 });
    expect(plan({ toolbar: 977 })).toMatchObject({ align: "end", shown: 3, padStart: 0, padEnd: 0 });
    expect(plan({ toolbar: 977, left: 250, right: 150 })).toMatchObject({ align: "start", shown: 3 });
  });

  it("keeps every chip while the gap between the sides holds them, then puts the last under +N", () => {
    // 462 + 150 + 250 + 16 = 878.
    expect(plan({ toolbar: 878 })).toMatchObject({ layout: "row", shown: 3 });
    // Two chips and +N: 306 + 6 + 44 = 356.
    expect(plan({ toolbar: 877 })).toMatchObject({ layout: "row", shown: 2 });
    expect(plan({ toolbar: 772 })).toMatchObject({ layout: "row", shown: 2 });
    expect(plan({ toolbar: 771 })).toMatchObject({ layout: "row", shown: 1, firstWidth: null });
  });

  it("shows a small last chip rather than a +1 in its place", () => {
    const chips = [
      { full: 150, label: 110 },
      { full: 40, label: 20 },
    ];
    expect(plan({ toolbar: 416 + 196, chips })).toMatchObject({ shown: 2 });
  });

  it("shrinks the first chip's label to 72px before giving up the row", () => {
    const chips = [{ full: 296, label: 256 }, ...three];
    // The least first chip is 296 - 256 + 72 = 112, plus 6 + 44 for +N.
    expect(plan({ toolbar: 416 + 162, chips })).toMatchObject({ layout: "row", shown: 1, firstWidth: 112 });
    expect(plan({ toolbar: 416 + 161, chips })).toMatchObject({ layout: "own-row" });
  });

  it("gives the chips their own centered row when the sides leave no room", () => {
    expect(plan({ toolbar: 480 })).toEqual({
      layout: "own-row",
      align: "center",
      shown: 3,
      firstWidth: null,
      padStart: 0,
      padEnd: 0,
    });
    expect(plan({ toolbar: 400 })).toMatchObject({ layout: "own-row", shown: 2 });
  });

  it("shrinks a lone chip into the room there is, with no +N", () => {
    const chips = [{ full: 296, label: 256 }];
    expect(plan({ toolbar: 416 + 200, chips })).toMatchObject({ layout: "row", shown: 1, firstWidth: 200 });
  });
});
