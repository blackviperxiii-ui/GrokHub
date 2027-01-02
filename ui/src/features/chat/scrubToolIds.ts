// Raw MCP tool ids in assistant prose read as plain words. Code keeps its
// identifiers. Same rules as `scrub_assistant_tool_ids` in
// crates/nyx-core/src/harness_view.rs.

const ID_CHAR = /[A-Za-z0-9_-]/;
const ALNUM = /[\p{Alphabetic}\p{N}]/u;
const TOOL_ID = /^[a-z][a-z0-9_-]*$/;

const isIdChar = (c: string | undefined) => c !== undefined && ID_CHAR.test(c);
const isAlnum = (c: string | undefined) => c !== undefined && ALNUM.test(c);

function looksLikeToolId(token: string): boolean {
  return token.length <= 96 && token.includes("__") && TOOL_ID.test(token) && !/[_-]$/.test(token);
}

/** `notion__notion-get-self` → `Get self`. */
function plainToolWords(id: string): string {
  const cut = id.indexOf("__");
  const server = id.slice(0, cut);
  const rest = id.slice(cut + 2);
  const body = rest.startsWith(`${server}-`) || rest.startsWith(`${server}_`) ? rest.slice(server.length + 1) : rest;
  const words = body.replace(/[_-]+/g, " ").trim();
  return words ? words.charAt(0).toUpperCase() + words.slice(1) : "tool";
}

/** True when the token stands alone in a sentence, outside calls, paths and assignments. */
function standsInProse(text: string, start: number, end: number): boolean {
  const before = text[start - 1];
  const after = text[end];
  if (before !== undefined) {
    if (isAlnum(before) || ".=/\\#$@".includes(before)) return false;
    if (before === ":" && text[start - 2] === ":") return false;
    // `filter(author__name)` is a call; `(notion__fetch)` is an aside.
    if (before === "(" && isIdChar(text[start - 2])) return false;
  }
  if (after !== undefined) {
    if (isAlnum(after) || "(=[/\\".includes(after)) return false;
    if (after === ":" && text[end + 1] === ":") return false;
    if (after === "." && isIdChar(text[end + 1])) return false;
  }
  return true;
}

function scrubProse(text: string, from: number, to: number): string {
  let out = "";
  let i = from;
  while (i < to) {
    if (!isIdChar(text[i])) {
      out += text[i];
      i++;
      continue;
    }
    let end = i;
    while (end < to && isIdChar(text[end])) end++;
    const token = text.slice(i, end);
    out += looksLikeToolId(token) && standsInProse(text, i, end) ? plainToolWords(token) : token;
    i = end;
  }
  return out;
}

function runLength(text: string, at: number): number {
  let n = 0;
  while (text[at + n] === text[at]) n++;
  return n;
}

function lineEnd(text: string, at: number): number {
  const end = text.indexOf("\n", at);
  return end < 0 ? text.length : end;
}

/** End of the code that opens at `at`, or -1 when the marks there open none. */
function codeEnd(text: string, at: number): number {
  const mark = text[at];
  const n = runLength(text, at);
  const eol = lineEnd(text, at);
  if (n >= 3) {
    const lineStart = text.lastIndexOf("\n", at - 1) + 1;
    const opensLine = text.slice(lineStart, at).trim() === "";
    if (opensLine && !(mark === "`" && text.slice(at + n, eol).includes("`"))) {
      let next = eol + 1;
      while (next < text.length) {
        const end = lineEnd(text, next);
        const line = text.slice(next, end).trim();
        if (line.length >= n && runLength(line, 0) === line.length && line[0] === mark) return end;
        next = end + 1;
      }
      return text.length;
    }
  }
  if (mark !== "`") return -1;
  let i = at + n;
  while (i < eol) {
    if (text[i] !== "`") {
      i++;
      continue;
    }
    const close = runLength(text, i);
    if (close === n) return i + close;
    i += close;
  }
  return -1;
}

export function scrubToolIds(text: string): string {
  if (!text.includes("__")) return text;
  let out = "";
  let from = 0;
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    if (c !== "`" && c !== "~") {
      i++;
      continue;
    }
    const end = codeEnd(text, i);
    if (end < 0) {
      i += runLength(text, i);
      continue;
    }
    out += scrubProse(text, from, i) + text.slice(i, end);
    from = end;
    i = end;
  }
  return out + scrubProse(text, from, text.length);
}
