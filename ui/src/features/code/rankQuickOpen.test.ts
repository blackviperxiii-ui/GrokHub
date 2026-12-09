import { describe, expect, it } from "vitest";
import type { CodeFileEntry } from "../../api";
import { rankQuickOpen } from "./rankQuickOpen";

const FILES: CodeFileEntry[] = [
  { name: "README.md", path: "README.md", dir: false },
  { name: "main.rs", path: "src/main.rs", dir: false },
  { name: "mod.rs", path: "src/util/mod.rs", dir: false },
];

describe("rankQuickOpen", () => {
  it("keeps walk order when the query is empty", () => {
    expect(rankQuickOpen(FILES, "")).toEqual(FILES);
  });

  it("puts an exact path hit first for a typo-tolerant query", () => {
    const hits = rankQuickOpen(FILES, "mainrs");
    expect(hits[0]?.path).toBe("src/main.rs");
  });
});
