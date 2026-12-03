import { afterEach, describe, expect, it, vi } from "vitest";
import {
  cardIdOf,
  cardKey,
  dropAct,
  keyDirection,
  laneKey,
  laneOf,
  lessMotion,
  stepTarget,
} from "./dragTargets";

describe("dragTargets", () => {
  afterEach(() => {
    delete document.documentElement.dataset.reduceMotion;
    vi.unstubAllGlobals();
  });

  it("round-trips card and lane keys", () => {
    expect(cardKey("w-1")).toBe("card:w-1");
    expect(laneKey("doing")).toBe("lane:doing");
    expect(cardIdOf("card:w-1")).toBe("w-1");
    expect(cardIdOf("lane:doing")).toBeNull();
    expect(laneOf("lane:doing")).toBe("doing");
    expect(laneOf("card:w-1")).toBeNull();
  });

  it("puts a card above the card it is dropped on, in that card's lane", () => {
    expect(
      dropAct({ id: "a", lane: "todo" }, { kind: "card", id: "b", lane: "doing" }),
    ).toEqual({ kind: "place", to: "doing", before: "b" });
  });

  it("moves a card to the end of another lane", () => {
    expect(dropAct({ id: "a", lane: "todo" }, { kind: "lane", lane: "done" })).toEqual({
      kind: "move",
      to: "done",
    });
  });

  it("asks for nothing when dropped on itself, on its own lane, or nowhere", () => {
    expect(dropAct({ id: "a", lane: "todo" }, { kind: "card", id: "a", lane: "todo" })).toBeNull();
    expect(dropAct({ id: "a", lane: "todo" }, { kind: "lane", lane: "todo" })).toBeNull();
    expect(dropAct({ id: "a", lane: "todo" }, null)).toBeNull();
  });

  it("steps through drop spots and stops at both ends", () => {
    const order = ["x", "y", "z"];
    expect(stepTarget(order, "x", true)).toBe("y");
    expect(stepTarget(order, "z", true)).toBe("z");
    expect(stepTarget(order, "y", false)).toBe("x");
    expect(stepTarget(order, "x", false)).toBe("x");
    expect(stepTarget(order, "gone", true)).toBe("gone");
  });

  it("maps arrow keys to a direction", () => {
    expect(keyDirection("ArrowDown")).toBe(true);
    expect(keyDirection("ArrowRight")).toBe(true);
    expect(keyDirection("ArrowUp")).toBe(false);
    expect(keyDirection("ArrowLeft")).toBe(false);
    expect(keyDirection("Space")).toBeNull();
  });

  it("reads less motion from the app setting or the OS", () => {
    expect(lessMotion()).toBe(false);
    document.documentElement.dataset.reduceMotion = "true";
    expect(lessMotion()).toBe(true);
    document.documentElement.dataset.reduceMotion = "false";
    expect(lessMotion()).toBe(false);
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(prefers-reduced-motion: reduce)",
    }));
    expect(lessMotion()).toBe(true);
  });
});
