import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("./collapseExactRepeat", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./collapseExactRepeat")>();
  return {
    ...actual,
    collapseExactRepeat: vi.fn((text: string) => actual.collapseExactRepeat(text)),
  };
});

import { collapseExactRepeat, endsForCollapse } from "./collapseExactRepeat";
import { applyEvent, type Item } from "../../Chat";

describe("collapseExactRepeat", () => {
  beforeEach(() => {
    vi.mocked(collapseExactRepeat).mockClear();
  });

  it("skips the helper when a 60k reply plus a chunk does not end in . ! ?", () => {
    const base = "x".repeat(60_000);
    let items: Item[] = [{ kind: "assistant", text: base, streaming: true }];
    items = applyEvent(items, { kind: "text", text: " more words" });
    expect(collapseExactRepeat).not.toHaveBeenCalled();
    expect(items).toEqual([
      {
        kind: "assistant",
        text: base + " more words",
        streamBuf: base + " more words",
        streaming: true,
      },
    ]);
  });

  it("still collapses an exact repeat that ends in a period", () => {
    // Half arrives first so the second chunk is not an exact echo of last.text
    // (that fast path returns without calling collapse).
    let items: Item[] = [{ kind: "assistant", text: "Hey there.Hey th", streaming: true }];
    items = applyEvent(items, { kind: "text", text: "ere." });
    expect(collapseExactRepeat).toHaveBeenCalled();
    expect(items).toEqual([
      { kind: "assistant", text: "Hey there.", streamBuf: "Hey there.", streaming: true },
    ]);
  });

  it("endsForCollapse only matches . ! ?", () => {
    expect(endsForCollapse("done.")).toBe(true);
    expect(endsForCollapse("done!")).toBe(true);
    expect(endsForCollapse("done?")).toBe(true);
    expect(endsForCollapse("done. ")).toBe(true);
    expect(endsForCollapse("haha")).toBe(false);
    expect(collapseExactRepeat("hahahaha")).toBe("hahahaha");
    expect(collapseExactRepeat("Hi.Hi.")).toBe("Hi.");
  });
});
