// Accessible tooltip on hover, focus, and touch press-and-hold.
// Positioning comes from useFloatingLayer so popovers can share it.
import {
  Children,
  cloneElement,
  isValidElement,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type FocusEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactElement,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";
import { getOverflowAncestors } from "@floating-ui/react-dom";
import { useFloatingLayer, type Placement } from "./useFloatingLayer";
import "./Tooltip.css";

const TOUCH_HOLD_MS = 480;

type TriggerProps = {
  "aria-describedby"?: string;
};

export function Tooltip({
  label,
  children,
  placement = "top",
  touchHold = true,
}: {
  label: string;
  children: ReactElement<TriggerProps>;
  placement?: Placement;
  /** Press-and-hold on touch. Off when the trigger already owns a long press. */
  touchHold?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const tipId = useId();
  const holdTimer = useRef<number | null>(null);
  const pointerKind = useRef<"mouse" | "pen" | "touch" | null>(null);
  const { floatingStyles, setReference, setFloating, floating } = useFloatingLayer({
    open,
    placement,
  });

  function clearHold() {
    if (holdTimer.current !== null) {
      window.clearTimeout(holdTimer.current);
      holdTimer.current = null;
    }
  }

  const hide = useCallback(() => {
    clearHold();
    setOpen(false);
  }, []);

  const show = useCallback(() => {
    setOpen(true);
  }, []);

  useEffect(() => {
    if (!open) return;
    const reference = floating.refs.reference.current;
    const el = reference instanceof Element ? reference : null;
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape") hide();
    }
    function onScroll() {
      hide();
    }
    document.addEventListener("keydown", onKey);
    const ancestors = el ? getOverflowAncestors(el) : [window];
    for (const node of ancestors) {
      node.addEventListener("scroll", onScroll, { passive: true });
    }
    window.addEventListener("scroll", onScroll, { passive: true, capture: true });
    return () => {
      document.removeEventListener("keydown", onKey);
      for (const node of ancestors) {
        node.removeEventListener("scroll", onScroll);
      }
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [open, floating.refs, hide]);

  useEffect(() => () => clearHold(), []);

  const child = Children.only(children);
  if (!isValidElement(child)) return children as ReactNode;

  const trigger = cloneElement(child, {
    "aria-describedby": open ? tipId : child.props["aria-describedby"],
  });

  function onPointerEnter(e: ReactPointerEvent<HTMLSpanElement>) {
    if (e.pointerType === "touch") return;
    pointerKind.current = e.pointerType === "pen" ? "pen" : "mouse";
    show();
  }

  function onPointerLeave(e: ReactPointerEvent<HTMLSpanElement>) {
    if (e.pointerType === "touch") return;
    hide();
  }

  function onPointerDown(e: ReactPointerEvent<HTMLSpanElement>) {
    if (!touchHold || e.pointerType !== "touch") return;
    pointerKind.current = "touch";
    clearHold();
    holdTimer.current = window.setTimeout(() => show(), TOUCH_HOLD_MS);
  }

  function onPointerUp() {
    clearHold();
    if (pointerKind.current !== "touch" || open) return;
    hide();
  }

  function onPointerCancel() {
    clearHold();
    if (pointerKind.current === "touch") hide();
  }

  function onFocusCapture() {
    show();
  }

  function onBlurCapture(e: FocusEvent<HTMLSpanElement>) {
    if (e.currentTarget.contains(e.relatedTarget as Node | null)) return;
    hide();
  }

  return (
    <>
      <span
        className="gh-tooltip-anchor"
        ref={setReference}
        onPointerEnter={onPointerEnter}
        onPointerLeave={onPointerLeave}
        onPointerDown={onPointerDown}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerCancel}
        onFocusCapture={onFocusCapture}
        onBlurCapture={onBlurCapture}
      >
        {trigger}
      </span>
      {open &&
        label &&
        createPortal(
          <div ref={setFloating} id={tipId} role="tooltip" className="gh-tooltip" style={floatingStyles}>
            {label}
          </div>,
          document.body,
        )}
    </>
  );
}
