import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type FocusEvent,
  type ReactNode,
} from "react";
import { SIDE_MIN_WIDTH } from "../../NyxDock";
import {
  HOVER_EXPAND_DEBOUNCE_MS,
  RAIL_MIN_WIDTH,
  RAIL_WIDE_WIDTH,
  layoutRail,
  type RailBounds,
  type RailCardSpec,
  type RailPlacement,
} from "./railLayout";

export interface RailSlotHandlers {
  "data-rail-card": string;
  "data-rail-mode": RailPlacement["mode"];
  "data-rail-narrow": "true" | "false";
  "data-rail-height"?: string;
  style: CSSProperties;
  onMouseEnter: () => void;
  onMouseLeave: () => void;
  onFocusCapture: () => void;
  onBlurCapture: (event: FocusEvent<HTMLElement>) => void;
}

export interface RailSlotState {
  visible: boolean;
  placement: RailPlacement;
  slotProps: RailSlotHandlers;
}

interface RailActions {
  register: (spec: RailCardSpec) => void;
  unregister: (id: string) => void;
  onHoverEnter: (id: string) => void;
  onHoverLeave: (id: string) => void;
  onFocusCard: (id: string) => void;
  onBlurCard: (id: string, event: FocusEvent<HTMLElement>) => void;
}

interface RailContextValue {
  actions: RailActions;
  bounds: RailBounds;
  placementOf: (spec: RailCardSpec) => RailPlacement;
}

const RailContext = createContext<RailContextValue | null>(null);

function defaultFallbackBounds(): RailBounds {
  const width =
    typeof window !== "undefined" && window.innerWidth > 0 && window.innerWidth < SIDE_MIN_WIDTH
      ? RAIL_MIN_WIDTH
      : RAIL_WIDE_WIDTH;
  const height = typeof window !== "undefined" && window.innerHeight > 0 ? window.innerHeight : 1200;
  return { width, height };
}

function specsEqual(a: RailCardSpec, b: RailCardSpec): boolean {
  return (
    a.id === b.id &&
    a.priority === b.priority &&
    a.value === b.value &&
    a.hasContent === b.hasContent &&
    a.minHeight === b.minHeight &&
    a.maxHeight === b.maxHeight &&
    a.compactHeight === b.compactHeight &&
    a.narrowMinHeight === b.narrowMinHeight
  );
}

export function useMaybeRail(): RailContextValue | null {
  return useContext(RailContext);
}

