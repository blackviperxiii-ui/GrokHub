import { describe, expect, it } from "vitest";
import type { CodeFileEntry } from "../../api";
import { filterEntries } from "./filterEntries";

const ENTRIES: CodeFileEntry[] = [
  { name: "src", path: "src", dir: true },
  { name: "README.md", path: "README.md", dir: false },
  { name: "main.rs", path: "src/main.rs", dir: false },
  { name: "lib.rs", path: "src/lib.rs", dir: false },
];

describe("filterEntries", () => {
  it("returns the listing order when the query is empty", () => {
    expect(filterEntries(ENTRIES, "  ")).toEqual(ENTRIES);
  });

  it("ranks a close filename query ahead of unrelated rows", () => {
    const hits = filterEntries(ENTRIES, "readm");
    expect(hits.map((e) => e.name)[0]).toBe("README.md");
  });

  it("matches a path segment, not only the leaf name", () => {
    const hits = filterEntries(ENTRIES, "src/lib");
    expect(hits.map((e) => e.path)).toEqual(["src/lib.rs"]);
  });
});
