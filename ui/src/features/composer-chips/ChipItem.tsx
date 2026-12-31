import type { StripChip } from "../../Chips";
import { CHIP_ROW_MAX, type ChipTap } from "./chipKeys";

export const HIDE_TIP = "Not now: hide this suggestion for a few hours";

/** How the composer shows one chip. */
export type ComposerChipView = {
  hidden?: boolean;
  /** Width in px when the label has to shrink. */
  width?: number | null;
  /** The label is cut off, so the tip carries it in full. */
  cut?: boolean;
  /** Tab stops here; the arrows reach the others. */
  tabStop: boolean;
};

/** One chip and its ×, the same on every surface. `view` is the composer's:
 * there the arrows go chip to chip, so Delete does what × does. */
export function ChipItem({
  chip,
  slot,
  busy,
  view,
  onTap,
  onHide,
}: {
  chip: StripChip;
  /** Its place in the row, or null where Alt+N does not reach it. */
  slot: number | null;
  busy: boolean;
  view?: ComposerChipView;
  onTap: (chip: StripChip, tap: ChipTap) => void;
  /** `byKey`: a key hid it, not a pointer. */
  onHide?: (chip: StripChip, byKey: boolean) => void;
}) {
  const hide = chip.hideable === false ? undefined : onHide;
  const why = chip.title ?? chip.label;
  const tip =
    slot !== null && slot < CHIP_ROW_MAX
      ? `${why}  (Alt+${slot + 1} · Shift+Click to edit)`
      : `${why}  (Shift+Click to edit)`;
  return (
    <span
      className="quick-chip-item"
      data-chip-id={view ? chip.id : undefined}
      hidden={view?.hidden}
      style={view?.width != null ? { maxWidth: view.width } : undefined}
    >
      <button
        type="button"
        className={chip.quiet ? "quick-chip quiet" : chip.primary ? "quick-chip primary" : "quick-chip"}
        title={view?.cut && !tip.includes(chip.label) ? `${chip.label}. ${tip}` : tip}
        disabled={busy}
        tabIndex={view && (view.tabStop ? 0 : -1)}
        aria-keyshortcuts={view && hide ? "Delete" : undefined}
        onClick={(event) => onTap(chip, { insert: event.shiftKey || event.altKey, byKey: event.detail === 0 })}
        onKeyDown={
          view && hide
            ? (event) => {
                if (event.key !== "Delete" && event.key !== "Backspace") return;
                event.preventDefault();
                hide(chip, true);
              }
            : undefined
        }
      >
        {view ? <span className="quick-chip-label">{chip.label}</span> : chip.label}
      </button>
      {hide && (
        <button
          type="button"
          className="quick-chip-hide"
          aria-label={`Hide ${chip.label}`}
          title={HIDE_TIP}
          // While a reply keeps the chip off, its × is the stop.
          tabIndex={view && (view.tabStop && busy ? 0 : -1)}
          onClick={(event) => hide(chip, event.detail === 0)}
        >
          ×
        </button>
      )}
    </span>
  );
}