export function RailProvider({
  children,
  className,
  bounds: boundsOverride,
  ariaLabel,
}: {
  children: ReactNode;
  className?: string;
  bounds?: Partial<RailBounds>;
  ariaLabel?: string;
}) {
  const railRef = useRef<HTMLDivElement | null>(null);
  const [measured, setMeasured] = useState<RailBounds | null>(null);
  const [cardsMap, setCardsMap] = useState<Record<string, RailCardSpec>>({});
  const [hoveredId, setHoveredId] = useState<string | null>(null);
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const hoverTimerRef = useRef<number | null>(null);

  useEffect(() => {
    const clearHoverTimer = () => {
      if (hoverTimerRef.current !== null) {
        window.clearTimeout(hoverTimerRef.current);
        hoverTimerRef.current = null;
      }
    };

    const el = railRef.current;
    if (!el || typeof ResizeObserver === "undefined") {
      return clearHoverTimer;
    }

    const update = (width: number, height: number) => {
      if (width <= 0 && height <= 0) return;
      setMeasured((prev) => (prev && prev.width === width && prev.height === height ? prev : { width, height }));
    };

    const observer = new ResizeObserver((entries) => {
      for (const entry of entries) {
        update(Math.round(entry.contentRect.width), Math.round(entry.contentRect.height));
      }
    });
    observer.observe(el);

    const rect = el.getBoundingClientRect();
    update(Math.round(rect.width), Math.round(rect.height));

    return () => {
      observer.disconnect();
      clearHoverTimer();
    };
  }, []);

  // Track window width changes when jsdom/fallback bounds depend on viewport.
  const [, setWindowTick] = useState(0);
  useEffect(() => {
    if (boundsOverride?.width != null || typeof window === "undefined") return;
    const onResize = () => setWindowTick((n) => n + 1);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [boundsOverride?.width]);

  const effectiveBounds = useMemo<RailBounds>(() => {
    const base = measured ?? defaultFallbackBounds();
    return {
      width: boundsOverride?.width ?? base.width,
      height: boundsOverride?.height ?? base.height,
    };
  }, [boundsOverride?.width, boundsOverride?.height, measured]);

  const expandedId = focusedId ?? hoveredId;

  const placements = useMemo(() => {
    const specs = Object.values(cardsMap);
    return layoutRail(specs, effectiveBounds, expandedId);
  }, [cardsMap, effectiveBounds, expandedId]);

  const register = useCallback((spec: RailCardSpec) => {
    setCardsMap((prev) => {
      const existing = prev[spec.id];
      if (existing && specsEqual(existing, spec)) return prev;
      return { ...prev, [spec.id]: spec };
    });
  }, []);

  const unregister = useCallback((id: string) => {
    setCardsMap((prev) => {
      if (!(id in prev)) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
  }, []);

  const onHoverEnter = useCallback((id: string) => {
    if (hoverTimerRef.current !== null) window.clearTimeout(hoverTimerRef.current);
    hoverTimerRef.current = window.setTimeout(() => {
      hoverTimerRef.current = null;
      setHoveredId(id);
    }, HOVER_EXPAND_DEBOUNCE_MS);
  }, []);

  const onHoverLeave = useCallback((id: string) => {
    if (hoverTimerRef.current !== null) window.clearTimeout(hoverTimerRef.current);
    hoverTimerRef.current = window.setTimeout(() => {
      hoverTimerRef.current = null;
      setHoveredId((prev) => (prev === id ? null : prev));
    }, HOVER_EXPAND_DEBOUNCE_MS);
  }, []);

  const onFocusCard = useCallback((id: string) => {
    setFocusedId(id);
  }, []);

  const onBlurCard = useCallback((id: string, event: FocusEvent<HTMLElement>) => {
    if (event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget)) {
      return;
    }
    setFocusedId((prev) => (prev === id ? null : prev));
  }, []);

  const placementOf = useCallback(
    (spec: RailCardSpec): RailPlacement => {
      const found = placements[spec.id];
      if (found) return found;
      const narrow = effectiveBounds.width < RAIL_MIN_WIDTH;
      return {
        id: spec.id,
        visible: spec.hasContent && effectiveBounds.width >= RAIL_MIN_WIDTH,
        mode: "compact",
        height: spec.minHeight,
        order: spec.priority,
        omitFiller: false,
        narrow,
      };
    },
    [placements, effectiveBounds.width],
  );

  const actions = useMemo<RailActions>(
    () => ({
      register,
      unregister,
      onHoverEnter,
      onHoverLeave,
      onFocusCard,
      onBlurCard,
    }),
    [register, unregister, onHoverEnter, onHoverLeave, onFocusCard, onBlurCard],
  );

  const ctx = useMemo<RailContextValue>(
    () => ({
      actions,
      bounds: effectiveBounds,
      placementOf,
    }),
    [actions, effectiveBounds, placementOf],
  );

  const narrow = effectiveBounds.width < 260;

  return (
    <RailContext.Provider value={ctx}>
      <div
        ref={railRef}
        className={className}
        aria-label={ariaLabel}
        data-rail-narrow={narrow ? "true" : "false"}
      >
        {children}
      </div>
    </RailContext.Provider>
  );
}

/** Registers a card inside the nearest `RailProvider` and returns its live slot state & DOM handlers. */
export function useRailSlot(spec: RailCardSpec): RailSlotState {
  const ctx = useContext(RailContext);
  const actions = ctx?.actions ?? null;

  useEffect(() => {
    if (!actions) return;
    actions.register(spec);
    return () => actions.unregister(spec.id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    actions,
    spec.id,
    spec.priority,
    spec.value,
    spec.hasContent,
    spec.minHeight,
    spec.maxHeight,
    spec.compactHeight,
    spec.narrowMinHeight,
  ]);

  const placement: RailPlacement = ctx
    ? ctx.placementOf(spec)
    : {
        id: spec.id,
        visible: spec.hasContent,
        mode: "expanded",
        height: spec.maxHeight,
        order: spec.priority,
        omitFiller: false,
        narrow: false,
      };

  const slotProps: RailSlotHandlers = useMemo(
    () => ({
      "data-rail-card": spec.id,
      "data-rail-mode": placement.mode,
      "data-rail-narrow": placement.narrow ? "true" : "false",
      "data-rail-height": placement.visible && ctx ? String(placement.height) : undefined,
      style: {
        order: placement.order,
      },
      onMouseEnter: () => actions?.onHoverEnter(spec.id),
      onMouseLeave: () => actions?.onHoverLeave(spec.id),
      onFocusCapture: () => actions?.onFocusCard(spec.id),
      onBlurCapture: (event) => actions?.onBlurCard(spec.id, event),
    }),
    [actions, ctx, spec.id, placement.mode, placement.narrow, placement.order, placement.visible, placement.height],
  );

  return {
    visible: placement.visible,
    placement,
    slotProps,
  };
}
