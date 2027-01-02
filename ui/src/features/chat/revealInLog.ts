export const REVEAL_IN_LOG = "nyx-reveal-in-log";

/** Scrolls `target` into view. A chat log around it stops following its end
 * first, so it doesn't pull the view back. */
export function revealInLog(target: HTMLElement, options: ScrollIntoViewOptions): void {
  const ask = new CustomEvent<ScrollIntoViewOptions>(REVEAL_IN_LOG, { bubbles: true, cancelable: true, detail: options });
  if (target.dispatchEvent(ask)) target.scrollIntoView?.(options);
}
