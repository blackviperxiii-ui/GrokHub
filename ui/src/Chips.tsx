import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { chipOutcome, quickChips, type ChipSurface, type QuickChip, type SessionMode } from "./api";
import { dialogOpen } from "./chatKeys";
import { CHIP_ROW_MAX, ChipItem } from "./features/composer-chips/ChipItem";
import { ComposerChips } from "./features/composer-chips/ComposerChips";
import { onGameSession } from "./gameSession";
import { revealItem, usePeek } from "./peek";

export { CHIP_ROW_MAX, HIDE_TIP } from "./features/composer-chips/ChipItem";
/** How long the box sits still before its row is asked for again. */
export const DRAFT_SETTLE_MS = 250;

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

/** One shared set of quick / suggestion / fix chips. By default a centered
 * strip under a page's header, wrapping into more centered rows. Chat's
 * `composer` variant sits in the composer's button row instead, on one line
 * with `+N` for the chips that don't fit. Add/remove motion is CSS; Reduce
 * motion turns it off. */
export function QuickChips({
  chips,
  label = "Suggestions",
  busy = false,
  keys = true,
  reserve = false,
  variant = "default",
  onTap,
  onHide,
}: {
  chips: readonly StripChip[];
  label?: string;
  busy?: boolean;
  keys?: boolean;
  /** Keep one-row height while empty so the first chip does not push content. */
  reserve?: boolean;
  variant?: "default" | "composer";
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
    const buttons = Array.from(
      list.querySelectorAll<HTMLButtonElement>(".quick-chip-item:not([hidden]) > button:not(:disabled)"),
    );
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
    // Every chip in the composer's row is in full view: nothing to reveal.
    if (variant === "composer") return;
    const item = next.closest<HTMLElement>(".quick-chip-item");
    const items = Array.from(list.children) as HTMLElement[];
    const itemIdx = item ? items.indexOf(item) : -1;
    if (itemIdx >= 0) revealItem(list, itemIdx, dir, "x");
  }

  if (variant === "composer") {
    return (
      <ComposerChips chips={chips} label={label} busy={busy} onKeyDown={onKeyDown} onTap={onTap} onHide={onHide} />
    );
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
        {chips.map((chip, slot) => (
          <ChipItem key={chip.id} chip={chip} slot={slot} busy={busy} onTap={onTap} onHide={onHide && ((it) => onHide(it))} />
        ))}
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
 * `busy` or not `active` the row is empty when `hideWhileBusy` is set (Chat).
 * `picked` and `hide` teach the ranker, and either one asks for a fresh row. */
export function useChipRow({
  surface,
  conversationId,
  draft = "",
  mode,
  turn = 0,
  busy = false,
  active = true,
  hideWhileBusy = false,
  runGen = 0,
}: {
  surface: ChipSurface;
  conversationId?: string;
  draft?: string;
  mode?: SessionMode;
  turn?: number;
  busy?: boolean;
  active?: boolean;
  /** Hide chips immediately on render while busy and discard stale pre-run rows. */
  hideWhileBusy?: boolean;
  /** Per-conversation run generation tag so stale async responses never flash. */
  runGen?: number;
}) {
  const [chipsState, setChipsState] = useState<{
    chat: string | undefined;
    gen: number;
    rows: QuickChip[];
  }>({
    chat: conversationId,
    gen: runGen,
    rows: [],
  });
  const [nonce, setNonce] = useState(0);
  const wanted = active && !busy;
  useEffect(() => {
    if (!wanted) return;
    let live = true;
    const reqChat = conversationId;
    const reqGen = runGen;
    const ask = () =>
      quickChips(surface, reqChat, draft, mode).then(
        (row) => {
          if (live) setChipsState({ chat: reqChat, gen: reqGen, rows: row });
        },
        () => {
          if (live) setChipsState({ chat: reqChat, gen: reqGen, rows: [] });
        },
      );
    const timer = setTimeout(() => void ask(), draft ? DRAFT_SETTLE_MS : 0);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [wanted, surface, conversationId, draft, mode, turn, nonce, runGen]);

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
    setChipsState({ chat: conversationId, gen: runGen, rows: [] });
    void chipOutcome(surface, chip.id, true).then(
      () => setNonce((n) => n + 1),
      () => setNonce((n) => n + 1),
    );
  }

  function hide(chip: QuickChip) {
    setChipsState((now) => ({
      chat: conversationId,
      gen: runGen,
      rows:
        now.chat === conversationId && (!hideWhileBusy || now.gen === runGen)
          ? now.rows.filter((c) => c.id !== chip.id)
          : [],
    }));
    void chipOutcome(surface, chip.id, false).then(
      () => setNonce((n) => n + 1),
      () => setNonce((n) => n + 1),
    );
  }

  // Non-Chat surfaces keep previous rows disabled while busy; Chat opts into
  // hideWhileBusy so chips disappear immediately and wait for a fresh row after settlement.
  const chips =
    active &&
    (!hideWhileBusy || !busy) &&
    chipsState.chat === conversationId &&
    (!hideWhileBusy || chipsState.gen === runGen)
      ? chipsState.rows
      : [];
  return { chips, picked, hide };
}
