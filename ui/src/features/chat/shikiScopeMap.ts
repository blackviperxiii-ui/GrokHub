import type { CodeTok } from "../../md";

/** Map TextMate scope names from Shiki's `includeExplanation` onto the
 * existing `.md-tok-*` classes. Operators stay plain so punctuation does not
 * pick up keyword weight. */
export function scopeNamesToTok(scopeNames: string[]): CodeTok {
  let tok: CodeTok = "plain";
  for (const name of scopeNames) {
    if (name.startsWith("comment") || name.includes(".comment.")) return "comment";
    if (
      name.startsWith("string") ||
      name.includes(".string.") ||
      name.startsWith("constant.character")
    ) {
      return "str";
    }
    if (name.startsWith("constant.numeric") || name.includes("constant.numeric")) {
      return "number";
    }
    if (name.startsWith("keyword.operator")) {
      // Keep looking; a later more-specific scope may win, but default plain.
      continue;
    }
    if (
      name.startsWith("keyword") ||
      name.startsWith("storage") ||
      name.includes("storage.type") ||
      name.includes("storage.modifier")
    ) {
      tok = "keyword";
    }
  }
  return tok;
}

export function pushTok(
  out: [CodeTok, string][],
  tok: CodeTok,
  text: string,
): void {
  if (text === "") return;
  const last = out[out.length - 1];
  if (last && last[0] === tok) last[1] += text;
  else out.push([tok, text]);
}
