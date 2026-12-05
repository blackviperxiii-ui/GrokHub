/** `Hey there.` emitted twice in one bubble stays one copy. `haha` stays. */
export function endsForCollapse(text: string): boolean {
  return /[.!?]$/.test(text.trimEnd());
}

/** Folds an exact half-repeat when the unit ends in `.` `!` or `?`.
 * Skip the half-string work unless the joined text ends on those marks. */
export function collapseExactRepeat(text: string): string {
  if (!endsForCollapse(text)) return text;
  const chars = [...text];
  if (chars.length < 2 || chars.length % 2 !== 0) return text;
  const mid = chars.length / 2;
  const unit = chars.slice(0, mid).join("");
  if (unit !== chars.slice(mid).join("")) return text;
  return endsForCollapse(unit) ? unit : text;
}
