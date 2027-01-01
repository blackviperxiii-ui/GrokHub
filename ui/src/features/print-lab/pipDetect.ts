import type { ModelAnalysis } from "./sessionApi";

const SUBSTRING_KEYWORDS = [
  "fidget",
  "articulated",
  "print-in-place",
  "print in place",
  "print_in_place",
  "flexi",
  "snake",
  "chainmail",
  "chain mail",
  "octopus",
  "slug",
  "caterpillar",
] as const;

function normalize(name: string): string {
  return name.toLowerCase().replace(/[_-]/g, " ");
}

function hasToken(haystack: string, token: string): boolean {
  return haystack.split(/[^a-z0-9]+/).includes(token);
}

/** Keyword match on file / object names, matching the Rust detector. */
export function namesSuggestPip(names: string[]): boolean {
  for (const name of names) {
    const lower = normalize(name);
    if (SUBSTRING_KEYWORDS.some((kw) => lower.includes(normalize(kw)))) return true;
    if (hasToken(lower, "pip")) return true;
  }
  return false;
}

/** Geometry match from a measured analysis. */
export function geometrySuggestsPip(analysis: ModelAnalysis): boolean {
  const joints = analysis.joints;
  if (joints.printInPlace || joints.articulated) return true;
  if ((joints.bedIslands ?? 0) >= 3) return true;
  if (analysis.bodies >= 3 && (analysis.floatingBodies ?? 0) >= 1) return true;
  if ((joints.bedIslands ?? 0) >= 2 && (joints.smallestLayer1GapMm ?? Number.POSITIVE_INFINITY) <= 3.0) {
    return true;
  }
  return false;
}

export function isPip(names: string[], analysis?: ModelAnalysis | null): boolean {
  if (namesSuggestPip(names)) return true;
  return analysis ? geometrySuggestsPip(analysis) : false;
}
