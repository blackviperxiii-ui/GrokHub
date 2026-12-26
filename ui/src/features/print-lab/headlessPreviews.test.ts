import { describe, expect, it } from "vitest";
import { parseHeadlessPreviews, PREVIEW_MISSING_NOTE, previewKindLabel } from "./headlessPreviews";

const PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

describe("parseHeadlessPreviews", () => {
  it("stubs when the runner returns nothing usable", () => {
    expect(parseHeadlessPreviews(null)).toEqual({ kind: "missing", note: PREVIEW_MISSING_NOTE });
    expect(parseHeadlessPreviews({ shots: [] })).toEqual({ kind: "missing", note: PREVIEW_MISSING_NOTE });
    expect(parseHeadlessPreviews({ shots: [{ kind: "workbench", name: "front" }] })).toEqual({
      kind: "missing",
      note: PREVIEW_MISSING_NOTE,
    });
    expect(PREVIEW_MISSING_NOTE).toContain("Nyx Agent");
    expect(PREVIEW_MISSING_NOTE).toContain("never buys paid add-ons");
    expect(PREVIEW_MISSING_NOTE).not.toContain("Cleave");
  });

  it("keeps Workbench, Cycles, split, and connector shots", () => {
    const parsed = parseHeadlessPreviews({
      shots: [
        { kind: "workbench", name: "front", mime: "image/png", bytesBase64: PNG },
        { kind: "cycles", name: "hero", mime: "image/png", bytesBase64: PNG },
        { kind: "split", name: "part-a", mime: "image/png", bytesBase64: PNG },
        { kind: "connector", name: "dowel", mime: "image/png", bytesBase64: PNG },
        { kind: "mesh", name: "skip", mime: "image/png", bytesBase64: PNG },
      ],
    });
    expect(parsed.kind).toBe("ready");
    if (parsed.kind !== "ready") throw new Error("expected ready previews");
    expect(parsed.shots.map((shot) => shot.kind)).toEqual(["workbench", "cycles", "split", "connector"]);
    expect(previewKindLabel("connector")).toBe("Connector");
  });
});
