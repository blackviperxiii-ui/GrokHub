import { useEffectEvent, useLayoutEffect, useState, type FocusEvent, type KeyboardEvent, type RefObject } from "react";
import type { StripChip } from "../../Chips";
import { dialogOpen } from "../../chatKeys";

/** Alt+1..3 map to the first three chips; a strip may show more. */
export const CHIP_ROW_MAX = 3;

/** How a chip was tapped. */
export type ChipTap = {
  /** Shift or Alt was held: put the text in the box, never send it. */
  insert: boolean;
  /** Enter, Space or Alt+N, not a pointer. */
  byKey: boolean;
};

/** The row's key for Alt+1, Alt+2 and Alt+3; layouts that type a symbol
 * with Alt still report the digit key. Shift is allowed: Alt alone sends,
 * Alt+Shift inserts (see `useSlotKeys`). Ctrl/Meta (incl. AltGr) still no-ops. */
export function chipSlotOf(event: {
  altKey: boolean;
  ctrlKey: boolean;
  metaKey: boolean;
  code: string;
  shiftKey?: boolean;
}): number | null {
  if (!event.altKey || event.ctrlKey || event.metaKey) return null;
  const m = /^Digit([1-9])$/.exec(event.code);
  if (!m) return null;
  const slot = Number(m[1]) - 1;
  return slot < CHIP_ROW_MAX ? slot : null;
}

/** Alt+1..3 tap `chips` while `on`; with Shift too, the text only goes in the
 * box. Pass the chips on screen: a key never taps one that is out of sight,
 * nor one in a `row` on a hidden page (Chat stays mounted behind the others). */
export function useSlotKeys(
  chips: readonly StripChip[],
  on: boolean,
  onTap: (chip: StripChip, tap: ChipTap) => void,
  row: RefObject<HTMLElement | null>,
) {
  const onKey = useEffectEvent((event: globalThis.KeyboardEvent) => {
    const slot = chipSlotOf(event);
    if (slot === null || !chips[slot] || dialogOpen() || row.current?.closest("[hidden]")) return;
    event.preventDefault();
    onTap(chips[slot], { insert: event.shiftKey, byKey: true });
  });
  useLayoutEffect(() => {
    if (!on) return;
    const listen = (event: globalThis.KeyboardEvent) => onKey(event);
    window.addEventListener("keydown", listen);
    return () => window.removeEventListener("keydown", listen);
  }, [on]);
}

/** The one of `ids` that Tab stops on: the last one focused while it is still
 * there, else the first. `onFocus` goes on the element around them all. */
export function useTabStop(ids: readonly string[]) {
  const [last, setLast] = useState<string | null>(null);
  const stop = last !== null && ids.includes(last) ? last : ids[0];
  function onFocus(event: FocusEvent<HTMLElement>) {
    const id = event.target.closest<HTMLElement>("[data-chip-id]")?.dataset.chipId;
    if (id !== undefined && ids.includes(id)) setLast(id);
  }
  return { stop, onFocus };
}

/** Moves the focus along `items` (each a chip with its ×, or a lone button):
 * one step for `back` and `ahead`, to the ends for Home and End. */
export function moveChipFocus(
  event: KeyboardEvent<HTMLElement>,
  items: readonly HTMLElement[],
  back: readonly string[],
  ahead: readonly string[],
) {
  if (event.altKey || event.ctrlKey || event.metaKey) return;
  const stops = items.flatMap((item) => {
    const to = item.matches("button") ? item : item.querySelector<HTMLElement>("button:not(:disabled)");
    return to ? [{ item, to }] : [];
  });
  const from = stops.findIndex(({ item }) => item.contains(document.activeElement));
  if (from < 0) return;
  let next: number;
  if (event.key === "Home") next = 0;
  else if (event.key === "End") next = stops.length - 1;
  else if (back.includes(event.key)) next = Math.max(from - 1, 0);
  else if (ahead.includes(event.key)) next = Math.min(from + 1, stops.length - 1);
  else return;
  event.preventDefault();
  if (next !== from) stops[next].to.focus({ preventScroll: true });
}

/** A page's strip: the arrows go across every button, each chip's × too. */
export function moveFocusAcross(event: KeyboardEvent<HTMLElement>) {
  moveChipFocus(
    event,
    Array.from(event.currentTarget.querySelectorAll<HTMLElement>(".quick-chip-item > button:not(:disabled)")),
    ["ArrowLeft"],
    ["ArrowRight"],
  );
}
