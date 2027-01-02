import { appendDraft } from "../../Mic";

/** What `nyx_core`'s draft chips put between the draft and their own words. */
const JOIN = ". ";

/** The box after a tap on `chip`. A chip built from the draft replaces it;
 * any other chip adds to it. */
export function chipDraft(draft: string, chip: { id: string; value: string }): string {
  const { id, value } = chip;
  if (id.startsWith("pred-prefix-")) return value;
  if (id !== "pred-expand-draft" && !id.startsWith("pred-draft-")) return appendDraft(draft, value);
  // The row trails the typing, so the draft inside the chip may be an earlier
  // start of this one. Keep what was typed since. The longest match is the
  // right one: the chip's own words can hold the same join.
  const typed = draft.trim();
  for (let at = value.lastIndexOf(JOIN); at > 0; at = value.lastIndexOf(JOIN, at - 1)) {
    if (typed.startsWith(value.slice(0, at))) return typed + value.slice(at);
  }
  return value;
}
