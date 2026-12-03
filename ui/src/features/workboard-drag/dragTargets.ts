import type { BoardAct, BoardLane } from "../../api";

/** What a card can be dropped on: just above another card, or onto a lane. */
export type DragTarget =
  | { kind: "card"; id: string; lane: BoardLane }
  | { kind: "lane"; lane: BoardLane };

const CARD_PREFIX = "card:";
const LANE_PREFIX = "lane:";

export function cardKey(id: string): string {
  return `${CARD_PREFIX}${id}`;
}

export function laneKey(lane: BoardLane): string {
  return `${LANE_PREFIX}${lane}`;
}

export function cardIdOf(key: string): string | null {
  return key.startsWith(CARD_PREFIX) ? key.slice(CARD_PREFIX.length) : null;
}

export function laneOf(key: string): BoardLane | null {
  return key.startsWith(LANE_PREFIX) ? (key.slice(LANE_PREFIX.length) as BoardLane) : null;
}

/** The change a drop asks the board for, or null when nothing should move.
 * A card dropped on another card goes just above it, in that card's lane;
 * a card dropped on a different lane goes to its end. A drop on the card's
 * own lane or on itself changes nothing. */
export function dropAct(
  from: { id: string; lane: BoardLane },
  over: DragTarget | null,
): BoardAct | null {
  if (!over) return null;
  if (over.kind === "card") {
    return over.id === from.id ? null : { kind: "place", to: over.lane, before: over.id };
  }
  return over.lane === from.lane ? null : { kind: "move", to: over.lane };
}

/** The drop spot after `current` in `order`, or the one before it when
 * `forward` is false. It stops at either end rather than wrapping. */
export function stepTarget(order: string[], current: string, forward: boolean): string {
  const at = order.indexOf(current);
  if (at < 0) return current;
  const next = at + (forward ? 1 : -1);
  return order[Math.min(order.length - 1, Math.max(0, next))];
}

/** Arrow keys the keyboard drag follows, as forward (down, right) or back. */
export function keyDirection(code: string): boolean | null {
  if (code === "ArrowDown" || code === "ArrowRight") return true;
  if (code === "ArrowUp" || code === "ArrowLeft") return false;
  return null;
}

/** True when the OS or Settings → Appearance asks for less motion. */
export function lessMotion(): boolean {
  if (document.documentElement.dataset.reduceMotion === "true") return true;
  return window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;
}

export const KEYBOARD_HELP =
  "To move a card with the keyboard, focus its Drag card button and press Space. Use the arrow keys to pick a spot, Space to drop it there, or Escape to cancel.";
