import type { StripChip } from "../../Chips";

/** Alt+1..3 still map to the first three chips; the strip may show more. */
export const CHIP_ROW_MAX = 3;
export const HIDE_TIP = "Hide this suggestion";

/** How the composer shows one chip. */
export type ComposerChipView = {
  hidden?: boolean;
  /** Width in px when the label has to shrink. */
  width?: number | null;
  /** The label is cut off, so the tip carries it in full. */
  cut?: boolean;
};

/** One chip and its ×, the same on every surface. `view` is the composer's. */
export function ChipItem({
  chip,
  slot,
  busy,
  view,
  onTap,
  onHide,
}: {
  chip: StripChip;
  slot: number;
  busy: boolean;
  view?: ComposerChipView;
  onTap: (chip: StripChip) => void;
  /** `byKey`: Enter or Space pressed the ×, not a pointer. */
  onHide?: (chip: StripChip, byKey: boolean) => void;
}) {
  const hideable = chip.hideable !== false && Boolean(onHide);
  const tip = chip.title ?? (slot < CHIP_ROW_MAX ? `${chip.label}  (Alt+${slot + 1})` : chip.label);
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
        onClick={() => onTap(chip)}
      >
        {view ? <span className="quick-chip-label">{chip.label}</span> : chip.label}
      </button>
      {hideable && (
        <button
          type="button"
          className="quick-chip-hide"
          aria-label={`Hide ${chip.label}`}
          title={HIDE_TIP}
          onClick={(event) => onHide?.(chip, event.detail === 0)}
        >
          ×
        </button>
      )}
    </span>
  );
}
