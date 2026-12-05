// Shared Floating UI positioning for tooltips and later popovers.
// Uses @floating-ui/react-dom only — interactions stay in our components.
import {
  autoUpdate,
  flip,
  offset,
  shift,
  useFloating,
  type Placement,
  type Strategy,
  type UseFloatingReturn,
} from "@floating-ui/react-dom";

export type FloatingLayerOptions = {
  open: boolean;
  placement?: Placement;
  strategy?: Strategy;
  /** Distance from the reference edge, in px. */
  offsetPx?: number;
};

export type FloatingLayer = {
  open: boolean;
  floatingStyles: UseFloatingReturn["floatingStyles"];
  setReference: UseFloatingReturn["refs"]["setReference"];
  setFloating: UseFloatingReturn["refs"]["setFloating"];
  /** Full Floating UI return for advanced callers. */
  floating: UseFloatingReturn;
};

/** Position a floating element against a reference with flip/shift/offset. */
export function useFloatingLayer({
  open,
  placement = "top",
  strategy = "fixed",
  offsetPx = 8,
}: FloatingLayerOptions): FloatingLayer {
  const floating = useFloating({
    open,
    placement,
    strategy,
    middleware: [offset(offsetPx), flip({ padding: 8 }), shift({ padding: 8 })],
    whileElementsMounted: autoUpdate,
  });
  return {
    open,
    floatingStyles: floating.floatingStyles,
    setReference: floating.refs.setReference,
    setFloating: floating.refs.setFloating,
    floating,
  };
}

export type { Placement, Strategy };
