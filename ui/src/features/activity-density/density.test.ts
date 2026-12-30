import { beforeEach, describe, expect, it } from "vitest";
import {
  ACTIVITY_DENSITY_KEY,
  hiddenRows,
  loadActivityDensity,
  saveActivityDensity,
  showsThinking,
} from "./density";

const turn = [
  { kind: "user" },
  { kind: "assistant" },
  { kind: "thought" },
  { kind: "tool", status: "running" },
  { kind: "tool", status: "completed" },
  { kind: "tool", status: "failed" },
  { kind: "assistant" },
];

describe("hiddenRows", () => {
  it("Show all hides nothing", () => {
    expect([...hiddenRows(turn, "all")]).toEqual([]);
  });

  it("Hide successful hides only the finished call", () => {
    expect([...hiddenRows(turn, "hide-successful")]).toEqual([4]);
  });

  it("Hide successful keeps a saved call that never gave a result", () => {
    expect([...hiddenRows([{ kind: "tool", status: "unfinished" }], "hide-successful")]).toEqual([]);
  });

  it("Hide successful also hides a saved tool-names line", () => {
    expect([...hiddenRows([{ kind: "tools" }], "hide-successful")]).toEqual([0]);
  });

  it("Hide all hides every call and every thought, and leaves the messages", () => {
    expect([...hiddenRows(turn, "hide-all")]).toEqual([2, 3, 4, 5]);
  });

  it("Zen hides the intermediate message, every thought, and every call", () => {
    expect([...hiddenRows(turn, "zen")].sort()).toEqual([1, 2, 3, 4, 5]);
  });

  it("Zen keeps the last reply before each later prompt", () => {
    const steered = [
      { kind: "user" },
      { kind: "assistant" },
      { kind: "tool", status: "completed" },
      { kind: "user" },
      { kind: "assistant" },
      { kind: "thought" },
      { kind: "assistant" },
    ];
    expect([...hiddenRows(steered, "zen")].sort()).toEqual([2, 4, 5]);
  });

  it("Zen keeps a question the person must answer", () => {
    const rows = [{ kind: "user" }, { kind: "elicit" }, { kind: "confirm" }, { kind: "assistant" }];
    expect([...hiddenRows(rows, "zen")]).toEqual([]);
  });
});

describe("showsThinking", () => {
  it("shows only while a turn runs in a mode that hides activity", () => {
    expect(showsThinking("hide-all", true)).toBe(true);
    expect(showsThinking("zen", true)).toBe(true);
    expect(showsThinking("hide-all", false)).toBe(false);
    expect(showsThinking("all", true)).toBe(false);
    expect(showsThinking("hide-successful", true)).toBe(false);
  });
});

describe("stored mode", () => {
  beforeEach(() => localStorage.clear());

  it("defaults to Show all", () => {
    expect(loadActivityDensity()).toBe("all");
  });

  it("reads back what was saved", () => {
    saveActivityDensity("hide-successful");
    expect(localStorage.getItem(ACTIVITY_DENSITY_KEY)).toBe("hide-successful");
    expect(loadActivityDensity()).toBe("hide-successful");
  });

  it("an unknown stored value is Show all", () => {
    localStorage.setItem(ACTIVITY_DENSITY_KEY, "loud");
    expect(loadActivityDensity()).toBe("all");
  });
});
