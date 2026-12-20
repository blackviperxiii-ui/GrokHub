import { describe, expect, it } from "vitest";
import { emptyParked, parkItems, type ParkedRun } from "./sessionRuns";

describe("sessionRuns", () => {
  it("keeps each chat's live items apart", () => {
    const parked = new Map<string, ParkedRun<string>>();
    parkItems(parked, "chat-a", (items) => [...items, "hello from A"]);
    parkItems(parked, "chat-b", (items) => [...items, "hello from B"]);
    parkItems(parked, "chat-a", (items) => [...items, "more A"]);
    expect(parked.get("chat-a")?.items).toEqual(["hello from A", "more A"]);
    expect(parked.get("chat-b")?.items).toEqual(["hello from B"]);
    expect(emptyParked<string>().busy).toBe(false);
  });
});
