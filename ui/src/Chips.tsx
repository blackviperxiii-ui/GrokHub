import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { chipOutcome, quickChips, type ChipSurface, type QuickChip, type SessionMode } from "./api";
import { dialogOpen } from "./chatKeys";
import { onGameSession } from "./gameSession";
import { revealItem, usePeek } from "./peek";

/** Alt+1..3 still map to the first three chips; the strip may show more and wrap. */
export const CHIP_ROW_MAX = 3;
/** How long the box sits still before its row is asked for again. */
export const DRAFT_SETTLE_MS = 250;
export const HIDE_TIP = "Hide this suggestion";

/** One item in the shared QuickChips strip (engine, reply, or offer). */
export type StripChip = {
  id: string;
  label: string;
  primary?: boolean;
  quiet?: boolean;
  title?: string;
  /** When false, no ×. Default true when `onHide` is passed. */
  hideable?: boolean;
};

/** The chip's tip: why it is here, and its key. */
export function chipTip(chip: QuickChip, slot: number): string {
  const why = chip.hint.trim() ? `Why this? ${chip.hint.trim()}` : chip.value;
  return `${why}  (Alt+${slot + 1})`;
}

/** The row's key for Alt+1, Alt+2 and Alt+3; layouts that type a symbol
 * with Alt still report the digit key. */
export function chipSlotOf(event: { altKey: boolean; ctrlKey: boolean; metaKey: boolean; code: string }): number | null {
  if (!event.altKey || event.ctrlKey || event.metaKey) return null;
  const m = /^Digit([1-9])$/.exec(event.code);
  if (!m) return null;
  const slot = Number(m[1]) - 1;
  return slot < CHIP_ROW_MAX ? slot : null;
}

function toStrip(chip: QuickChip): StripChip {
  return {
    id: chip.id,
    label: chip.label,
    primary: chip.primary,
    title: chipTip(chip, 0),
    hideable: true,
  };
}

/** One shared strip of quick / suggestion / fix chips: centered under the
 * tab or header, never under the composer. Chips wrap into more centered
 * rows. Add/remove motion is CSS; Reduce motion turns it off. */
