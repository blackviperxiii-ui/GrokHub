import { describe, expect, it } from "vitest";
import type { Staged } from "../../api";
import type { Item } from "../../Chat";
import { resendFor, withHint } from "./resend";

const file: Staged = { path: "/cfg/sessions/shell-a/attach/a.md", name: "a.md", kind: "text", label: "File a.md", status: null };
const reply: Item = { kind: "assistant", text: "ok", streaming: false };
const sent = (typed: string): Item => ({
  kind: "user",
  text: [typed, file.label].filter(Boolean).join("\n"),
  typed,
  files: [file],
  at: 1,
});
const kept = { text: "summarize", files: [file] };

describe("resendFor", () => {
  it("takes the ask above the chosen reply, or the newest", () => {
    const items: Item[] = [reply, { kind: "user", text: "one" }, reply, { kind: "user", text: "two" }, reply];
    expect(resendFor(items, 2)).toEqual({ text: "one", files: [] });
    expect(resendFor(items, -1)).toEqual({ text: "two", files: [] });
    expect(resendFor(items, 0)).toBeNull();
  });

  it("carries files for the newest ask only", () => {
    expect(resendFor([sent("summarize"), reply], 1, kept)).toEqual({ text: "summarize", files: [file] });
    expect(resendFor([sent("summarize"), reply, { kind: "user", text: "more", at: 2 }], 1, kept)).toEqual({
      text: "summarize",
      files: [],
    });
  });

  it("finds the kept files again after the chat was reopened", () => {
    const saved = `summarize\nFile a.md is on this computer at ${file.path}. Read it yourself. Do not ask for the contents to be pasted.`;
    expect(resendFor([{ kind: "user", text: saved }], -1, kept)).toEqual({ text: "summarize", files: [file] });
    expect(resendFor([{ kind: "user", text: saved }], -1)).toEqual({ text: saved, files: [] });
  });

  it("keeps a shell line's label", () => {
    const line: Item = { kind: "user", text: "$ ls\nFile a.md", sent: "Run ls", typed: "Run ls", files: [file], at: 1 };
    expect(resendFor([line], -1, { text: "Run ls", files: [file] })).toEqual({ text: "Run ls", shown: "$ ls", files: [file] });
  });

  it("adds a direction, also to files sent alone", () => {
    expect(withHint({ text: "one", files: [file] }, "Go deeper.")).toEqual({
      text: "one\n\n(Go deeper.)",
      shown: "one · Go deeper.",
      files: [file],
    });
    const alone = resendFor([sent(""), reply, { kind: "user", text: "more", at: 2 }], 1, { text: "", files: [file] })!;
    expect(alone.chips).toBe("File a.md");
    expect(withHint(alone, "Go deeper.")).toEqual({ text: "Go deeper.", files: [] });
  });
});
