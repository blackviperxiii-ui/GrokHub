import { useEffectEvent, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { flushSync } from "react-dom";
import type { RowHold, StripChip } from "../../Chips";
import { reducedMotion } from "../../rubberBand";
import { ChipItem } from "./ChipItem";
import { moveChipFocus, useSlotKeys, useTabStop, type ChipTap } from "./chipKeys";
import { ComposerChipOverflow, MORE_ID } from "./ComposerChipOverflow";
import { planComposerChips, type ChipPlan } from "./composerChipLayout";
import "./composer-chips.css";

type Plan = ChipPlan & {
  /** Chips whose label is cut off. */
  cut: readonly string[];
};

/** Every chip inline: the plan until there is a layout to measure. */
const ALL_INLINE: Plan = {
  layout: "row",
  align: "center",
  shown: Infinity,
  firstWidth: null,
  padStart: 0,
  padEnd: 0,
  cut: [],
};

const SETTLE = { duration: 120, easing: "cubic-bezier(0.2, 0, 0, 1)" };

const itemsOf = (root: HTMLElement) =>
  Array.from(root.querySelectorAll<HTMLElement>(".quick-chips-items > .quick-chip-item"));

const samePlan = (a: Plan, b: Plan) => JSON.stringify(a) === JSON.stringify(b);

/** Lay everything out at its natural width for a moment and plan from that.
 * Null when there is no layout: a hidden tab, or a test without one. */
function measure(root: HTMLElement): Plan | null {
  const toolbar = root.closest<HTMLElement>(".composer-toolbar");
  const left = toolbar?.querySelector<HTMLElement>(".composer-toolbar-left");
  const right = toolbar?.querySelector<HTMLElement>(".composer-toolbar-right");
  if (!toolbar || !left || !right || toolbar.offsetWidth === 0) return null;
  toolbar.dataset.measuring = "true";
  try {
    const items = itemsOf(root);
    const labels = items.map((item) => item.querySelector<HTMLElement>(".quick-chip-label"));
    const rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
    const plan = planComposerChips({
      toolbar: toolbar.offsetWidth,
      left: left.offsetWidth,
      right: right.offsetWidth,
      gap: parseFloat(getComputedStyle(toolbar).columnGap) || 8,
      // The width of .composer-chip-more.
      more: 2.75 * rem,
      // offsetWidth ignores the enter animation's scale but rounds; the half
      // pixel keeps a rounded-down row from touching the side buttons.
      chips: items.map((item, i) => ({ full: item.offsetWidth + 0.5, label: labels[i]?.offsetWidth ?? 0 })),
    });
    const cut = items.flatMap((item, i) => {
      const label = labels[i];
      const short = label !== null && label.scrollWidth > label.offsetWidth;
      return short || (i === 0 && plan.firstWidth !== null) ? [item.dataset.chipId ?? ""] : [];
    });
    return { ...plan, cut };
  } finally {
    delete toolbar.dataset.measuring;
  }
}

/** The quick chips inside the composer's button row: centered on the composer
 * when there is room, else in the space the side buttons leave, with `+N` for
 * those that don't fit. One Tab stop: the arrows move between the chips, and
 * a tap or a × hands the focus back to the box. */
export function ComposerChips({
  chips,
  label,
  busy,
  keys,
  hold,
  onTap,
  onHide,
}: {
  chips: readonly StripChip[];
  label: string;
  busy: boolean;
  /** Alt+1..3 tap the chips in the row. */
  keys: boolean;
  /** Says when the pointer or the keyboard is on the row. */
  hold?: RowHold;
  onTap: (chip: StripChip, tap: ChipTap) => void;
  onHide?: (chip: StripChip) => void;
}) {
  const root = useRef<HTMLDivElement>(null);
  const [plan, setPlan] = useState<Plan>(ALL_INLINE);
  /** Chips to try, in order, for the focus a removed control had. */
  const refocus = useRef<string[] | null>(null);
  /** Where the chips stood when one was dismissed, so the rest can glide. */
  const before = useRef<Map<string, number> | null>(null);
  const names = JSON.stringify(chips.map((c) => [c.id, c.label, c.primary, c.hideable]));
  const shown = Math.min(plan.shown, chips.length);
  const overflow = chips.slice(shown);
  const { stop, onFocus } = useTabStop([
    ...chips
      .slice(0, shown)
      .filter((c) => !busy || (onHide && c.hideable !== false))
      .map((c) => c.id),
    ...(overflow.length > 0 ? [MORE_ID] : []),
  ]);
  useSlotKeys(chips.slice(0, shown), keys && !busy, tap, root);

  // New chips, or a busy flip that swaps the side buttons: plan before paint.
  // Always a fresh object, so the effect after it runs for every change.
  useLayoutEffect(() => {
    const next = root.current ? measure(root.current) : null;
    setPlan((now) => next ?? { ...now });
  }, [names, busy]);

  // After a plan lands: put the focus back and let kept chips glide.
  useLayoutEffect(() => {
    const el = root.current;
    if (!el) return;
    const items = itemsOf(el);
    if (items.some((item) => item.hidden && item.contains(document.activeElement))) {
      el.querySelector<HTMLElement>(".composer-chip-more")?.focus({ preventScroll: true });
    }
    if (refocus.current) {
      focusFirst(el, refocus.current);
      refocus.current = null;
    }
    const from = before.current;
    before.current = null;
    if (!from || reducedMotion() || document.documentElement.dataset.reduceMotion === "true") return;
    for (const item of items) {
      const was = from.get(item.dataset.chipId ?? "");
      const shift = was === undefined || item.hidden ? 0 : was - item.getBoundingClientRect().left;
      if (shift) item.animate?.([{ translate: `${shift}px 0` }, { translate: "0 0" }], SETTLE);
    }
  }, [plan]);

  const replan = useEffectEvent((frame: { id: number }) => {
    const el = root.current;
    const next = el && measure(el);
    if (!el || !next || samePlan(next, plan)) return;
    const land = () => {
      if (
        next.shown >= chips.length &&
        el.querySelector(".composer-chip-overflow")?.contains(document.activeElement)
      ) {
        refocus.current = overflow.map((c) => c.id);
      }
      setPlan(next);
    };
    // Same layout: apply before this frame paints. A row that comes or goes
    // changes the composer's height, which the log above also watches; that
    // waits a frame, or the browser reports a ResizeObserver loop.
    if (next.layout === plan.layout) flushSync(land);
    else {
      cancelAnimationFrame(frame.id);
      frame.id = requestAnimationFrame(land);
    }
  });
  useLayoutEffect(() => {
    const toolbar = root.current?.closest(".composer-toolbar");
    if (!toolbar || typeof ResizeObserver === "undefined") return;
    const frame = { id: 0 };
    const watch = new ResizeObserver(() => replan(frame));
    for (const el of [toolbar, ...toolbar.querySelectorAll(".composer-toolbar-left, .composer-toolbar-right")]) {
      watch.observe(el);
    }
    const onFonts = () => replan(frame);
    document.fonts?.addEventListener?.("loadingdone", onFonts);
    return () => {
      cancelAnimationFrame(frame.id);
      watch.disconnect();
      document.fonts?.removeEventListener?.("loadingdone", onFonts);
    };
  }, []);

  /** Back to typing. A finger's tap leaves the focus: the box would bring up
   * the on-screen keyboard. */
  function toBox(byKey: boolean) {
    if (!byKey && window.matchMedia?.("(pointer: coarse)")?.matches) return;
    root.current?.closest("form")?.querySelector("textarea")?.focus({ preventScroll: true });
  }

  function tap(chip: StripChip, how: ChipTap) {
    onTap(chip, how);
    toBox(how.byKey);
  }

  function hide(chip: StripChip, from: "row" | "list", byKey: boolean) {
    const el = root.current;
    if (el) {
      before.current = new Map(
        itemsOf(el)
          .filter((item) => !item.hidden)
          .map((item) => [item.dataset.chipId ?? "", item.getBoundingClientRect().left]),
      );
    }
    const at = overflow.findIndex((c) => c.id === chip.id);
    const near = [...overflow.slice(at + 1), ...overflow.slice(0, at).reverse()].map((c) => c.id);
    // The list stays open under a pointer, so the next one is a click away.
    if (from === "list" && !byKey && near.length > 0) refocus.current = near;
    else toBox(byKey);
    onHide?.(chip);
  }

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    const all = (sel: string) => Array.from(event.currentTarget.querySelectorAll<HTMLElement>(sel));
    if ((event.target as HTMLElement).closest(".composer-chip-list")) {
      moveChipFocus(
        event,
        all(".composer-chip-list > .quick-chip-item"),
        ["ArrowUp", "ArrowLeft"],
        ["ArrowDown", "ArrowRight"],
      );
      return;
    }
    const row = all(".quick-chips-items > .quick-chip-item:not([hidden]), .composer-chip-more");
    moveChipFocus(event, row, ["ArrowLeft"], ["ArrowRight"]);
  }

  return (
    <div
      ref={root}
      className="quick-chips composer-chips"
      role="toolbar"
      aria-label={label}
      onKeyDown={onKeyDown}
      onFocus={(event) => {
        onFocus(event);
        hold?.onFocus(event);
      }}
      onBlur={hold?.onBlur}
      onPointerEnter={hold?.onPointerEnter}
      onPointerLeave={hold?.onPointerLeave}
      data-open="true"
      data-layout={plan.layout}
      data-align={plan.align}
      style={{ paddingLeft: plan.padStart, paddingRight: plan.padEnd }}
    >
      <div className="quick-chips-items">
        {chips.map((chip, slot) => (
          <ChipItem
            key={chip.id}
            chip={chip}
            slot={keys ? slot : null}
            busy={busy}
            view={{
              hidden: slot >= shown,
              width: slot === 0 ? plan.firstWidth : null,
              cut: plan.cut.includes(chip.id),
              tabStop: chip.id === stop,
            }}
            onTap={tap}
            onHide={onHide && ((gone, byKey) => hide(gone, "row", byKey))}
          />
        ))}
      </div>
      {overflow.length > 0 && (
        <ComposerChipOverflow
          chips={overflow}
          busy={busy}
          tabStop={stop === MORE_ID}
          onTap={tap}
          onHide={onHide && ((gone, byKey) => hide(gone, "list", byKey))}
        />
      )}
    </div>
  );
}

/** Focus the first of `ids` on screen: its chip, or its × while a reply keeps
 * the chip off. A chip under a closed `+N` means `+N`; none left, the box. */
function focusFirst(root: HTMLElement, ids: readonly string[]) {
  for (const id of ids) {
    const at = root.querySelectorAll<HTMLElement>(`[data-chip-id="${CSS.escape(id)}"]:not([hidden])`);
    const target =
      at[at.length - 1]?.querySelector<HTMLElement>("button:not(:disabled)") ??
      (root.querySelector(`[data-chip-id="${CSS.escape(id)}"][hidden]`) &&
        root.querySelector<HTMLElement>(".composer-chip-more"));
    if (target) {
      target.focus({ preventScroll: true });
      return;
    }
  }
  root.closest("form")?.querySelector("textarea")?.focus({ preventScroll: true });
}
