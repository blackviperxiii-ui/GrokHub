/** Where the quick chips sit in the composer's button row. Pure: widths in,
 * plan out. `ComposerChips` measures and applies it. */

/** Space between two chips, and between the last chip and `+N`. */
export const CHIP_GAP = 6;
/** Readable label width the first chip keeps when it has to shrink. */
export const MIN_LABEL = 72;

export type ChipWidth = {
  /** The whole chip, its label already capped by the stylesheet. */
  full: number;
  /** The label alone. */
  label: number;
};

export type ComposerRow = {
  /** The toolbar's inner width and its two side groups' natural widths. */
  toolbar: number;
  left: number;
  right: number;
  /** Least space between the chips and either side group. */
  gap: number;
  /** Width of the `+N` button. */
  more: number;
  chips: readonly ChipWidth[];
};

export type ChipPlan = {
  /** `row`: between the side groups. `own-row`: a line above them. */
  layout: "row" | "own-row";
  /** `center` is the composer's midpoint; `start` and `end` rest the chips
   * against the left or right group when the midpoint has no room. */
  align: "center" | "start" | "end";
  /** Chips shown inline, from the first; the rest go under `+N`. */
  shown: number;
  /** The first chip's width when its label has to shrink. */
  firstWidth: number | null;
  /** Padding that moves the space's center onto the composer's midpoint. */
  padStart: number;
  padEnd: number;
};

type Fit = { shown: number; firstWidth: number | null; width: number };

/** The longest run of leading chips that fits `room`, with `+N` for the rest. */
function fitChips(chips: readonly ChipWidth[], more: number, room: number): Fit | null {
  // ends[i] is where chip i stops when the chips sit side by side.
  const ends: number[] = [];
  for (const chip of chips) {
    ends.push((ends.length ? ends[ends.length - 1] + CHIP_GAP : 0) + chip.full);
  }
  const all = ends[ends.length - 1] ?? 0;
  if (all <= room) return { shown: chips.length, firstWidth: null, width: all };
  for (let shown = chips.length - 1; shown > 0; shown--) {
    const width = ends[shown - 1] + CHIP_GAP + more;
    if (width <= room) return { shown, firstWidth: null, width };
  }
  const first = chips[0];
  const firstWidth = room - (chips.length > 1 ? CHIP_GAP + more : 0);
  const least = first.full - Math.max(0, first.label - MIN_LABEL);
  return firstWidth >= least ? { shown: 1, firstWidth, width: room } : null;
}

export function planComposerChips({ toolbar, left, right, gap, more, chips }: ComposerRow): ChipPlan {
  const inline = fitChips(chips, more, toolbar - left - right - 2 * gap);
  if (!inline) {
    const own = fitChips(chips, more, toolbar) ?? { shown: 1, firstWidth: toolbar };
    return {
      layout: "own-row",
      align: "center",
      shown: own.shown,
      firstWidth: own.firstWidth,
      padStart: 0,
      padEnd: 0,
    };
  }
  const centered = inline.width <= toolbar - 2 * Math.max(left, right) - 2 * gap;
  return {
    layout: "row",
    align: centered ? "center" : right > left ? "end" : "start",
    shown: inline.shown,
    firstWidth: inline.firstWidth,
    padStart: centered ? Math.max(0, right - left) : 0,
    padEnd: centered ? Math.max(0, left - right) : 0,
  };
}
