import { describe, expect, it } from "vitest";
import { folderCrumbs } from "./folderCrumbs";

describe("folderCrumbs", () => {
  it("is only Project at the workspace root", () => {
    expect(folderCrumbs("")).toEqual([{ label: "Project", path: "" }]);
  });

  it("builds one crumb per path segment", () => {
    expect(folderCrumbs("src/util")).toEqual([
      { label: "Project", path: "" },
      { label: "src", path: "src" },
      { label: "util", path: "src/util" },
    ]);
  });
});
