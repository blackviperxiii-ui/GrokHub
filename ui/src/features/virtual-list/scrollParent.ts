import { useLayoutEffect, useState, type RefObject } from "react";

/** Nearest `.page-shell` scroll owner, or null when the node is detached. */
export function pageShellOf(node: Element | null): HTMLElement | null {
  if (!node) return null;
  return node.closest(".page-shell");
}

/**
 * Distance from the scroll parent's content top to `node`'s top.
 * Pass as TanStack Virtual `scrollMargin` when the list is not flush with
 * the scroll container.
 */
export function scrollMarginOf(node: HTMLElement, scrollParent: HTMLElement): number {
  return (
    node.getBoundingClientRect().top -
    scrollParent.getBoundingClientRect().top +
    scrollParent.scrollTop
  );
}

/** Tracks the page-shell scroll parent and the list's scrollMargin. */
export function usePageShellScroll(listRef: RefObject<HTMLElement | null>): {
  scrollParent: HTMLElement | null;
  scrollMargin: number;
} {
  const [scrollParent, setScrollParent] = useState<HTMLElement | null>(null);
  const [scrollMargin, setScrollMargin] = useState(0);

  useLayoutEffect(() => {
    const node = listRef.current;
    if (!node) return;
    const parent = pageShellOf(node);
    setScrollParent(parent);
    if (!parent) {
      setScrollMargin(0);
      return;
    }
    const update = () => setScrollMargin(scrollMarginOf(node, parent));
    update();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(update);
    observer.observe(node);
    observer.observe(parent);
    return () => observer.disconnect();
  }, [listRef]);

  return { scrollParent, scrollMargin };
}
