import { describe, expect, it, vi } from "vitest";
import type { CodeFileListing } from "../../api";
import { collectProjectFiles } from "./collectProjectFiles";

describe("collectProjectFiles", () => {
  it("walks folders and returns only files, in BFS order", async () => {
    const list = vi.fn(async (path: string): Promise<CodeFileListing> => {
      if (path === "") {
        return {
          path: "",
          entries: [
            { name: "src", path: "src", dir: true },
            { name: "README.md", path: "README.md", dir: false },
          ],
          more: false,
        };
      }
      if (path === "src") {
        return {
          path: "src",
          entries: [{ name: "main.rs", path: "src/main.rs", dir: false }],
          more: false,
        };
      }
      throw new Error(`unexpected path ${path}`);
    });
    const files = await collectProjectFiles(list);
    expect(files.map((f) => f.path)).toEqual(["README.md", "src/main.rs"]);
    expect(list.mock.calls).toEqual([[""], ["src"]]);
  });

  it("stops after maxFiles", async () => {
    const list = vi.fn(async (): Promise<CodeFileListing> => ({
      path: "",
      entries: [
        { name: "a.rs", path: "a.rs", dir: false },
        { name: "b.rs", path: "b.rs", dir: false },
        { name: "c.rs", path: "c.rs", dir: false },
      ],
      more: false,
    }));
    const files = await collectProjectFiles(list, { maxFiles: 2, maxDirs: 10 });
    expect(files.map((f) => f.path)).toEqual(["a.rs", "b.rs"]);
  });

  it("follows paged folder listings when more is true", async () => {
    const list = vi.fn(async (_path: string, offset = 0): Promise<CodeFileListing> => {
      if (offset === 0) {
        return {
          path: "",
          entries: [{ name: "a.rs", path: "a.rs", dir: false }],
          more: true,
        };
      }
      return {
        path: "",
        entries: [{ name: "b.rs", path: "b.rs", dir: false }],
        more: false,
      };
    });
    const files = await collectProjectFiles(list);
    expect(files.map((f) => f.path)).toEqual(["a.rs", "b.rs"]);
    expect(list.mock.calls).toEqual([[""], ["", 1]]);
  });
});
