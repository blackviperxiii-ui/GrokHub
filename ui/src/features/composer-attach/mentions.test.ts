import { describe, expect, it } from "vitest";
import { activeFileMention, hasUnattachedMention, insertFileMention } from "./mentions";

describe("composer @-mention helpers", () => {
  it("detects @file and other workspace mentions while ignoring emails", () => {
    expect(hasUnattachedMention("check @file")).toBe(true);
    expect(hasUnattachedMention("@file:src/main.rs")).toBe(true);
    expect(hasUnattachedMention("look at @symbol:parse_slash please")).toBe(true);
    expect(hasUnattachedMention("review @diff now")).toBe(true);
    expect(hasUnattachedMention("mail user@file.com")).toBe(false);
    expect(hasUnattachedMention("hello @alice")).toBe(false);
    expect(hasUnattachedMention("plain question")).toBe(false);
  });

  it("finds an active @file:<query> token at the caret", () => {
    expect(activeFileMention("see @file:src/App", 17)).toEqual({
      start: 4,
      end: 17,
      query: "src/App",
    });
    expect(activeFileMention("@file:", 6)).toEqual({
      start: 0,
      end: 6,
      query: "",
    });
    expect(activeFileMention("see @file:src/App.tsx next", 26)).toBeNull();
    expect(activeFileMention("user@file:foo", 13)).toBeNull();
  });

  it("inserts @file:rel/path cleanly at the caret or replaces an active @file prefix", () => {
    expect(insertFileMention("", 0, "src/App.tsx")).toEqual({
      text: "@file:src/App.tsx ",
      caret: 18,
    });
    expect(insertFileMention("check", 5, "src/App.tsx")).toEqual({
      text: "check @file:src/App.tsx ",
      caret: 24,
    });
    expect(insertFileMention("check  now", 6, "src/App.tsx")).toEqual({
      text: "check @file:src/App.tsx now",
      caret: 24,
    });
    expect(
      insertFileMention("look at @file:src/Ap please", 20, "src/App.tsx", { start: 8, end: 20 }),
    ).toEqual({
      text: "look at @file:src/App.tsx please",
      caret: 26,
    });
  });

  it("shows why autocomplete must recompute the replace range from the live caret", () => {
    // Stale end (one character short) leaves the leftover letter after the
    // inserted mention — the flaky ChatToCode failure mode.
    const draft = "@file:src/App.tsx nd @file:src/Cha";
    expect(
      insertFileMention(draft, draft.length, "src/Chat.tsx", { start: 21, end: 33 }).text,
    ).toBe("@file:src/App.tsx nd @file:src/Chat.tsx a");
    const live = activeFileMention(draft, draft.length);
    expect(live).toEqual({ start: 21, end: 34, query: "src/Cha" });
    expect(insertFileMention(draft, draft.length, "src/Chat.tsx", live!).text).toBe(
      "@file:src/App.tsx nd @file:src/Chat.tsx ",
    );
  });
});
