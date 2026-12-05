import { useCallback, type KeyboardEvent } from "react";

const ROVING_KEYS = new Set(["ArrowLeft", "ArrowRight", "Home", "End"]);

export type RovingTabsOptions = {
  /** Called after focus moves to a tab (automatic selection, Dock roving id, …). */
  onMove?: (index: number, tab: HTMLElement) => void;
};

/** Arrow / Home / End roving among `[role="tab"]` children of a tablist. */
export function rovingTabsKeyDown(
  event: KeyboardEvent<HTMLElement>,
  options?: RovingTabsOptions,
): void {
  if (!ROVING_KEYS.has(event.key)) return;
  const list = Array.from(
    event.currentTarget.querySelectorAll<HTMLElement>('[role="tab"]:not(:disabled)'),
  );
  if (list.length === 0) return;
  const current = list.indexOf(document.activeElement as HTMLElement);
  if (current < 0) return;
  let next = current;
  if (event.key === "ArrowRight") next = (current + 1) % list.length;
  else if (event.key === "ArrowLeft") next = (current - 1 + list.length) % list.length;
  else if (event.key === "Home") next = 0;
  else if (event.key === "End") next = list.length - 1;
  event.preventDefault();
  const target = list[next];
  if (!target) return;
  target.focus();
  target.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  options?.onMove?.(next, target);
}

/** Shared tablist keyboard handler matching chat-tab Arrow / Home / End roving. */
export function useRovingTabs(options?: RovingTabsOptions): {
  onKeyDown: (event: KeyboardEvent<HTMLElement>) => void;
} {
  const onMove = options?.onMove;
  const onKeyDown = useCallback(
    (event: KeyboardEvent<HTMLElement>) => {
      rovingTabsKeyDown(event, onMove ? { onMove } : undefined);
    },
    [onMove],
  );
  return { onKeyDown };
}
