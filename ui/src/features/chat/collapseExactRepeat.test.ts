import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("./collapseExactRepeat", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./collapseExactRepeat")>();
  return {
    ...actual,
    collapseExactRepeat: vi.fn((text: string, keepRepeat?: boolean) =>
      actual.collapseExactRepeat(text, keepRepeat),
    ),
  };
});

import {
  collapseExactRepeat,
  endsForCollapse,
  REPEAT_MIN_CHARS,
  userAskedToRepeat,
} from "./collapseExactRepeat";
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

  it("endsForCollapse only matches . ! ? or trailing whitespace", () => {
    expect(endsForCollapse("done.")).toBe(true);
    expect(endsForCollapse("done!")).toBe(true);
    expect(endsForCollapse("done?")).toBe(true);
    expect(endsForCollapse("done. ")).toBe(true);
    expect(endsForCollapse("done\n")).toBe(true);
    expect(endsForCollapse("haha")).toBe(false);
    expect(collapseExactRepeat("hahahaha")).toBe("hahahaha");
    expect(collapseExactRepeat("Hi.Hi.")).toBe("Hi.");
  });

  it("folds substantial whitespace-separated copies", () => {
    const unit =
      "Ha, my underwear situation is strictly theoretical—I'm a text gremlin with no body to dress.";
    expect([...unit].length).toBeGreaterThanOrEqual(REPEAT_MIN_CHARS);
    for (const sep of ["\n\n", "\n", "\r\n", " ", "\t"] as const) {
      expect(collapseExactRepeat(`${unit}${sep}${unit}`)).toBe(unit);
    }
    expect(collapseExactRepeat(`${unit}${unit}`)).toBe(unit);
    expect(collapseExactRepeat("No.\n\nNo.")).toBe("No.\n\nNo.");
    expect(collapseExactRepeat("haha\n\nhaha")).toBe("haha\n\nhaha");
    const mixed = `Intro.\n\n${unit}\n\n${unit}\n\nOutro that differs.`;
    expect(collapseExactRepeat(mixed)).toBe(mixed);
    expect(collapseExactRepeat(`Intro note.\n\n${unit}\n\n${unit}`)).toBe(`Intro note.\n\n${unit}`);
  });

  it("preserves code, tables, and requested repeats", () => {
    const code = "```\nline\nline\n```";
    expect(collapseExactRepeat(code)).toBe(code);
    const unit =
      "Ha, my underwear situation is strictly theoretical—I'm a text gremlin with no body to dress.";
    const doubled = `${unit}\n\n${unit}`;
    expect(collapseExactRepeat(doubled, true)).toBe(doubled);
    expect(userAskedToRepeat("please say it twice")).toBe(true);
    expect(userAskedToRepeat("what color would you pick")).toBe(false);
  });
});
