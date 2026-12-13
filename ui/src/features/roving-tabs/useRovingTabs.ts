import { useCallback, type KeyboardEvent } from "react";

export type RovingOrientation = "horizontal" | "vertical";

export type RovingTabsOptions = {
  /** Called after focus moves to a tab (automatic selection, Dock roving id, …). */
  onMove?: (index: number, tab: HTMLElement) => void;
  /** `horizontal` (default): Left/Right. `vertical`: Up/Down. Home/End always. */
  orientation?: RovingOrientation;
  /** CSS selector for roving items inside the container. Defaults to enabled tabs. */
  selector?: string;
};

const KEYS_H = new Set(["ArrowLeft", "ArrowRight", "Home", "End"]);
const KEYS_V = new Set(["ArrowUp", "ArrowDown", "Home", "End"]);

function nextIndex(
  key: string,
  current: number,
  length: number,
  orientation: RovingOrientation,
): number {
  if (key === "Home") return 0;
  if (key === "End") return length - 1;
  if (orientation === "vertical") {
    if (key === "ArrowDown") return (current + 1) % length;
    return (current - 1 + length) % length;
  }
  if (key === "ArrowRight") return (current + 1) % length;
  return (current - 1 + length) % length;
}

/** Arrow / Home / End roving among matching children of a tablist/listbox. */
export function rovingTabsKeyDown(
  event: KeyboardEvent<HTMLElement>,
  options?: RovingTabsOptions,
): void {
  const orientation = options?.orientation ?? "horizontal";
  const keys = orientation === "vertical" ? KEYS_V : KEYS_H;
  if (!keys.has(event.key)) return;
  const selector = options?.selector ?? '[role="tab"]:not(:disabled)';
  const list = Array.from(event.currentTarget.querySelectorAll<HTMLElement>(selector));
  if (list.length === 0) return;
  const current = list.indexOf(document.activeElement as HTMLElement);
  if (current < 0) return;
  event.preventDefault();
  const target = list[nextIndex(event.key, current, list.length, orientation)];
  if (!target) return;
  target.focus();
  target.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  options?.onMove?.(list.indexOf(target), target);
}

/** Shared tablist keyboard handler matching chat-tab Arrow / Home / End roving. */
export function useRovingTabs(options?: RovingTabsOptions): {
  onKeyDown: (event: KeyboardEvent<HTMLElement>) => void;
} {
  const onMove = options?.onMove;
  const orientation = options?.orientation;
  const selector = options?.selector;
  const onKeyDown = useCallback(
    (event: KeyboardEvent<HTMLElement>) => {
      rovingTabsKeyDown(event, {
        ...(onMove ? { onMove } : {}),
        ...(orientation ? { orientation } : {}),
        ...(selector ? { selector } : {}),
      });
    },
    [onMove, orientation, selector],
  );
  return { onKeyDown };
}
