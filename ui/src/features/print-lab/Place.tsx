import type { ReactNode } from "react";
import { createPortal } from "react-dom";

/** Where the studio wants a part of a form. Undefined leaves it in the form,
 * and null waits for the studio's own element. */
export type Spot = HTMLElement | null | undefined;

/** Draws a part of a form in another pane, so one component keeps the state. */
export function Place({ to, children }: { to: Spot; children: ReactNode }) {
  if (to === undefined) return children;
  return to && createPortal(children, to);
}
