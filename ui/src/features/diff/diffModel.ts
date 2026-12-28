/** One file's `git diff` text as hunks of numbered lines. */

export type DiffRange = "turn" | "uncommitted" | "branch";
export type DiffLayout = "unified" | "split";
export type LineKind = "add" | "del" | "ctx" | "meta";

export interface DiffLine {
  kind: LineKind;
  text: string;
  old: number | null;
  new: number | null;
}

export interface Hunk {
  /** The `@@ -a,b +c,d @@` line, or "" for a diff that has none. */
  header: string;
  lines: DiffLine[];
  /** The hunk as git wrote it, header included: how the backend finds it again. */
  raw: string;
}

export interface ParsedDiff {
  /** Lines outside any hunk that the person should see, like "New binary file." */
  notes: string[];
  hunks: Hunk[];
}

/** One row of the split view: the old side, the new side, either may be empty. */
export interface SplitRow {
  old: DiffLine | null;
  new: DiffLine | null;
}

/** The ranges Changes offers. */
export const DIFF_RANGES: readonly { id: Exclude<DiffRange, "uncommitted">; label: string }[] = [
  { id: "turn", label: "Last turn" },
  { id: "branch", label: "Branch vs base" },
];

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;
// git's file header, before the first hunk. Anything else there is a note.
const GIT_HEADER =
  /^(diff --git |index |--- |\+\+\+ |new file mode|deleted file mode|old mode|new mode|similarity index|dissimilarity index|rename from|rename to|copy from|copy to)/;

const SIGN: Record<string, LineKind> = { "+": "add", "-": "del", " ": "ctx", "\\": "meta" };

export function parseDiff(text: string): ParsedDiff {
  const notes: string[] = [];
  const hunks: Hunk[] = [];
  let hunk: Hunk | null = null;
  let oldNo = 1;
  let newNo = 1;
  const lines = text.split("\n");
  if (lines.at(-1) === "") lines.pop();
  for (const line of lines) {
    const head = HUNK.exec(line);
    if (head) {
      hunk = { header: line, lines: [], raw: line };
      hunks.push(hunk);
      oldNo = Number(head[1]);
      newNo = Number(head[2]);
      continue;
    }
    if (!hunk && GIT_HEADER.test(line)) continue;
    if (hunk) hunk.raw += `\n${line}`;
    const kind = SIGN[line[0] ?? ""];
    if (!kind || (!hunk && kind === "meta")) {
      if (line.trim()) notes.push(line);
      continue;
    }
    if (!hunk) {
      hunk = { header: "", lines: [], raw: line };
      hunks.push(hunk);
    }
    const body = line.slice(1);
    if (kind === "add") hunk.lines.push({ kind, text: body, old: null, new: newNo++ });
    else if (kind === "del") hunk.lines.push({ kind, text: body, old: oldNo++, new: null });
    else if (kind === "ctx") hunk.lines.push({ kind, text: body, old: oldNo++, new: newNo++ });
    else hunk.lines.push({ kind, text: body.trim(), old: null, new: null });
  }
  return { notes, hunks };
}

/** Pairs each run of removed lines with the added run that follows it. */
export function splitRows(hunk: Hunk): SplitRow[] {
  const rows: SplitRow[] = [];
  let dels: DiffLine[] = [];
  let adds: DiffLine[] = [];
  let prevKind: LineKind | null = null;
  const flush = () => {
    for (let i = 0; i < Math.max(dels.length, adds.length); i++) {
      rows.push({ old: dels[i] ?? null, new: adds[i] ?? null });
    }
    dels = [];
    adds = [];
  };
  for (const line of hunk.lines) {
    if (line.kind === "del") {
      if (adds.length) flush();
      dels.push(line);
      prevKind = "del";
    } else if (line.kind === "add") {
      adds.push(line);
      prevKind = "add";
    } else if (line.kind === "meta") {
      if (prevKind === "add") {
        adds.push(line);
      } else if (prevKind === "del") {
        dels.push(line);
      } else {
        flush();
        rows.push({ old: line, new: null });
      }
    } else {
      flush();
      rows.push({ old: line, new: line });
      prevKind = "ctx";
    }
  }
  flush();
  return rows;
}
