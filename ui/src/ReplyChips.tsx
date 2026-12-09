import type { ReplyChipData } from "./api";
import { QuickChips, type StripChip } from "./Chips";

/** Predicted replies on a card that waits on you (Order 733). Rendered through
 * the shared QuickChips strip (Order 0.0897). What a tap does is the card's
 * business (`onPick`). */
export function ReplyChips({
  chips,
  onPick,
}: {
  chips: ReplyChipData[];
  onPick: (chip: ReplyChipData) => void;
}) {
  if (chips.length === 0) return null;
  const strip: StripChip[] = chips.map((chip) => ({
    id: chip.key,
    label: chip.label,
    quiet: chip.act === "dismiss",
    hideable: false,
  }));
  return (
    <QuickChips
      chips={strip}
      label="Suggested replies"
      reserve={false}
      onTap={(item) => {
        const chip = chips.find((c) => c.key === item.id);
        if (chip) onPick(chip);
      }}
    />
  );
}
