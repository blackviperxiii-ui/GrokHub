import type { ChatEvent } from "../../api";
import { describe, expect, it } from "vitest";
import { EMPTY_REPLY, foldReply } from "./replyFold";
import { liveParts, savedParts, splitGlued, turnParts } from "./turnParts";

describe("turnParts", () => {
  it("splits glued sentences and leaves names and code whole", () => {
    expect(splitGlued("Before I assign anything.The 3MF is one body. Reading the CFS.The last inspect failed")).toEqual([
      "Before I assign anything.",
      "The 3MF is one body. Reading the CFS.",
      "The last inspect failed",
    ]);
    expect(splitGlued("Open part.3mf at 0.2 mm and run `a.Bee` now.")).toEqual(["Open part.3mf at 0.2 mm and run `a.Bee` now."]);
  });

  it("puts the text after the newest tool up as the answer", () => {
    const events: ChatEvent[] = [
      { kind: "text", text: "Looking." },
      { kind: "tool", id: "a", title: "inspect", status: "completed", detail: "" },
      { kind: "text", text: "Use bands." },
    ];
    const reply = events.reduce((now, event) => foldReply(now, event), EMPTY_REPLY);
    expect(liveParts(reply)).toMatchObject({ steps: ["Looking."], answer: "Use bands." });
  });

  it("moves tagged thinking out of the reply", () => {
    expect(turnParts([], [], "<think>Check the slots.</think>Use slot 2.")).toEqual({
      trace: [{ kind: "thought", text: "Check the slots." }],
      steps: [],
      answer: "Use slot 2.",
    });
  });

  it("keeps the last words of a turn that stopped on a tool as its answer", () => {
    const parts = savedParts([
      { role: "assistant", text: "Looking." },
      { role: "tools", text: "inspect" },
      { role: "assistant", text: "Stopped here." },
      { role: "tools", text: "slice" },
    ]);
    expect(parts.steps).toEqual(["Looking."]);
    expect(parts.answer).toBe("Stopped here.");
  });
});
