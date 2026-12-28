import { describe, expect, it } from "vitest";
import type { LibraryView, LocalAiView } from "../../api";
import { NO_SPACE, offerSize, overall, plan, troubleLine } from "./localSetup";

function view(
  over: { engine?: string; status?: string; selected?: string } = {},
): LocalAiView {
  return {
    engine: { state: over.engine ?? "missing" },
    status: { state: over.status ?? "Not set up" },
    picker: {
      selected: over.selected ?? "gemma-e4b",
      models: [{ id: "gemma-e4b", size: "4.7 GB" }],
    },
  } as unknown as LocalAiView;
}

function library(state: string | null): LibraryView {
  const rows = state === null ? [] : [{ id: "gemma-e4b", state }];
  return { tabs: [{ rows }] } as unknown as LibraryView;
}

describe("plan", () => {
  it("gets the engine and the picked model on a bare PC", () => {
    expect(plan(view(), library("download"))).toEqual({
      kind: "get",
      id: "gemma-e4b",
      size: "4.7 GB",
      engine: true,
    });
  });

  it("updates an installed engine that is outdated or uses another backend", () => {
    const v = view({ engine: "ready" });
    v.engine.needsUpdate = true;
    expect(plan(v, library("resume"))).toEqual({
      kind: "get",
      id: "gemma-e4b",
      size: "4.7 GB",
      engine: true,
    });
    expect(plan(v, library("downloaded"))).toEqual({
      kind: "get",
      id: "gemma-e4b",
      size: "",
      engine: true,
    });
  });

  it("skips the engine when it is already there", () => {
    expect(plan(view({ engine: "ready" }), library("resume"))).toEqual({
      kind: "get",
      id: "gemma-e4b",
      size: "4.7 GB",
      engine: false,
    });
  });

  it("does nothing on a PC that already has a model", () => {
    expect(plan(view({ status: "Ready" }), library("download"))).toEqual({
      kind: "ready",
    });
  });

  it("does nothing without an engine build, or for a pick that will not run", () => {
    expect(plan(view({ engine: "noBuild" }), library("download"))).toEqual({
      kind: "nothing",
    });
    expect(plan(view(), library("wontRun"))).toEqual({ kind: "nothing" });
    expect(plan(view(), library(null))).toEqual({ kind: "nothing" });
  });

  it("only fetches the engine when the model file is already on disk", () => {
    expect(plan(view(), library("downloaded"))).toEqual({
      kind: "get",
      id: "gemma-e4b",
      size: "",
      engine: true,
    });
    expect(plan(view({ engine: "ready" }), library("downloaded"))).toEqual({
      kind: "ready",
    });
  });
});

describe("offerSize", () => {
  it("names the pick's size, or null when nothing would download", () => {
    expect(offerSize(view())).toBe("4.7 GB");
    expect(offerSize(view({ status: "Ready" }))).toBeNull();
    expect(offerSize(view({ engine: "noBuild" }))).toBeNull();
  });
});

describe("overall", () => {
  it("fills the first tenth with the engine and the rest with the model", () => {
    expect(overall("engine", 100, true)).toBe(10);
    expect(overall("model", 0, true)).toBe(10);
    expect(overall("model", 50, true)).toBe(55);
    expect(overall("model", 100, true)).toBe(100);
    expect(overall("model", 40, false)).toBe(40);
    expect(overall("model", null, true)).toBeNull();
  });
});

describe("troubleLine", () => {
  it("never retries a full disk on its own", () => {
    expect(troubleLine("free space", true)).toEqual({
      line: NO_SPACE,
      retry: false,
    });
  });

  it("retries other failures while retries are left, then asks the person", () => {
    expect(troubleLine("download", true).retry).toBe(true);
    const last = troubleLine("download", false);
    expect(last.retry).toBe(false);
    expect(last.line).toContain("Try again");
  });
});
