/** Shared flat menu primitive: a `role="menu"` surface of `MenuItem`s with
 * ArrowUp/ArrowDown/Home/End focus movement, Escape to close, and viewport
 * clamp/flip so the panel stays on screen. */
import {
  forwardRef,
  useLayoutEffect,
  useRef,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
  type Ref,
} from "react";
import { placeMenuInViewport } from "./menuPlacement";

export type MenuProps = {
  children: ReactNode;
  className?: string;
  style?: CSSProperties;
  "aria-label"?: string;
  /** Close the menu on Escape. Optional. */
  onClose?: () => void;
  onKeyDown?: (event: ReactKeyboardEvent<HTMLDivElement>) => void;
  onClick?: (event: ReactMouseEvent<HTMLDivElement>) => void;
};

function assignRef<T>(ref: Ref<T> | undefined, value: T | null) {
  if (!ref) return;
  if (typeof ref === "function") ref(value);
  else ref.current = value;
}

function enabledItems(root: HTMLElement): HTMLElement[] {
  return [
    ...root.querySelectorAll<HTMLElement>(
      '[role="menuitem"]:not(:disabled):not([aria-disabled="true"])',
    ),
  ];
}

export const Menu = forwardRef<HTMLDivElement, MenuProps>(function Menu(
  { children, className, style, "aria-label": ariaLabel, onClose, onKeyDown, onClick },
  ref,
) {
  const nodeRef = useRef<HTMLDivElement | null>(null);

  useLayoutEffect(() => {
    const el = nodeRef.current;
    if (!el) return;
    placeMenuInViewport(el);
  });

  function handleKey(event: ReactKeyboardEvent<HTMLDivElement>) {
    onKeyDown?.(event);
    if (event.defaultPrevented) return;
    if (event.key === "Escape") {
      event.preventDefault();
      onClose?.();
      return;
    }
    const items = enabledItems(event.currentTarget);
    if (items.length === 0) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const at = items.indexOf(document.activeElement as HTMLElement);
      const step = event.key === "ArrowDown" ? 1 : -1;
      const next = at < 0 ? 0 : (at + step + items.length) % items.length;
      items[next]?.focus();
      return;
    }
    if (event.key === "Home" || event.key === "End") {
      event.preventDefault();
      items[event.key === "Home" ? 0 : items.length - 1]?.focus();
    }
  }

  return (
    <div
      ref={(node) => {
        nodeRef.current = node;
        assignRef(ref, node);
      }}
      className={className}
      style={style}
      role="menu"
      aria-label={ariaLabel}
      onKeyDown={handleKey}
      onClick={onClick}
    >
      {children}
    </div>
  );
});

export type MenuItemProps = {
  children: ReactNode;
  className?: string;
  style?: CSSProperties;
  disabled?: boolean;
  onClick?: () => void;
  onKeyDown?: (event: ReactKeyboardEvent<HTMLButtonElement>) => void;
  "aria-checked"?: boolean | "true" | "false";
};

/** A single `role="menuitem"` action. */
export const MenuItem = forwardRef<HTMLButtonElement, MenuItemProps>(function MenuItem(
  { children, className, style, disabled, onClick, onKeyDown, "aria-checked": ariaChecked },
  ref,
) {
  return (
    <button
      ref={ref}
      type="button"
      role="menuitem"
      className={className}
      style={style}
      disabled={disabled}
      aria-checked={ariaChecked}
      onClick={onClick}
      onKeyDown={onKeyDown}
    >
      {children}
    </button>
  );
});
