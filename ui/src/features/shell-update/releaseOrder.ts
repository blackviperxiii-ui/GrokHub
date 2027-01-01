/** -1, 0 or 1 for two app versions in release order (semver precedence):
 * "3.18.0-beta.2" < "3.18.0-beta.10" < "3.18.0" < "3.18.1-beta.1". A leading
 * "v" and build metadata after "+" are ignored, and "3.18" is "3.18.0". */
export function compareReleases(a: string, b: string): number {
  const [coreA, preA] = split(a);
  const [coreB, preB] = split(b);
  for (let i = 0; i < Math.max(coreA.length, coreB.length); i++) {
    const diff = order(coreA[i] ?? "0", coreB[i] ?? "0");
    if (diff !== 0) return diff;
  }
  // A release comes after its own pre-releases.
  if (preA.length === 0 || preB.length === 0) return Math.sign(preB.length - preA.length);
  for (let i = 0; i < Math.min(preA.length, preB.length); i++) {
    const diff = order(preA[i], preB[i]);
    if (diff !== 0) return diff;
  }
  return Math.sign(preA.length - preB.length);
}

function split(version: string): [core: string[], pre: string[]] {
  const [core, ...pre] = version.trim().replace(/^v/i, "").split("+")[0].split("-");
  return [core.split("."), pre.length > 0 ? pre.join("-").split(".") : []];
}

/** Numbers compare as numbers and sort before words; words compare as text. */
function order(x: string, y: string): number {
  const nx = /^\d+$/.test(x) ? Number(x) : null;
  const ny = /^\d+$/.test(y) ? Number(y) : null;
  if (nx !== null && ny !== null) return Math.sign(nx - ny);
  if (nx !== null || ny !== null) return nx !== null ? -1 : 1;
  return x === y ? 0 : x < y ? -1 : 1;
}
