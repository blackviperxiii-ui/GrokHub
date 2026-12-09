/** Keep a menu inside the viewport: flip above/start when it would overflow,
 * then clamp any residual overflow with a pad. Shared by every Menu. */

export const MENU_VIEWPORT_PAD = 8;

export type MenuPlacement = {
  flippedX: boolean;
  flippedY: boolean;
};

/** True when the menu is placed with an inline left/top (fixed point-anchor)
 * rather than CSS under a relative parent. */
function isPointAnchored(el: HTMLElement): boolean {
  if (getComputedStyle(el).position === "fixed") return true;
  return el.style.left !== "" || el.style.top !== "";
}

/**
 * Flip and clamp `el` so its box stays inside the viewport.
 * Point-anchored menus (inline left/top, or `position: fixed`) adjust
 * `style.left` / `style.top`. CSS-anchored menus set `data-align` /
 * `data-side` for the stylesheet flip, then translate residual overflow.
 */
export function placeMenuInViewport(
  el: HTMLElement,
  pad: number = MENU_VIEWPORT_PAD,
): MenuPlacement {
  delete el.dataset.align;
  delete el.dataset.side;
  el.style.transform = "";

  const vw = window.innerWidth;
  const vh = window.innerHeight;
  let flippedX = false;
  let flippedY = false;

  if (isPointAnchored(el)) {
    const rect = el.getBoundingClientRect();
    const w = rect.width;
    const h = rect.height;
    // Skip until laid out; a 0×0 box would wrongly clamp to the pad.
    if (w <= 0 || h <= 0) return { flippedX, flippedY };
    let left = rect.left;
    let top = rect.top;

    if (left + w > vw - pad) {
      left = left - w;
      flippedX = true;
      el.dataset.align = "end";
    }
    if (top + h > vh - pad) {
      top = top - h;
      flippedY = true;
      el.dataset.side = "top";
    }

    if (left + w > vw - pad) left = vw - pad - w;
    if (left < pad) left = pad;
    if (top + h > vh - pad) top = vh - pad - h;
    if (top < pad) top = pad;

    el.style.left = `${left}px`;
    el.style.top = `${top}px`;
    return { flippedX, flippedY };
  }

  let rect = el.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return { flippedX, flippedY };
  if (rect.right > vw - pad) {
    el.dataset.align = "end";
    flippedX = true;
  }
  if (rect.bottom > vh - pad) {
    el.dataset.side = "top";
    flippedY = true;
  }

  rect = el.getBoundingClientRect();
  let dx = 0;
  let dy = 0;
  if (rect.right > vw - pad) dx = vw - pad - rect.right;
  if (rect.left + dx < pad) dx = pad - rect.left;
  if (rect.bottom > vh - pad) dy = vh - pad - rect.bottom;
  if (rect.top + dy < pad) dy = pad - rect.top;
  if (dx !== 0 || dy !== 0) {
    el.style.transform = `translate(${dx}px, ${dy}px)`;
  }
  return { flippedX, flippedY };
}
