export type RailValue = "critical" | "core" | "filler";
export type RailMode = "expanded" | "compact" | "collapsed" | "hidden";

export interface RailBounds {
  width: number;
  height: number;
}

export interface RailCardSpec {
  id: string;
  /** Lower number = higher placement priority (0 highest). */
  priority: number;
  /** Visual top-to-bottom position when it differs from the space-allocation priority. */
  displayPriority?: number;
  /** Importance tier for tight-space visibility and drop order. */
  value: RailValue;
  /** Cards without active content never claim a slot in the rail. */
  hasContent: boolean;
  /** Minimum height needed to render cleanly in compact form. */
  minHeight: number;
  /** Desired height when expanded or given full room. */
  maxHeight: number;
  /** Optional height when collapsed to summary state; defaults to minHeight. */
  compactHeight?: number;
  /** Optional min height override at narrow (<260px) widths. */
  narrowMinHeight?: number;
}

export interface RailPlacement {
  id: string;
  visible: boolean;
  mode: RailMode;
  /** Allocated height budget in px (`0` when `hidden`). */
  height: number;
  /** Visual flex order matching card priority. */
  order: number;
  /** True when tight vertical space requires omitting filler rows (e.g. XP bar). */
  omitFiller: boolean;
  /** True when rail width is below `RAIL_NARROW_BREAKPOINT`. */
  narrow: boolean;
}

export const RAIL_MIN_WIDTH = 180;
export const RAIL_NARROW_BREAKPOINT = 260;
export const RAIL_WIDE_WIDTH = 320;
export const RAIL_GAP = 12;
export const HOVER_EXPAND_DEBOUNCE_MS = 120;

const TIGHT_SLACK_PX = 80;
const MIN_CLAMPED_CRITICAL_HEIGHT = 40;

const VALUE_RANK: Record<RailValue, number> = {
  critical: 0,
  core: 1,
  filler: 2,
};

function hiddenPlacement(id: string, order: number, narrow: boolean): RailPlacement {
  return {
    id,
    visible: false,
    mode: "hidden",
    height: 0,
    order,
    omitFiller: true,
    narrow,
  };
}

/**
 * Pure vertical rail allocator: picks which active cards fit `bounds`, handles
 * narrow (`<260px`) vs wide (`>=320px`) thresholds, enforces `critical > core > filler`
 * and `hasContent`, and expands `expandedId` without overflowing `bounds.height`.
 */
export function layoutRail(
  cards: readonly RailCardSpec[],
  bounds: RailBounds,
  expandedId?: string | null,
): Record<string, RailPlacement> {
  const result: Record<string, RailPlacement> = {};
  const narrow = bounds.width < RAIL_NARROW_BREAKPOINT;

  if (bounds.width < RAIL_MIN_WIDTH || bounds.height <= 0) {
    cards.forEach((card, index) => {
      result[card.id] = hiddenPlacement(card.id, index, narrow);
    });
    return result;
  }

  const eligible: Array<{ card: RailCardSpec; index: number; floorH: number; maxH: number }> = [];
  cards.forEach((card, index) => {
    if (!card.hasContent) {
      result[card.id] = hiddenPlacement(card.id, index, narrow);
      return;
    }
    const baseMin = Math.max(0, narrow && card.narrowMinHeight != null ? card.narrowMinHeight : card.minHeight);
    const maxH = Math.max(baseMin, card.maxHeight);
    const floorH = Math.max(0, Math.min(baseMin, card.compactHeight ?? baseMin));
    eligible.push({ card, index, floorH, maxH });
  });

  // Sort for admission: critical -> core -> filler, then ascending priority, then registration order.
  const byAdmission = [...eligible].sort((a, b) => {
    const rankDiff = VALUE_RANK[a.card.value] - VALUE_RANK[b.card.value];
    if (rankDiff !== 0) return rankDiff;
    const prioDiff = a.card.priority - b.card.priority;
    if (prioDiff !== 0) return prioDiff;
    return a.index - b.index;
  });

  const kept: typeof eligible = [];
  let usedHeight = 0;
  let droppedAny = false;

  for (const item of byAdmission) {
    const gap = kept.length > 0 ? RAIL_GAP : 0;
    const needed = gap + item.floorH;
    if (usedHeight + needed <= bounds.height) {
      kept.push(item);
      usedHeight += needed;
    } else if (item.card.value === "critical" && kept.length === 0 && bounds.height >= MIN_CLAMPED_CRITICAL_HEIGHT) {
      kept.push({ ...item, floorH: bounds.height });
      usedHeight = bounds.height;
    } else {
      droppedAny = true;
    }
  }

  // Re-order admitted cards by priority for visual top-to-bottom placement.
  kept.sort(
    (a, b) =>
      (a.card.displayPriority ?? a.card.priority) - (b.card.displayPriority ?? b.card.priority) ||
      a.index - b.index,
  );

  const keptIds = new Set(kept.map((item) => item.card.id));
  for (const item of eligible) {
    if (!keptIds.has(item.card.id)) {
      result[item.card.id] = hiddenPlacement(item.card.id, item.index, narrow);
    }
  }

  const slack = Math.max(0, bounds.height - usedHeight);
  const omitFiller = droppedAny || slack < TIGHT_SLACK_PX;
  const allocated = new Map<string, number>();
  for (const item of kept) {
    allocated.set(item.card.id, item.floorH);
  }

  const activeExpand = expandedId && keptIds.has(expandedId) ? expandedId : null;
  if (activeExpand) {
    const target = kept.find((item) => item.card.id === activeExpand);
    if (target && slack > 0) {
      const grow = Math.min(slack, Math.max(0, target.maxH - target.floorH));
      allocated.set(target.card.id, target.floorH + grow);
    }
  } else if (slack > 0) {
    let remaining = slack;
    for (const item of kept) {
      if (remaining <= 0) break;
      const grow = Math.min(remaining, Math.max(0, item.maxH - item.floorH));
      allocated.set(item.card.id, item.floorH + grow);
      remaining -= grow;
    }
  }

  kept.forEach((item, visualOrder) => {
    const height = allocated.get(item.card.id) ?? item.floorH;
    const isExpanded =
      activeExpand === item.card.id
        ? height > item.floorH || item.maxH <= item.floorH
        : activeExpand === null && height >= item.maxH;
    const mode: RailMode = isExpanded ? "expanded" : height < item.floorH ? "collapsed" : "compact";
    result[item.card.id] = {
      id: item.card.id,
      visible: true,
      mode,
      height,
      order: visualOrder,
      omitFiller,
      narrow,
    };
  });

  return result;
}
