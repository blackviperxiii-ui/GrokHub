import { describe, expect, it } from "vitest";
import type { Item } from "./Chat";
import { collapseAll, expandOne, foldOf, onlyFoldsChanged, startsCollapsed, thoughtsShown } from "./thoughts";

const log: Item[] = [
  { kind: "user", text: "why?" },
  { kind: "thought", text: "hmm" },
  { kind: "assistant", text: "because", streaming: false },
];

describe("startsCollapsed", () => {
  it("starts every thought folded, with or without the legacy stored value", () => {
    expect(startsCollapsed()).toBe(true);
    expect(foldOf(undefined, startsCollapsed())).toBe("minimized");
  });

  it("a fold chosen by hand still wins over the collapsed start", () => {
    expect(foldOf("expanded", startsCollapsed())).toBe("expanded");
    expect(foldOf("minimized", startsCollapsed())).toBe("minimized");
  });
});

describe("thoughtsShown", () => {
  it("hides Hangout thoughts until settings load, then follows Show thinking", () => {
    expect(thoughtsShown(null, false)).toBe(false);
    expect(thoughtsShown({ showThinking: false }, false)).toBe(false);
    expect(thoughtsShown({ showThinking: true }, false)).toBe(true);
    expect(thoughtsShown({}, false)).toBe(true);
  });

  it("Code's agent window shows thoughts even before settings load", () => {
    expect(thoughtsShown(null, true)).toBe(true);
    expect(thoughtsShown({ showThinking: false }, true)).toBe(true);
  });
});

describe("onlyFoldsChanged", () => {
  it("is true when a fold is the only change", () => {
    expect(onlyFoldsChanged(log, collapseAll(log))).toBe(true);
    expect(onlyFoldsChanged(collapseAll(log), expandOne(collapseAll(log), 1))).toBe(true);
  });

  it("is false when a row is added, so the log follows the new row", () => {
    expect(onlyFoldsChanged(log, [...log, { kind: "assistant", text: "more", streaming: false }])).toBe(false);
  });

  it("is true when a panel is only dismissed, and false when its spec changes", () => {
    const spec = { title: "CI", elements: [{ type: "text" as const, text: "ok" }] };
    const shown: Item[] = [...log, { kind: "panel", id: "call-1", spec }];
    const hidden = shown.map((item) => (item.kind === "panel" ? { ...item, dismissed: true } : item));
    expect(onlyFoldsChanged(shown, hidden)).toBe(true);
    const replaced = shown.map((item) =>
      item.kind === "panel" ? { ...item, spec: { ...spec, title: "CI (green)" } } : item,
    );
    expect(onlyFoldsChanged(shown, replaced)).toBe(false);
  });

  it("is false when a thought or reply grows in place", () => {
    const grown = log.map((item) => (item.kind === "thought" ? { ...item, text: "hmm, well" } : item));
    expect(onlyFoldsChanged(log, grown)).toBe(false);
    const streamed = log.map((item) => (item.kind === "assistant" ? { ...item, text: "because so" } : item));
    expect(onlyFoldsChanged(log, streamed)).toBe(false);
  });
});
