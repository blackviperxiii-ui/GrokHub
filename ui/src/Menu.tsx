/** Shared flat menu primitive: a `role="menu"` surface of `MenuItem`s with
 * ArrowUp/ArrowDown focus movement and Escape to close. */
import {
  forwardRef,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
} from "react";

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

export const Menu = forwardRef<HTMLDivElement, MenuProps>(function Menu(
  { children, className, style, "aria-label": ariaLabel, onClose, onKeyDown, onClick },
  ref,
) {
  function handleKey(event: ReactKeyboardEvent<HTMLDivElement>) {
    onKeyDown?.(event);
    if (event.defaultPrevented) return;
    if (event.key === "Escape") {
      event.preventDefault();
      onClose?.();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const items = [
        ...event.currentTarget.querySelectorAll<HTMLElement>(
          '[role="menuitem"]:not(:disabled):not([aria-disabled="true"])',
        ),
      ];
      if (items.length === 0) return;
      const at = items.indexOf(document.activeElement as HTMLElement);
      const step = event.key === "ArrowDown" ? 1 : -1;
      const next = at < 0 ? 0 : (at + step + items.length) % items.length;
      items[next]?.focus();
    }
  }

  return (
    <div
      ref={ref}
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
