import { describe, expect, it } from "vitest";
import { parseDiff, splitRows } from "./diffModel";

const GIT = [
  "diff --git a/src/app.ts b/src/app.ts",
  "index 1111111..2222222 100644",
  "--- a/src/app.ts",
  "+++ b/src/app.ts",
  "@@ -3,4 +3,4 @@ export function app() {",
  " const a = 1;",
  "-const foo = 2;",
  "+const bar = 2;",
  " return a;",
  "@@ -20 +20,2 @@",
  " }",
  "+export default app;",
  "\\ No newline at end of file",
  "",
].join("\n");

describe("parseDiff", () => {
  it("drops git's file header and numbers each hunk's lines", () => {
    const { notes, hunks } = parseDiff(GIT);
    expect(notes).toEqual([]);
    expect(hunks.map((h) => h.header)).toEqual(["@@ -3,4 +3,4 @@ export function app() {", "@@ -20 +20,2 @@"]);
    expect(hunks[0].lines).toEqual([
      { kind: "ctx", text: "const a = 1;", old: 3, new: 3 },
      { kind: "del", text: "const foo = 2;", old: 4, new: null },
      { kind: "add", text: "const bar = 2;", old: null, new: 4 },
      { kind: "ctx", text: "return a;", old: 5, new: 5 },
    ]);
    expect(hunks[1].lines).toEqual([
      { kind: "ctx", text: "}", old: 20, new: 20 },
      { kind: "add", text: "export default app;", old: null, new: 21 },
      { kind: "meta", text: "No newline at end of file", old: null, new: null },
    ]);
  });

  it("keeps each hunk as git wrote it, so the backend can find it again", () => {
    expect(parseDiff(GIT).hunks.map((h) => h.raw)).toEqual([
      "@@ -3,4 +3,4 @@ export function app() {\n const a = 1;\n-const foo = 2;\n+const bar = 2;\n return a;",
      "@@ -20 +20,2 @@\n }\n+export default app;\n\\ No newline at end of file",
    ]);
  });

  it("reads a diff with no @@ line as one hunk from line 1", () => {
    const { notes, hunks } = parseDiff("-old\n+new\n");
    expect(notes).toEqual([]);
    expect(hunks).toEqual([
      {
        header: "",
        raw: "-old\n+new",
        lines: [
          { kind: "del", text: "old", old: 1, new: null },
          { kind: "add", text: "new", old: null, new: 1 },
        ],
      },
    ]);
  });

  it("keeps an untracked file's note above its added lines", () => {
    const { notes, hunks } = parseDiff("New file, not tracked yet.\n+one\n+two\n");
    expect(notes).toEqual(["New file, not tracked yet."]);
    expect(hunks[0].lines.map((l) => [l.kind, l.text, l.new])).toEqual([
      ["add", "one", 1],
      ["add", "two", 2],
    ]);
  });

  it("gives a binary file a note and no hunks", () => {
    expect(parseDiff("New binary file.")).toEqual({ notes: ["New binary file."], hunks: [] });
    expect(parseDiff("diff --git a/x.png b/x.png\nindex 1..2 100644\nBinary files a/x.png and b/x.png differ\n")).toEqual({
      notes: ["Binary files a/x.png and b/x.png differ"],
      hunks: [],
    });
    expect(parseDiff("")).toEqual({ notes: [], hunks: [] });
  });
});

describe("splitRows", () => {
  it("puts a removed line beside the line that replaced it", () => {
    const [hunk] = parseDiff(GIT).hunks;
    expect(splitRows(hunk).map((r) => [r.old?.text ?? null, r.new?.text ?? null])).toEqual([
      ["const a = 1;", "const a = 1;"],
      ["const foo = 2;", "const bar = 2;"],
      ["return a;", "return a;"],
    ]);
  });

  it("leaves the short side empty when the runs differ in length", () => {
    const [hunk] = parseDiff("-a\n-b\n+c\n x\n+d\n").hunks;
    expect(splitRows(hunk).map((r) => [r.old?.text ?? null, r.new?.text ?? null])).toEqual([
      ["a", "c"],
      ["b", null],
      ["x", "x"],
      [null, "d"],
    ]);
  });

  it("keeps no-newline meta markers on their own side without breaking pairing", () => {
    const [hunk] = parseDiff("-old\n\\ No newline at end of file\n+new\n").hunks;
    expect(splitRows(hunk).map((r) => [r.old?.text ?? null, r.new?.text ?? null])).toEqual([
      ["old", "new"],
      ["No newline at end of file", null],
    ]);
    const [hunk2] = parseDiff("-old\n+new\n\\ No newline at end of file\n").hunks;
    expect(splitRows(hunk2).map((r) => [r.old?.text ?? null, r.new?.text ?? null])).toEqual([
      ["old", "new"],
      [null, "No newline at end of file"],
    ]);
  });
});
