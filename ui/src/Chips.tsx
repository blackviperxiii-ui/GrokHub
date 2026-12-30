import { useEffect, useRef, useState } from "react";
import {
  chipOutcome,
  quickChips,
  settleHiddenChip,
  type ChipSurface,
  type HiddenChipAnswer,
  type QuickChip,
  type SessionMode,
} from "./api";
import { moveFocusAcross, useSlotKeys, type ChipTap } from "./features/composer-chips/chipKeys";
import { ChipItem } from "./features/composer-chips/ChipItem";
import { ComposerChips } from "./features/composer-chips/ComposerChips";
import { onGameSession } from "./gameSession";

export { HIDE_TIP } from "./features/composer-chips/ChipItem";
export { CHIP_ROW_MAX, chipSlotOf } from "./features/composer-chips/chipKeys";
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

/** The chip's tip: why it is here, else what it sends. The row adds its key. */
export function chipTip(chip: QuickChip): string {
  return chip.hint.trim() ? `Why this? ${chip.hint.trim()}` : chip.value;
}

function toStrip(chip: QuickChip): StripChip {
  return {
    id: chip.id,
    label: chip.label,
    primary: chip.primary,
    title: chipTip(chip),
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
  onTap: (chip: StripChip, tap: ChipTap) => void;
  onHide?: (chip: StripChip) => void;
}) {
  const open = chips.length > 0;
  // The composer has its own: only the chips it has room for take a key.
  useSlotKeys(chips, variant !== "composer" && keys && !busy, onTap);

  if (!open && !reserve) return null;
  if (variant === "composer") {
    return (
      <ComposerChips chips={chips} label={label} busy={busy} keys={keys} onTap={onTap} onHide={onHide} />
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
      <div className="quick-chips-items" onKeyDown={moveFocusAcross}>
        {chips.map((chip, slot) => (
          <ChipItem key={chip.id} chip={chip} slot={keys ? slot : null} busy={busy} onTap={onTap} onHide={onHide && ((it) => onHide(it))} />
        ))}
      </div>
    </div>
  );
}

/** Engine chips as strip items. */
export function engineStripChips(chips: readonly QuickChip[]): StripChip[] {
  return chips.map(toStrip);
}

/** A chip just hidden with ×, while its Undo is on offer. */
type HiddenChip = {
  chip: QuickChip;
  /** Its place in the row, and how many the row had. */
  at: number;
  of: number;
  surface: ChipSurface;
  chat: string | undefined;
  /** Set once the shell has hidden it: Undo waits for that. */
  done: Promise<unknown>;
  /** Counts hides, so each gets its own note and time. */
  n: number;
};

/** An undone chip, back in its place until the row moves on. */
type RestoredChip = { chip: QuickChip; at: number; of: number; when: string };

function withRestored(rows: QuickChip[], back: RestoredChip | null): QuickChip[] {
  if (!back) return rows;
  const others = rows.filter((c) => c.id !== back.chip.id);
  others.splice(back.at, 0, back.chip);
  return others.slice(0, Math.max(back.of, back.at + 1));
}

/** What `useChipRow` gives a page. */
export type QuickChipState = ReturnType<typeof useChipRow>;

/** A surface's row from the shell's chip engine. It is asked for again when
 * the chat, its box (once typing settles), its mode or `turn` changes; while
 * `busy` or not `active` the row is empty. `picked` teaches the ranker and
 * `hide` keeps a chip away for a while; either one asks for a fresh row.
 * `settleHidden` then undoes the hide or makes it final. */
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

  const [restored, setRestored] = useState<RestoredChip | null>(null);
  const when = JSON.stringify([surface, conversationId, draft, mode, turn]);
  // Gone for good once the row moves on: coming back to the same draft asks
  // for a fresh row, which may offer the chip itself.
  if (restored && restored.when !== when) setRestored(null);

  // A game starting or closing changes the note offers: ask again.
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let live = true;
    void onGameSession(() => {
      setRestored(null);
      setNonce((n) => n + 1);
    }).then(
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

  const hides = useRef(0);
  const [hidden, setHidden] = useState<HiddenChip | null>(null);
  const refresh = () => setNonce((n) => n + 1);

  // While a reply runs the strip stays, its chips off (QuickChips `busy`), so
  // the layout does not drop on Send and jump back when the reply ends.
  const chips =
    active && chipsState.chat === conversationId
      ? withRestored(chipsState.rows, restored)
      : [];

  function picked(chip: QuickChip) {
    setChipsState({ chat: conversationId, rows: [] });
    setRestored(null);
    setHidden(null);
    void chipOutcome(surface, chip.id, true).then(refresh, refresh);
  }

  /** ×: "not now". The chip stays away for a few hours. */
  function hide(chip: QuickChip) {
    const n = (hides.current += 1);
    const done = chipOutcome(surface, chip.id, false).then(refresh, () => {
      // Not hidden after all: the fresh row still has it.
      setHidden((now) => (now?.n === n ? null : now));
      refresh();
    });
    const at = chips.findIndex((c) => c.id === chip.id);
    setHidden({ chip, at: Math.max(at, 0), of: chips.length, surface, chat: conversationId, done, n });
    setRestored((now) => (now?.chip.id === chip.id ? null : now));
    setChipsState({ chat: conversationId, rows: chips.filter((c) => c.id !== chip.id) });
  }

  /** Undo, or "Don't suggest again", for the chip just hidden. */
  function settleHidden(answer: HiddenChipAnswer) {
    if (!hidden) return;
    const { chip, at, of } = hidden;
    setHidden(null);
    if (answer === "undo") setRestored({ chip, at, of, when });
    const failed = () => {
      // Still hidden: show what the shell has.
      setRestored((now) => (now?.chip === chip ? null : now));
      refresh();
    };
    void hidden.done
      .then(() => settleHiddenChip(hidden.surface, chip.id, answer))
      .then((ok) => (ok ? undefined : failed()), failed);
  }

  return {
    chips,
    picked,
    hide,
    hidden: hidden && hidden.surface === surface && hidden.chat === conversationId ? hidden : null,
    settleHidden,
    /** The offer to undo ran out: the chip stays hidden for now. */
    forgetHidden: () => setHidden(null),
  };
}
