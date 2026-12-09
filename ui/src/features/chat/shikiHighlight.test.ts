import { afterEach, describe, expect, it } from "vitest";
import {
  bodyWithinShikiBudget,
  highlightWithShiki,
  resetShikiHighlighter,
  setForceShikiGrammarFailure,
  SHIKI_BODY_BYTE_CAP,
} from "./shikiCore";
import { scopeNamesToTok } from "./shikiScopeMap";
import { shikiLangId } from "./shikiLangs";

afterEach(async () => {
  await resetShikiHighlighter();
});

describe("shikiScopeMap", () => {
  it("maps comment, string, number and keyword scopes to CodeTok classes", () => {
    expect(scopeNamesToTok(["source.rust", "comment.line.double-slash.rust"])).toBe("comment");
    expect(scopeNamesToTok(["source.js", "string.quoted.double.js"])).toBe("str");
    expect(scopeNamesToTok(["source.py", "constant.numeric.float.python"])).toBe("number");
    expect(scopeNamesToTok(["source.rust", "keyword.other.rust", "storage.type.rust"])).toBe(
      "keyword",
    );
    expect(scopeNamesToTok(["source.rust", "keyword.operator.assignment.equal.rust"])).toBe(
      "plain",
    );
    expect(scopeNamesToTok(["source.rust", "variable.other.rust"])).toBe("plain");
  });
});

describe("shikiLangId", () => {
  it("resolves fence aliases to canonical packs", () => {
    expect(shikiLangId("rs")).toBe("rust");
    expect(shikiLangId("py")).toBe("python");
    expect(shikiLangId("ts")).toBe("typescript");
    expect(shikiLangId("unknown-lang")).toBeNull();
    expect(shikiLangId("")).toBeNull();
  });
});

describe("highlightWithShiki", () => {
  it("maps a known Rust snippet to specific .md-tok-* token kinds", async () => {
    const lines = await highlightWithShiki("rust", 'let x = "hi"; // note\nx + 1');
    expect(lines).not.toBeNull();
    expect(lines![0]).toEqual([
      ["keyword", "let"],
      ["plain", " x = "],
      ["str", '"hi"'],
      ["plain", "; "],
      ["comment", "// note"],
    ]);
    expect(lines![1].some(([tok, text]) => tok === "number" && text === "1")).toBe(true);
  });

  it("falls back to null when a grammar is forced to fail", async () => {
    setForceShikiGrammarFailure(true);
    const lines = await highlightWithShiki("python", "print(1)");
    expect(lines).toBeNull();
  });

  it("rejects bodies over the size budget", () => {
    expect(bodyWithinShikiBudget("a".repeat(SHIKI_BODY_BYTE_CAP + 1))).toBe(false);
    expect(bodyWithinShikiBudget("ok")).toBe(true);
  });
});
