import {
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type WheelEvent as ReactWheelEvent,
} from "react";
import { reducedMotion } from "../../rubberBand";
import { useModalFocus } from "../../ui";

export const LIGHTBOX_MIN_SCALE = 1;
export const LIGHTBOX_MAX_SCALE = 4;
export const LIGHTBOX_ZOOM_STEP = 0.5;
export const LIGHTBOX_PAN_STEP = 40;

export function clampLightboxScale(next: number): number {
  const clamped = Math.min(LIGHTBOX_MAX_SCALE, Math.max(LIGHTBOX_MIN_SCALE, next));
  return Math.round(clamped * 100) / 100;
}

export function lightboxAlt(alt?: string | null, name?: string | null): string {
  const desc = alt?.trim();
  if (desc) return desc;
  const cleanName = name?.trim();
  return cleanName ? `Image preview: ${cleanName}` : "Expanded image preview";
}

function isReducedMotion(): boolean {
  return (
    reducedMotion() ||
    (typeof document !== "undefined" && document.documentElement.dataset.reduceMotion === "true")
  );
}

/** One picture full size, with zoom, pan, keyboard controls, and Download;
 * `video` plays a clip instead. When `src` is empty or null, opens in a loading state. */
export function Lightbox({
  src,
  name,
  alt,
  video = false,
  onClose,
}: {
  src?: string | null;
  name: string;
  alt?: string | null;
  video?: boolean;
  onClose: () => void;
}) {
  const close = useRef<HTMLButtonElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const [scale, setScale] = useState(LIGHTBOX_MIN_SCALE);
  const [offset, setOffset] = useState({ x: 0, y: 0 });
  const [dragging, setDragging] = useState(false);
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  const dragStart = useRef<{ x: number; y: number; ox: number; oy: number } | null>(null);
  const pinchStart = useRef<{ dist: number; scale: number } | null>(null);
  const canZoom = !video && Boolean(src);
  const noMotion = isReducedMotion();

  useModalFocus(box, true, undefined, onClose);
  useEffect(() => {
    close.current?.focus();
  }, []);

  function zoomTo(next: number) {
    const clamped = clampLightboxScale(next);
    setScale(clamped);
    if (clamped <= LIGHTBOX_MIN_SCALE) {
      setOffset({ x: 0, y: 0 });
    }
  }

  function resetZoom() {
    setScale(LIGHTBOX_MIN_SCALE);
    setOffset({ x: 0, y: 0 });
  }

  function onWheel(e: ReactWheelEvent<HTMLDivElement>) {
    if (!canZoom || e.deltaY === 0) return;
    e.preventDefault();
    zoomTo(scale + (e.deltaY < 0 ? LIGHTBOX_ZOOM_STEP : -LIGHTBOX_ZOOM_STEP));
  }

  function onKeyDown(e: ReactKeyboardEvent<HTMLDivElement>) {
    if (!canZoom) return;
    if (e.key === "+" || e.key === "=") {
      e.preventDefault();
      zoomTo(scale + LIGHTBOX_ZOOM_STEP);
    } else if (e.key === "-" || e.key === "_") {
      e.preventDefault();
      zoomTo(scale - LIGHTBOX_ZOOM_STEP);
    } else if (e.key === "0") {
      e.preventDefault();
      resetZoom();
    } else if (scale > LIGHTBOX_MIN_SCALE && e.key === "ArrowLeft") {
      e.preventDefault();
      setOffset((o) => ({ ...o, x: o.x + LIGHTBOX_PAN_STEP }));
    } else if (scale > LIGHTBOX_MIN_SCALE && e.key === "ArrowRight") {
      e.preventDefault();
      setOffset((o) => ({ ...o, x: o.x - LIGHTBOX_PAN_STEP }));
    } else if (scale > LIGHTBOX_MIN_SCALE && e.key === "ArrowUp") {
      e.preventDefault();
      setOffset((o) => ({ ...o, y: o.y + LIGHTBOX_PAN_STEP }));
    } else if (scale > LIGHTBOX_MIN_SCALE && e.key === "ArrowDown") {
      e.preventDefault();
      setOffset((o) => ({ ...o, y: o.y - LIGHTBOX_PAN_STEP }));
    }
  }

  function onPointerDown(e: ReactPointerEvent<HTMLImageElement>) {
    if (!canZoom) return;
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    e.currentTarget.setPointerCapture?.(e.pointerId);
    if (pointers.current.size === 2) {
      const [a, b] = Array.from(pointers.current.values());
      const dist = Math.hypot(b.x - a.x, b.y - a.y);
      if (dist > 0) pinchStart.current = { dist, scale };
      dragStart.current = null;
      setDragging(false);
    } else if (pointers.current.size === 1 && scale > LIGHTBOX_MIN_SCALE) {
      dragStart.current = { x: e.clientX, y: e.clientY, ox: offset.x, oy: offset.y };
      setDragging(true);
    }
  }

  function onPointerMove(e: ReactPointerEvent<HTMLImageElement>) {
    if (!pointers.current.has(e.pointerId)) return;
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pointers.current.size === 2 && pinchStart.current) {
      const [a, b] = Array.from(pointers.current.values());
      const dist = Math.hypot(b.x - a.x, b.y - a.y);
      if (dist > 0) {
        zoomTo(pinchStart.current.scale * (dist / pinchStart.current.dist));
      }
      return;
    }
    if (dragStart.current) {
      const { x, y, ox, oy } = dragStart.current;
      setOffset({ x: ox + (e.clientX - x), y: oy + (e.clientY - y) });
    }
  }

  function onPointerEnd(e: ReactPointerEvent<HTMLImageElement>) {
    pointers.current.delete(e.pointerId);
    if (e.currentTarget.hasPointerCapture?.(e.pointerId)) {
      e.currentTarget.releasePointerCapture?.(e.pointerId);
    }
    if (pointers.current.size < 2) pinchStart.current = null;
    if (pointers.current.size === 0) {
      dragStart.current = null;
      setDragging(false);
    }
  }

  const imageAlt = lightboxAlt(alt, name);
  return (
    <div
      ref={box}
      className="lightbox"
      role="dialog"
      aria-modal="true"
      aria-label="Image"
      onClick={onClose}
      onWheel={onWheel}
      onKeyDown={onKeyDown}
    >
      {src &&
        (video ? (
          <video src={src} controls autoPlay loop onClick={(e) => e.stopPropagation()} />
        ) : (
          <div className="lightbox-stage">
            <img
              src={src}
              alt={imageAlt}
              data-scale={scale}
              data-dragging={dragging ? "true" : undefined}
              draggable={false}
              onClick={(e) => e.stopPropagation()}
              onDoubleClick={(e) => {
                e.stopPropagation();
                if (scale > LIGHTBOX_MIN_SCALE) resetZoom();
                else zoomTo(2);
              }}
              onPointerDown={onPointerDown}
              onPointerMove={onPointerMove}
              onPointerUp={onPointerEnd}
              onPointerCancel={onPointerEnd}
              style={{
                transform: `translate3d(${offset.x}px, ${offset.y}px, 0) scale(${scale})`,
                cursor: scale > LIGHTBOX_MIN_SCALE ? (dragging ? "grabbing" : "grab") : "zoom-in",
                touchAction: "none",
                transition: noMotion || dragging ? "none" : undefined,
              }}
            />
          </div>
        ))}
      <div className="lightbox-buttons" onClick={(e) => e.stopPropagation()}>
        {src ? (
          <a className="button quiet" href={src} download={name}>
            Download
          </a>
        ) : (
          <span className="button" role="status" aria-busy="true">
            Loading {name}…
          </span>
        )}
        {canZoom && (
          <>
            <button
              type="button"
              className="quiet"
              aria-label="Zoom out"
              disabled={scale <= LIGHTBOX_MIN_SCALE}
              onClick={() => zoomTo(scale - LIGHTBOX_ZOOM_STEP)}
            >
              -
            </button>
            <span className="lightbox-scale" data-testid="lightbox-scale" data-scale={scale}>
              {Math.round(scale * 100)}%
            </span>
            <button
              type="button"
              className="quiet"
              aria-label="Zoom in"
              disabled={scale >= LIGHTBOX_MAX_SCALE}
              onClick={() => zoomTo(scale + LIGHTBOX_ZOOM_STEP)}
            >
              +
            </button>
            <button
              type="button"
              className="quiet"
              aria-label="Reset zoom"
              disabled={scale === LIGHTBOX_MIN_SCALE && offset.x === 0 && offset.y === 0}
              onClick={resetZoom}
            >
              Reset
            </button>
          </>
        )}
        <button ref={close} type="button" className="quiet" onClick={onClose}>
          Close
        </button>
      </div>
    </div>
  );
}
