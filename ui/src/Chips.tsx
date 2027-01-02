import {
  useEffect,
  useEffectEvent,
  useRef,
  useState,
  type FocusEvent,
  type PointerEvent,
} from "react";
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

/** Tells `onHold` while the pointer is over the row or the keyboard is in it,
 * so the row can hold still until the person is done with it. */
function useRowHold(chips: readonly StripChip[], onHold?: (held: boolean) => void) {
  const row = useRef<HTMLElement | null>(null);
  const over = useRef(false);
  const told = useRef(false);
  function tell(held: boolean) {
    if (held === told.current) return;
    told.current = held;
    onHold?.(held);
  }
  const focused = () => row.current?.contains(document.activeElement) ?? false;
  // A chip that goes takes its focus with it, and no blur says so.
  const recheck = useEffectEvent(() => tell(over.current || focused()));
  useEffect(() => recheck(), [chips]);
  const release = useEffectEvent(() => tell(false));
  useEffect(() => () => release(), []);
  return {
    onPointerEnter(event: PointerEvent<HTMLElement>) {
      row.current = event.currentTarget;
      over.current = true;
      tell(true);
    },
    onPointerLeave() {
      over.current = false;
      tell(focused());
    },
    onFocus(event: FocusEvent<HTMLElement>) {
      row.current = event.currentTarget;
      tell(true);
    },
    onBlur(event: FocusEvent<HTMLElement>) {
      // On to another chip of the row.
      if (event.currentTarget.contains(event.relatedTarget)) return;
      tell(over.current || focused());
    },
  };
}
export type RowHold = ReturnType<typeof useRowHold>;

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
  onHold,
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
  /** The pointer or the keyboard came to the row, or left it. */
  onHold?: (held: boolean) => void;
}) {
  const hold = useRowHold(chips, onHold);
  const open = chips.length > 0;
  const root = useRef<HTMLDivElement>(null);
  // The composer has its own: only the chips it has room for take a key.
  useSlotKeys(chips, variant !== "composer" && keys && !busy, onTap, root);

  if (!open && !reserve) return null;
  if (variant === "composer") {
    return (
      <ComposerChips
        chips={chips}
        label={label}
        busy={busy}
        keys={keys}
        hold={hold}
        onTap={onTap}
        onHide={onHide}
      />
    );
  }

  return (
    <div
      ref={root}
      className="quick-chips"
      data-open={open ? "true" : "false"}
      data-reserve={reserve && !open ? "true" : undefined}
      role="group"
      aria-label={label}
      aria-hidden={!open ? true : undefined}
      {...hold}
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
 * `busy` or not `active` the row is empty when `hideWhileBusy` is set (Chat).
 * `picked` teaches the ranker and `hide` keeps a chip away for a while; either
 * one asks for a fresh row. `settleHidden` then undoes the hide or makes it
 * final. While `hold` says the person is on the row, it stays as it is. */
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
  const [held, hold] = useState(false);
  const [restored, setRestored] = useState<RestoredChip | null>(null);
  const when = JSON.stringify([surface, conversationId, draft, mode, turn]);
  // Gone for good once the row moves on: coming back to the same draft asks
  // for a fresh row, which may offer the chip itself.
  if (restored && restored.when !== when) setRestored(null);

  const wanted = active && !busy;
  const holding = held && chipsState.rows.length > 0;
  /** What the row on the page was asked for, so letting go of an unchanged
   * row asks nothing. */
  const answered = useRef<string | null>(null);
  useEffect(() => {
    if (!wanted) {
      answered.current = null;
      return;
    }
    const wants = JSON.stringify([surface, conversationId, draft, mode, turn, nonce, runGen]);
    if (holding || answered.current === wants) return;
    let live = true;
    const reqChat = conversationId;
    const reqGen = runGen;
    const ask = () =>
      quickChips(surface, reqChat, draft, mode).then(
        (row) => {
          if (!live) return;
          answered.current = wants;
          setChipsState({ chat: reqChat, gen: reqGen, rows: row });
        },
        () => {
          if (!live) return;
          answered.current = wants;
          setChipsState({ chat: reqChat, gen: reqGen, rows: [] });
        },
      );
    const timer = setTimeout(() => void ask(), draft ? DRAFT_SETTLE_MS : 0);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [wanted, holding, surface, conversationId, draft, mode, turn, nonce, runGen]);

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

  // While a reply runs the strip stays (unless Chat opts into hideWhileBusy),
  // its chips off (QuickChips `busy`), so the layout does not jump.
  const visibleRows =
    active &&
    (!hideWhileBusy || !busy) &&
    chipsState.chat === conversationId &&
    (!hideWhileBusy || chipsState.gen === runGen)
      ? withRestored(chipsState.rows, restored)
      : [];
  const chips = visibleRows;

  function picked(chip: QuickChip) {
    setChipsState({ chat: conversationId, gen: runGen, rows: [] });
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
    setChipsState((now) => ({
      chat: conversationId,
      gen: runGen,
      rows:
        now.chat === conversationId && (!hideWhileBusy || now.gen === runGen)
          ? chips.filter((c) => c.id !== chip.id)
          : [],
    }));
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
    hold,
    hidden: hidden && hidden.surface === surface && hidden.chat === conversationId ? hidden : null,
    settleHidden,
    /** The offer to undo ran out: the chip stays hidden for now. */
    forgetHidden: () => setHidden(null),
  };
}
