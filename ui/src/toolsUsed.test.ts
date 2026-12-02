import { describe, expect, it } from "vitest";
import {
  groupToolRows,
  toolsFoldOf,
  toolsFromNames,
  toolsMarker,
  usedToolsLabel,
} from "./toolsUsed";

describe("usedToolsLabel", () => {
  it("uses the singular for one tool", () => {
    expect(usedToolsLabel(1)).toBe("Used 1 tool");
  });

  it("uses the plural for three tools", () => {
    expect(usedToolsLabel(3)).toBe("Used 3 tools");
  });
});

describe("groupToolRows", () => {
  it("folds three consecutive tools into one group", () => {
    expect(
      groupToolRows([
        { kind: "user" },
        { kind: "tool" },
        { kind: "tool" },
        { kind: "tool" },
        { kind: "assistant" },
      ]),
    ).toEqual([
      { type: "single", index: 0 },
      { type: "tools", start: 1, end: 3 },
      { type: "single", index: 4 },
    ]);
  });

  it("splits when a thought sits between tool calls", () => {
    expect(
      groupToolRows([
        { kind: "tool" },
        { kind: "thought" },
        { kind: "tool" },
        { kind: "tool" },
      ]),
    ).toEqual([
      { type: "tools", start: 0, end: 0 },
      { type: "single", index: 1 },
      { type: "tools", start: 2, end: 3 },
    ]);
  });

  it("leaves a permission card outside the group", () => {
    expect(
      groupToolRows([
        { kind: "tool" },
        { kind: "permission" },
        { kind: "tool" },
      ]),
    ).toEqual([
      { type: "tools", start: 0, end: 0 },
      { type: "single", index: 1 },
      { type: "tools", start: 2, end: 2 },
    ]);
  });
});

describe("toolsMarker", () => {
  it("marks running while any call is in progress", () => {
    expect(
      toolsMarker([
        { status: "completed" },
        { status: "running" },
      ]),
    ).toBe("running");
  });

  it("marks failed after a call fails and none are running", () => {
    expect(
      toolsMarker([
        { status: "completed" },
        { status: "failed" },
      ]),
    ).toBe("failed");
  });

  it("is quiet when every call finished cleanly", () => {
    expect(toolsMarker([{ status: "done" }, { status: "completed" }])).toBeNull();
  });
});

describe("toolsFoldOf", () => {
  it("starts collapsed when nothing was chosen", () => {
    expect(toolsFoldOf(undefined)).toBe("minimized");
  });

  it("keeps a hand-chosen expand across a re-render", () => {
    expect(toolsFoldOf("expanded")).toBe("expanded");
  });
});

describe("toolsFromNames", () => {
  it("turns a saved tools line into one row per name", () => {
    expect(toolsFromNames("read_file, web_search")).toEqual([
      {
        kind: "tool",
        id: "saved-tool-0-read_file",
        title: "read_file",
        status: "done",
        detail: "",
      },
      {
        kind: "tool",
        id: "saved-tool-1-web_search",
        title: "web_search",
        status: "done",
        detail: "",
      },
    ]);
  });
});
