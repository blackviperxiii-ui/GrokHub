import { useId, useLayoutEffect, useRef, useState } from "react";
import type { StripChip } from "../../Chips";
import { placeMenuInViewport } from "../../menuPlacement";
import { useDismiss } from "../../ui";
import { ChipItem } from "./ChipItem";

/** `+N` and the list it opens above the composer: the chips with no room in
 * the row. Mounted only while there are any, so it closes when all fit. */
export function ComposerChipOverflow({
  chips,
  from,
  busy,
  onTap,
  onHide,
}: {
  chips: readonly StripChip[];
  /** The first overflow chip's place in the whole row. */
  from: number;
  busy: boolean;
  onTap: (chip: StripChip) => void;
  onHide?: (chip: StripChip) => void;
}) {
  const [open, setOpen] = useState(false);
  const listId = useId();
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
        aria-label={`${chips.length} more suggestion${chips.length === 1 ? "" : "s"}`}
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        onClick={() => setOpen((now) => !now)}
      >
        +{chips.length}
      </button>
      {open && (
        <div ref={list} id={listId} className="composer-chip-list" role="group" aria-label="More suggestions">
          {chips.map((chip, i) => (
            <ChipItem
              key={chip.id}
              chip={chip}
              slot={from + i}
              busy={busy}
              view={{}}
              onTap={(picked) => {
                setOpen(false);
                onTap(picked);
              }}
              onHide={onHide}
            />
          ))}
        </div>
      )}
    </div>
  );
}
