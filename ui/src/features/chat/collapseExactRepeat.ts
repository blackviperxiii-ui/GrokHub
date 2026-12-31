/** Minimum size for a whitespace-separated half-repeat to fold. */
export const REPEAT_MIN_CHARS = 40;
/** Minimum word count for a whitespace-separated half-repeat to fold. */
export const REPEAT_MIN_WORDS = 6;

const REPEAT_SEPARATORS = ["\n\n", "\r\n", "\n", " ", "\t"] as const;

/** True when a streamed chunk is worth running the full collapse. */
export function endsForCollapse(text: string): boolean {
  const t = text.trimEnd();
  if (!t) return false;
  return /[.!?]$/.test(t) || /[ \t\n\r]$/.test(text);
}

/** True when the user explicitly asked the model to repeat text. */
export function userAskedToRepeat(userText: string): boolean {
  const lower = userText.toLowerCase();
  const needles = [
    "say it twice",
    "say that twice",
    "say this twice",
    "repeat this",
    "repeat that",
    "repeat it",
    "write it two times",
    "write it twice",
    "say it two times",
    "say that two times",
    "two times",
    "verbatim",
    "word for word",
    "copy this",
    "quote this",
    "lyrics",
  ];
  return needles.some((n) => lower.includes(n));
}

function wordCount(text: string): number {
  return text.split(/\s+/).filter(Boolean).length;
}

function isSubstantialUnit(unit: string): boolean {
  const trimmed = unit.trim();
  return [...trimmed].length >= REPEAT_MIN_CHARS && wordCount(trimmed) >= REPEAT_MIN_WORDS;
}

function unitEndsSentence(unit: string): boolean {
  return /[.!?]$/.test(unit.trimEnd());
}

function looksLikeStructuredMarkdown(text: string): boolean {
  const trimmed = text.trimStart();
  if (trimmed.startsWith("```") || trimmed.startsWith("~~~")) return true;
  const lines = text.split("\n");
  if (lines.length === 0) return false;
  let codeish = 0;
  let tableish = 0;
  let quoteish = 0;
  for (const line of lines) {
    const t = line.trimStart();
    if (t.startsWith("```") || t.startsWith("~~~") || line.startsWith("    ") || line.startsWith("\t")) {
      codeish += 1;
    }
    if (t.startsWith("|")) tableish += 1;
    if (t.startsWith(">")) quoteish += 1;
  }
  return codeish * 2 >= lines.length || tableish * 2 >= lines.length || quoteish * 2 >= lines.length;
}

function collapseGluedHalf(text: string): string | null {
  const chars = [...text];
  if (chars.length < 2 || chars.length % 2 !== 0) return null;
  const mid = chars.length / 2;
  const unit = chars.slice(0, mid).join("");
  if (unit !== chars.slice(mid).join("")) return null;
  if (unitEndsSentence(unit) || isSubstantialUnit(unit)) return unit;
  return null;
}

function collapseSeparatedHalf(text: string): string | null {
  for (const sep of REPEAT_SEPARATORS) {
    const chars = [...text];
    const sepChars = [...sep];
    const total = chars.length;
    const sepLen = sepChars.length;
    const body = total - sepLen;
    if (body >= 2 && body % 2 === 0) {
      const half = body / 2;
      const midSep = chars.slice(half, half + sepLen).join("");
      const left = chars.slice(0, half).join("");
      const right = chars.slice(half + sepLen).join("");
      if (midSep === sep && left === right && isSubstantialUnit(left)) return left;
    }
    const at = text.indexOf(sep);
    if (at > 0) {
      const left = text.slice(0, at);
      const right = text.slice(at + sep.length);
      if (left && left === right && isSubstantialUnit(left)) return left;
    }
  }
  return null;
}

function collapseLastTwoSegments(text: string): string | null {
  const parts = text.split("\n\n");
  if (parts.length < 2) return null;
  const a = parts[parts.length - 2];
  const b = parts[parts.length - 1];
  if (!a || a !== b || !isSubstantialUnit(a)) return null;
  return parts.slice(0, -1).join("\n\n");
}

/** Folds an exact half-repeat. Whitespace-separated copies need a substantial unit. */
export function collapseExactRepeat(text: string, keepRepeat = false): string {
  if (keepRepeat || [...text].length < 2) return text;
  if (looksLikeStructuredMarkdown(text)) return text;
  return (
    collapseGluedHalf(text) ??
    collapseSeparatedHalf(text) ??
    collapseLastTwoSegments(text) ??
    text
  );
}
