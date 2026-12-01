import type { CSSProperties, HTMLAttributes, ReactNode } from "react";

function joinClass(base: string, extra?: string): string {
  return extra ? `${base} ${extra}` : base;
}

export type PageShellElement = "section" | "div" | "main";

export interface PageShellProps extends HTMLAttributes<HTMLElement> {
  /** Underlying landmark or container element. Defaults to `section`. */
  as?: PageShellElement;
  children: ReactNode;
}

/**
 * Full-area fluid container that owns `container: page / inline-size` and expands
 * to fill both the width and height of the open workspace area without narrow
 * fixed page caps.
 */
export function PageShell({ as = "section", className, children, ...rest }: PageShellProps) {
  const Tag = as;
  return (
    <Tag className={joinClass("page-shell", className)} data-layout-shell="true" {...rest}>
      {children}
    </Tag>
  );
}

export type FluidGridElement = "div" | "ul" | "ol";

export interface FluidGridProps extends HTMLAttributes<HTMLElement> {
  /** Element tag (`div`, `ul`, or `ol`). Defaults to `div`. */
  as?: FluidGridElement;
  /** Minimum track width used by `repeat(auto-fill, minmax(min(100%, var(--grid-min)), 1fr))`. */
  minItemWidth?: string;
  children: ReactNode;
}

/**
 * Responsive card/tile grid whose column count grows continuously with the
 * available container width.
 */
export function FluidGrid({
  as = "div",
  minItemWidth,
  className,
  style,
  children,
  ...rest
}: FluidGridProps) {
  const mergedStyle: CSSProperties | undefined = minItemWidth
    ? ({ ...style, "--grid-min": minItemWidth } as CSSProperties)
    : style;
  if (as === "ul") {
    return (
      <ul
        className={joinClass("fluid-grid", className)}
        style={mergedStyle}
        {...(rest as HTMLAttributes<HTMLUListElement>)}
      >
        {children}
      </ul>
    );
  }
  if (as === "ol") {
    return (
      <ol
        className={joinClass("fluid-grid", className)}
        style={mergedStyle}
        {...(rest as HTMLAttributes<HTMLOListElement>)}
      >
        {children}
      </ol>
    );
  }
  return (
    <div
      className={joinClass("fluid-grid", className)}
      style={mergedStyle}
      {...(rest as HTMLAttributes<HTMLDivElement>)}
    >
      {children}
    </div>
  );
}

export type ProseMeasureElement = "div" | "p" | "article";

export interface ProseMeasureProps extends HTMLAttributes<HTMLElement> {
  /** Element tag (`div`, `p`, or `article`). Defaults to `div`. */
  as?: ProseMeasureElement;
  children: ReactNode;
}

/** Caps running prose at a readable line measure (`<= 72ch`) inside wide layouts. */
export function ProseMeasure({ as = "div", className, children, ...rest }: ProseMeasureProps) {
  const Tag = as;
  return (
    <Tag className={joinClass("prose-measure", className)} data-prose="true" {...rest}>
      {children}
    </Tag>
  );
}

export interface SplitPaneProps extends HTMLAttributes<HTMLDivElement> {
  /** Custom CSS grid-template-columns value for wide containers. */
  ratio?: string;
  children: ReactNode;
}

/**
 * Two-region layout that renders side by side when `page` has room and stacks
 * into a single column automatically inside narrow `@container page` frames.
 */
export function SplitPane({ ratio, className, style, children, ...rest }: SplitPaneProps) {
  const mergedStyle: CSSProperties | undefined = ratio
    ? ({ ...style, "--split-cols": ratio } as CSSProperties)
    : style;
  return (
    <div className={joinClass("split-pane", className)} style={mergedStyle} {...rest}>
      {children}
    </div>
  );
}
