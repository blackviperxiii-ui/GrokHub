/** -1, 0 or 1 for dotted versions, numbers compared as numbers ("1.10" > "1.9").
 * A part that isn't a number compares as text. */
export function compareVersions(a: string, b: string): number {
  const left = a.trim().replace(/^v/i, "").split(/[.+-]/);
  const right = b.trim().replace(/^v/i, "").split(/[.+-]/);
  for (let i = 0; i < Math.max(left.length, right.length); i++) {
    const x = left[i] ?? "0";
    const y = right[i] ?? "0";
    const nx = Number(x);
    const ny = Number(y);
    const diff = Number.isFinite(nx) && Number.isFinite(ny) ? nx - ny : x.localeCompare(y);
    if (diff !== 0) return diff < 0 ? -1 : 1;
  }
  return 0;
}
