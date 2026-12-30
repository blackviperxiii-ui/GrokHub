// Toasts live in the bottom-right corner. So does the chat's message box on a
// narrow window, and a toast must never sit on its Send button.

/** The stack's gap from the window's edges, and from a message box under it (px). */
const EDGE = 16;
const GAP = 8;
/** A message box whose bottom edge is within this far of the window's is "in the corner" (px). */
const CORNER = 120;

/** How far above the window's bottom edge the stack's own bottom edge must
    sit to clear a message box in its corner (px). 0 when none is there, so
    the stack keeps its usual place. */
export function composerClearance(
  stackWidth: number,
  boxes: Pick<DOMRect, "top" | "right" | "bottom" | "width" | "height">[],
  win: { innerWidth: number; innerHeight: number },
): number {
  const stackLeft = win.innerWidth - EDGE - stackWidth;
  let clearance = 0;
  for (const box of boxes) {
    // A page that is not on screen measures as nothing.
    if (box.width === 0 || box.height === 0) continue;
    if (box.right <= stackLeft || box.bottom < win.innerHeight - CORNER) continue;
    clearance = Math.max(clearance, win.innerHeight - box.top + GAP);
  }
  return clearance;
}

/** The clearance for the message boxes on the page right now. */
export function measureComposerClearance(stackWidth: number): number {
  const boxes = [...document.querySelectorAll(".composer")].map((el) => el.getBoundingClientRect());
  return composerClearance(stackWidth, boxes, window);
}
