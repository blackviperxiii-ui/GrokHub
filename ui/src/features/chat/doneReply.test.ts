import { describe, expect, it } from "vitest";
import type { Item } from "../../Chat";
import { applyDoneReply } from "./doneReply";

const ask: Item = { kind: "user", text: "plan my trip" };
const steer = (text = "make it cheaper"): Item => ({ kind: "user", text, steered: true });
const live = (text: string): Item => ({ kind: "assistant", text, streamBuf: text, streaming: true });
const tool: Item = { kind: "tool", id: "t1", title: "read_file", status: "done", detail: "" };
const shown = (items: Item[]) => items.map((it) => (it.kind === "user" || it.kind === "assistant" ? it.text : it.kind));

describe("applyDoneReply after a steer", () => {
  it("writes only the rest of a joined reply below the steer, twice the same", () => {
    const done = applyDoneReply([ask, live("Take the train."), steer(), live("The bus")], ["Take the train.\n\nThe bus is cheaper."]);
    expect(shown(done)).toEqual(["plan my trip", "Take the train.", "make it cheaper", "The bus is cheaper."]);
    expect(done.some((it) => it.kind === "assistant" && it.streaming)).toBe(false);
    expect(applyDoneReply(done, ["Take the train.\n\nThe bus is cheaper."])).toEqual(done);
  });

  it("drops the segments already shown above the steer", () => {
    const items = [ask, live("Checking trains."), tool, live("Take the train."), steer(), tool, live("The bus is cheaper.")];
    expect(shown(applyDoneReply(items, ["Checking trains.", "Take the train.", "The bus is cheaper."]))).toEqual(shown(items));
  });

  it("adds words that never streamed and handles two steers", () => {
    const items = [ask, live("One."), steer("a"), live("Two."), steer("b")];
    expect(shown(applyDoneReply(items, ["One.Two.Three."]))).toEqual(["plan my trip", "One.", "a", "Two.", "b", "Three."]);
    expect(shown(applyDoneReply(items, ["One.Two."]))).toEqual(shown(items));
  });

  it("fills the bubbles as usual when nothing came before the steer", () => {
    expect(shown(applyDoneReply([ask, steer(), live("Hi")], ["Hi there."]))).toEqual(["plan my trip", "make it cheaper", "Hi there."]);
  });

  it("finds the cut when the earlier text was cleaned up", () => {
    const items = [ask, live("um Take the train."), steer(), live("The bus is cheaper.")];
    expect(shown(applyDoneReply(items, ["Take the train. The bus is cheaper!"]))).toEqual([
      "plan my trip", "um Take the train.", "make it cheaper", "The bus is cheaper!",
    ]);
  });

  it("keeps a later turn's reply whole when it shares nothing with the earlier one", () => {
    const items = [ask, live("Take the train."), steer(), live("Helper done")];
    expect(shown(applyDoneReply(items, ["Helper done."]))).toEqual(["plan my trip", "Take the train.", "make it cheaper", "Helper done."]);
  });

  it("trims a recap's whole-reply body", () => {
    const body = "Checking.Fixed it.";
    const recap: Item = { kind: "recap", body, lines: [], needsYou: [], undo: [], steps: [] };
    const items = [ask, live("Checking."), tool, steer(), live(body), recap];
    expect(shown(applyDoneReply(items, ["Checking.", "Fixed it."]))).toEqual([
      "plan my trip", "Checking.", "tool", "make it cheaper", "Fixed it.", "recap",
    ]);
  });
});
