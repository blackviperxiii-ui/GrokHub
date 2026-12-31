import { useId, useLayoutEffect, useRef, useState } from "react";
import type { StripChip } from "../../Chips";
import { placeMenuInViewport } from "../../menuPlacement";
import { useDismiss } from "../../ui";
import { ChipItem } from "./ChipItem";
import { useTabStop, type ChipTap } from "./chipKeys";

/** The id `+N` has among the row's Tab stops; no chip has an empty one. */
export const MORE_ID = "";

/** `+N` and the list it opens above the composer: the chips with no room in
 * the row. Mounted only while there are any, so it closes when all fit. */
export function ComposerChipOverflow({
  chips,
  busy,
  tabStop,
  onTap,
  onHide,
}: {
  chips: readonly StripChip[];
  busy: boolean;
  /** Tab stops on `+N`; the row's arrows reach it otherwise. */
  tabStop: boolean;
  onTap: (chip: StripChip, tap: ChipTap) => void;
  onHide?: (chip: StripChip, byKey: boolean) => void;
}) {
  const [open, setOpen] = useState(false);
  const listId = useId();
  const { stop, onFocus } = useTabStop(chips.map((c) => c.id));
  const more = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const wrap = useDismiss<HTMLDivElement>(open, (reason) => {
    setOpen(false);
    if (reason === "escape") more.current?.focus();
  });
  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      if (list.current) placeMenuInViewport(list.current, 12);
    };
    place();
    window.addEventListener("resize", place);
    return () => window.removeEventListener("resize", place);
  }, [open, chips]);

  return (
    <div ref={wrap} className="composer-chip-overflow">
      <button
        ref={more}
        type="button"
        className="composer-chip-more"
        data-chip-id={MORE_ID}
        tabIndex={tabStop ? 0 : -1}
        aria-label={`${chips.length} more suggestion${chips.length === 1 ? "" : "s"}`}
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        onClick={() => setOpen((now) => !now)}
      >
        +{chips.length}
      </button>
      {open && (
        <div ref={list} id={listId} className="composer-chip-list" role="group" aria-label="More suggestions" onFocus={onFocus}>
          {chips.map((chip) => (
            <ChipItem
              key={chip.id}
              chip={chip}
              slot={null}
              busy={busy}
              view={{ tabStop: chip.id === stop }}
              onTap={(picked, tap) => {
                setOpen(false);
                onTap(picked, tap);
              }}
              onHide={
                onHide &&
                ((gone, byKey) => {
                  // A key sends the focus back to the box; a pointer may hide more.
                  if (byKey) setOpen(false);
                  onHide(gone, byKey);
                })
              }
            />
          ))}
        </div>
      )}
    </div>
  );
}
