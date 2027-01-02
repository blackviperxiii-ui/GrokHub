import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";
import {
  appendComposerDraft,
  clearComposerDrafts,
  COMPOSER_DRAFTS_KEY,
  readComposerDraft,
  takeUnsentDraft,
  useSavedComposerDraft,
  writeComposerDraft,
} from "./composerDrafts";

const draft = (text: string, unsent = false) => ({ text, untyped: [], unsent });

describe("composerDrafts", () => {
  beforeEach(() => localStorage.clear());
  afterEach(() => {
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it("keeps each chat's exact text and what the window put in it", () => {
    writeComposerDraft("a", { text: " one\n two ", untyped: ["@x"], unsent: false });
    writeComposerDraft("b", draft("bee"));
    expect(readComposerDraft("a")).toEqual({ text: " one\n two ", untyped: ["@x"], unsent: false });
    expect(readComposerDraft("b")?.text).toBe("bee");
    expect(readComposerDraft("c")).toBeNull();
  });

  it("adds lines under a chat's draft and keeps what the window put there", () => {
    expect(appendComposerDraft("a", ["one", "two"], ["two"])).toEqual({ text: "one\n\ntwo", untyped: ["two"] });
    appendComposerDraft("a", ["three"], []);
    expect(readComposerDraft("a")).toEqual({ text: "one\n\ntwo\n\nthree", untyped: ["two"], unsent: false });
    expect(appendComposerDraft("b", ["next"], [], { text: "mine ", untyped: ["x"] })).toEqual({
      text: "mine\n\nnext",
      untyped: ["x"],
    });
  });

  it("clears on blank text and leaves no key behind", () => {
    writeComposerDraft("a", draft("one"));
    writeComposerDraft("a", draft(" \n "));
    expect(localStorage.getItem(COMPOSER_DRAFTS_KEY)).toBeNull();
  });

  it("clears only the chats named", () => {
    for (const id of ["a", "b", "c"]) writeComposerDraft(id, draft(id));
    clearComposerDrafts(["a", "c"]);
    expect([readComposerDraft("a"), readComposerDraft("b")?.text, readComposerDraft("c")]).toEqual([null, "b", null]);
  });

  it("keeps the 50 most recently edited chats", () => {
    for (let i = 0; i < 50; i++) writeComposerDraft(`c${i}`, draft(`t${i}`));
    writeComposerDraft("c0", draft("edited again"));
    writeComposerDraft("new", draft("new"));
    expect(readComposerDraft("c0")?.text).toBe("edited again");
    expect(readComposerDraft("c1")).toBeNull();
    expect(readComposerDraft("c2")?.text).toBe("t2");
    expect(JSON.parse(localStorage.getItem(COMPOSER_DRAFTS_KEY)!)).toHaveLength(50);
  });

  it("takes the newest unsent chat's draft once", () => {
    writeComposerDraft("old", draft("old", true));
    writeComposerDraft("new", draft("new", true));
    writeComposerDraft("saved", draft("saved"));
    expect(takeUnsentDraft()?.text).toBe("new");
    expect(takeUnsentDraft()?.text).toBe("old");
    expect(takeUnsentDraft()).toBeNull();
    expect(readComposerDraft("saved")?.text).toBe("saved");
  });

  it("survives broken saved data and storage that throws", () => {
    localStorage.setItem(COMPOSER_DRAFTS_KEY, "{oops");
    expect(readComposerDraft("a")).toBeNull();
    localStorage.setItem(COMPOSER_DRAFTS_KEY, JSON.stringify([null, { chat: "a", text: 3 }]));
    expect(readComposerDraft("a")).toBeNull();
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new DOMException("full", "QuotaExceededError");
    });
    expect(() => writeComposerDraft("a", draft("one"))).not.toThrow();
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new DOMException("denied", "SecurityError");
    });
    expect(readComposerDraft("a")).toBeNull();
  });

  it("saves 250 ms after typing stops, at once when emptied, and at once when the page goes away", () => {
    vi.useFakeTimers();
    const untyped = { current: [] as string[] };
    const { rerender } = renderHook(({ text }) => useSavedComposerDraft("a", text, untyped, false), {
      initialProps: { text: "h" },
    });
    act(() => vi.advanceTimersByTime(200));
    rerender({ text: "hi" });
    act(() => vi.advanceTimersByTime(249));
    expect(readComposerDraft("a")).toBeNull();
    act(() => vi.advanceTimersByTime(1));
    expect(readComposerDraft("a")?.text).toBe("hi");
    rerender({ text: "" });
    expect(readComposerDraft("a")).toBeNull();
    rerender({ text: "bye" });
    window.dispatchEvent(new Event("pagehide"));
    expect(readComposerDraft("a")?.text).toBe("bye");
  });
});
