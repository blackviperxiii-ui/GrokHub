// Finds the places command output points to, such as `src/app.ts:12:5`, so
// the app can open them. OutputText.tsx draws them.

export interface Place {
  path: string;
  line: number;
  column?: number;
}

/** A stretch of output. One with a place opens it. */
export interface Segment {
  text: string;
  place?: Place;
}

/** Past this a line is minified code or data, not a message. */
const LINE_CAP = 1000;
/** The most places one output links. */
const PLACE_CAP = 200;

const EXTENSIONS =
  "rs|ts|tsx|mts|cts|js|jsx|mjs|cjs|vue|svelte|css|scss|less|html|py|pyi|go|java|kt|kts|swift|c|cc|cpp|h|hpp|cs|rb|php|sh|ps1|sql|toml|json|ya?ml|md";
const WORD = String.raw`\p{L}\p{M}\p{N}_`;
// Folder names may hold brackets, as routes do, but a path doesn't start with
// one: that is the `(` of a stack frame.
const FILE = String.raw`(?:file://)?(?:[A-Za-z]:)?[${WORD}@+.~$\-]*(?:[\\/][${WORD}@+.~$()\[\]\-]*)*\.(?:${EXTENSIONS})`;
/** Not the middle of a word, or the address part of a web link. */
const START = String.raw`(?<![${WORD}/\\.@:\-])`;
/** A preview can cut a number short and end in `…`. */
const END = String.raw`(?![${WORD}…])`;
const SPACED = String.raw`[^:*?"<>|]+\.(?:${EXTENSIONS})`;

const PLACE = new RegExp(
  [
    String.raw`File "(?<quoted>[^"]+)", line (?<quotedLine>\d{1,7})${END}`,
    // Where the rest of the line shows how far a path goes, it may hold spaces:
    // rustc's arrow, tsc's `(line,column): error`, and a full path that starts
    // the line or a stack frame.
    String.raw`(?<=^\s*(?:-->|:::)\s+)(?<arrow>(?:[A-Za-z]:)?${SPACED}):(?<arrowLine>\d{1,7}):(?<arrowColumn>\d{1,5})(?=\s*$)`,
    String.raw`(?<=^\s*)(?<tsc>(?:[A-Za-z]:)?[^\s:]${SPACED})\((?<tscLine>\d{1,7}),(?<tscColumn>\d{1,5})\)(?=: (?:error|warning)\b)`,
    String.raw`(?<=^\s*|\()(?<full>(?:file://)?(?:[A-Za-z]:[\\/]|/)${SPACED}):(?<fullLine>\d{1,7})(?::(?<fullColumn>\d{1,5}))?${END}`,
    String.raw`${START}(?<file>${FILE})(?::(?<line>\d{1,7})(?::(?<column>\d{1,5}))?${END}|\((?<parenLine>\d{1,7}),(?<parenColumn>\d{1,5})\))`,
  ].join("|"),
  "gu",
);
/** Words a message puts before a path. After any other word, the match may be
 * the end of a path with a space in it, and would open another file. */
const LEADS =
  /^(?:at|in|on|from|to|see|async|file|line|error|warning|note|fail|failed|pass|panicked|and|or)$/i;
/** Vitest puts the function between its arrow and the path. */
const VITEST_FRAME = /^\s*❯ \S+ +$/;

function mayStart(before: string): boolean {
  const word = /(\S+) +$/.exec(before)?.[1];
  return (
    !word ||
    /[^\p{L}\p{M}\p{N}_)\]}]$/u.test(word) ||
    LEADS.test(word) ||
    VITEST_FRAME.test(before)
  );
}
/** ESLint names the file once, then lists `line:column` under it. */
const HEADING = new RegExp(String.raw`^\s*((?:[A-Za-z]:)?[^:*?"<>|]+\.(?:${EXTENSIONS}))\s*$`);
const UNDER_HEADING = /^(\s+)((\d{1,7}):(\d{1,5}))\s+(?:error|warning)\b/;

function place(path: string, line: string, column?: string): Place | undefined {
  const at = Number(line);
  if (at < 1) return undefined;
  return column ? { path, line: at, column: Number(column) } : { path, line: at };
}

/** Splits output into plain text and places, in order. Joined, the texts are
 * the output unchanged. */
export function outputSegments(output: string): Segment[] {
  const segments: Segment[] = [];
  let plain = "";
  let places = 0;
  let heading = "";
  const add = (text: string, found: Place | undefined) => {
    if (!found || places >= PLACE_CAP) {
      plain += text;
      return;
    }
    if (plain) segments.push({ text: plain });
    plain = "";
    segments.push({ text, place: found });
    places += 1;
  };
  output.split("\n").forEach((line, i) => {
    if (i > 0) plain += "\n";
    if (line.length > LINE_CAP || places >= PLACE_CAP) {
      plain += line;
      return;
    }
    const under = heading ? UNDER_HEADING.exec(line) : null;
    if (under) {
      plain += under[1];
      add(under[2], place(heading, under[3], under[4]));
      plain += line.slice(under[1].length + under[2].length);
      return;
    }
    heading = HEADING.exec(line)?.[1].trim() ?? (line.trim() ? heading : "");
    let from = 0;
    for (const match of line.matchAll(PLACE)) {
      const g = match.groups ?? {};
      plain += line.slice(from, match.index);
      const path = g.quoted ?? g.arrow ?? g.tsc ?? g.full ?? g.file;
      const at = g.quotedLine ?? g.arrowLine ?? g.tscLine ?? g.fullLine ?? g.line ?? g.parenLine;
      const column = g.arrowColumn ?? g.tscColumn ?? g.fullColumn ?? g.column ?? g.parenColumn;
      const whole = !g.file || mayStart(line.slice(0, match.index));
      add(match[0], whole ? place(path, at, column) : undefined);
      from = match.index + match[0].length;
    }
    plain += line.slice(from);
  });
  if (plain) segments.push({ text: plain });
  return segments;
}