export function QuickChips({
  chips,
  label = "Suggestions",
  busy = false,
  keys = true,
  reserve = false,
  onTap,
  onHide,
}: {
  chips: readonly StripChip[];
  label?: string;
  busy?: boolean;
  keys?: boolean;
  /** Keep one-row height while empty so the first chip does not push content. */
  reserve?: boolean;
  onTap: (chip: StripChip) => void;
  onHide?: (chip: StripChip) => void;
}) {
  const row = useRef<HTMLDivElement>(null);
  const open = chips.length > 0;
  usePeek(row, "x", chips.length);
  useLayoutEffect(() => {
    if (!keys || busy || chips.length === 0) return;
    const onKey = (event: globalThis.KeyboardEvent) => {
      const slot = chipSlotOf(event);
      if (slot === null || !chips[slot] || dialogOpen()) return;
      event.preventDefault();
      onTap(chips[slot]);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [keys, busy, chips, onTap]);

  if (!open && !reserve) return null;
  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (
      event.key !== "ArrowLeft" &&
      event.key !== "ArrowRight" &&
      event.key !== "Home" &&
      event.key !== "End"
    ) {
      return;
    }
    const list = event.currentTarget;
    const buttons = Array.from(list.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
    const from = buttons.indexOf(document.activeElement as HTMLButtonElement);
    if (from < 0 || buttons.length === 0) return;
    const dir: 1 | -1 = event.key === "ArrowRight" || event.key === "End" ? 1 : -1;
    const to =
      event.key === "Home"
        ? 0
        : event.key === "End"
          ? buttons.length - 1
          : Math.min(Math.max(from + dir, 0), buttons.length - 1);
    event.preventDefault();
    if (to === from) return;
    const next = buttons[to];
    next.focus({ preventScroll: true });
    const item = next.closest<HTMLElement>(".quick-chip-item");
    const items = Array.from(list.children) as HTMLElement[];
    const itemIdx = item ? items.indexOf(item) : -1;
    if (itemIdx >= 0) revealItem(list, itemIdx, dir, "x");
  }

  return (
    <div
      className="quick-chips"
      data-open={open ? "true" : "false"}
      data-reserve={reserve && !open ? "true" : undefined}
      role="group"
      aria-label={label}
      aria-hidden={!open ? true : undefined}
    >
      <div ref={row} className="quick-chips-items" onKeyDown={onKeyDown}>
        {chips.map((chip, slot) => {
          const hideable = chip.hideable !== false && Boolean(onHide);
          const tip =
            chip.title ??
            (slot < CHIP_ROW_MAX ? `${chip.label}  (Alt+${slot + 1})` : chip.label);
          return (
            <span key={chip.id} className="quick-chip-item">
              <button
                type="button"
                className={
                  chip.quiet
                    ? "quick-chip quiet"
                    : chip.primary
                      ? "quick-chip primary"
                      : "quick-chip"
                }
                title={tip}
                disabled={busy}
                onClick={() => onTap(chip)}
              >
                {chip.label}
              </button>
              {hideable && (
                <button
                  type="button"
                  className="quick-chip-hide"
                  aria-label={`Hide ${chip.label}`}
                  title={HIDE_TIP}
                  onClick={() => onHide?.(chip)}
                >
                  ×
                </button>
              )}
            </span>
          );
        })}
      </div>
    </div>
  );
}

/** Engine chips as strip items (tips include Alt slots). */
export function engineStripChips(chips: readonly QuickChip[]): StripChip[] {
  return chips.map((chip, slot) => ({
    ...toStrip(chip),
    title: chipTip(chip, slot),
  }));
}

/** A surface's row from the shell's chip engine. It is asked for again when
 * the chat, its box (once typing settles), its mode or `turn` changes; while
 * `busy` or not `active` the row is empty. `picked` and `hide` teach the
 * ranker, and either one asks for a fresh row. */
export function useChipRow({
  surface,
  conversationId,
  draft = "",
  mode,
  turn = 0,
  busy = false,
  active = true,
}: {
  surface: ChipSurface;
  conversationId?: string;
  draft?: string;
  mode?: SessionMode;
  turn?: number;
  busy?: boolean;
  active?: boolean;
}) {
  const [chipsState, setChipsState] = useState<{ chat: string | undefined; rows: QuickChip[] }>({
    chat: conversationId,
    rows: [],
  });
  const [nonce, setNonce] = useState(0);
  const wanted = active && !busy;
  useEffect(() => {
    if (!wanted) return;
    let live = true;
    const ask = () =>
      quickChips(surface, conversationId, draft, mode).then(
        (row) => {
          if (live) setChipsState({ chat: conversationId, rows: row });
        },
        () => {
          if (live) setChipsState({ chat: conversationId, rows: [] });
        },
      );
    const timer = setTimeout(() => void ask(), draft ? DRAFT_SETTLE_MS : 0);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [wanted, surface, conversationId, draft, mode, turn, nonce]);

  // A game starting or closing changes the note offers: ask again.
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let live = true;
    void onGameSession(() => setNonce((n) => n + 1)).then(
      (off) => {
        if (live) unlisten = off;
        else off();
      },
      () => {},
    );
    return () => {
      live = false;
      unlisten?.();
    };
  }, []);

  function picked(chip: QuickChip) {
    setChipsState({ chat: conversationId, rows: [] });
    void chipOutcome(surface, chip.id, true).then(
      () => setNonce((n) => n + 1),
      () => setNonce((n) => n + 1),
    );
  }

  function hide(chip: QuickChip) {
    setChipsState((now) => ({
      chat: conversationId,
      rows: now.chat === conversationId ? now.rows.filter((c) => c.id !== chip.id) : [],
    }));
    void chipOutcome(surface, chip.id, false).then(
      () => setNonce((n) => n + 1),
      () => setNonce((n) => n + 1),
    );
  }

  // While a reply runs the strip stays, its chips off (QuickChips `busy`), so
  // the layout does not drop on Send and jump back when the reply ends.
  const chips = active && chipsState.chat === conversationId ? chipsState.rows : [];
  return { chips, picked, hide };
}
