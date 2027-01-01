import { useEffect, useEffectEvent, useState } from "react";
import type { QuickChipState } from "../../Chips";

/** How long "Chip hidden" offers its Undo; the clock waits while the pointer
 * or the focus is on it. */
export const HIDDEN_NOTE_MS = 10_000;

/** "Chip hidden · Undo · Don't suggest again", after a ×. It floats: over the
 * chat above the composer, or under a page's strip, so nothing moves. */
export function HiddenChipNote({
  row,
  place,
  onSettled,
}: {
  row: QuickChipState;
  place: "composer" | "page";
  /** Undo or "Don't suggest again" was pressed, and the note is gone. */
  onSettled?: () => void;
}) {
  if (!row.hidden) return null;
  return (
    <div className="chip-hidden-anchor" data-place={place}>
      <Note key={row.hidden.n} row={row} onSettled={onSettled} />
    </div>
  );
}

function Note({ row, onSettled }: { row: QuickChipState; onSettled?: () => void }) {
  const [pointed, setPointed] = useState(false);
  const [focused, setFocused] = useState(false);
  const held = pointed || focused;
  const gone = useEffectEvent(() => row.forgetHidden());
  useEffect(() => {
    if (held) return;
    const timer = setTimeout(() => gone(), HIDDEN_NOTE_MS);
    return () => clearTimeout(timer);
  }, [held]);
  return (
    <div
      className="chip-hidden-note"
      role="group"
      aria-label="Hidden suggestion"
      onPointerEnter={() => setPointed(true)}
      onPointerLeave={() => setPointed(false)}
      onFocus={() => setFocused(true)}
      onBlur={() => setFocused(false)}
    >
      <span role="status">Chip hidden</span>
      <button
        type="button"
        className="link"
        onClick={() => {
          row.settleHidden("undo");
          onSettled?.();
        }}
      >
        Undo
      </button>
      <button
        type="button"
        className="link"
        onClick={() => {
          row.settleHidden("mute");
          onSettled?.();
        }}
      >
        Don't suggest again
      </button>
    </div>
  );
}
