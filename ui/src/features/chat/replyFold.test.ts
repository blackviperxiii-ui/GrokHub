import { describe, expect, it } from "vitest";
import type { ChatEvent } from "../../api";
import { EMPTY_REPLY, foldReply, type ReplyFold } from "./replyFold";

function fold(events: [number, ChatEvent][]) {
  return events.reduce<ReplyFold>((reply, [at, event]) => foldReply(reply, event, at), { ...EMPTY_REPLY, startedAt: 1_000 });
}

describe("foldReply", () => {
  it("keeps one turn's thoughts and steps in order, timed from when the message went", () => {
    const reply = fold([
      [5_000, { kind: "thought", text: "Look " }],
      [6_000, { kind: "thought", text: "first." }],
      [7_000, { kind: "tool", id: "t1", title: "read_file", status: "in_progress", detail: '{"path":"a"}' }],
      [9_000, { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "hi" }],
      [12_000, { kind: "text", text: "It says hi." }],
    ]);
    expect(reply.text).toBe("It says hi.");
    expect(reply.thinking).toBe(false);
    expect(reply.trace).toEqual([
      { kind: "thought", text: "Look first.", startedAt: 1_000, endedAt: 6_000 },
      {
        kind: "tool",
        id: "t1",
        title: "read_file",
        status: "completed",
        detail: "hi",
        args: '{"path":"a"}',
        startedAt: 6_000,
        endedAt: 12_000,
      },
    ]);
  });

  it("grows a running step with what its command writes", () => {
    const step = { kind: "tool", id: "c1", title: "run_terminal_command", detail: "{}" } as const;
    const reply = fold([
      [2_000, { ...step, status: "in_progress" }],
      [3_000, { kind: "toolOutput", id: "c1", chunk: "one\n" }],
      [4_000, { kind: "toolOutput", id: "other", chunk: "no" }],
    ]);
    expect(reply.trace).toEqual([{ ...step, status: "in_progress", live: "one\n", startedAt: 1_000, endedAt: 3_000 }]);
  });

  it("leaves the time spent on the answer out when thinking picks up again", () => {
    const { trace } = fold([
      [6_000, { kind: "thought", text: "One." }],
      [6_000, { kind: "text", text: "Words" }],
      [60_000, { kind: "tool", id: "t1", title: "bash", status: "in_progress", detail: "" }],
      [62_000, { kind: "tool", id: "t1", title: "bash", status: "completed", detail: "" }],
    ]);
    expect(trace[trace.length - 1].endedAt! - trace[0].startedAt!).toBe(7_000);
  });

  it("a second call under a used id is a step of its own", () => {
    const { trace } = fold([
      [2_000, { kind: "tool", id: "x", title: "bash", status: "in_progress", detail: "ls" }],
      [3_000, { kind: "tool", id: "x", title: "bash", status: "completed", detail: "A" }],
      [4_000, { kind: "tool", id: "x", title: "bash", status: "in_progress", detail: "pwd" }],
      [5_000, { kind: "tool", id: "x", title: "bash", status: "completed", detail: "B" }],
    ]);
    expect(trace).toMatchObject([{ args: "ls", detail: "A" }, { args: "pwd", detail: "B" }]);
  });

  it("a dropped draft takes back only the words after the last step", () => {
    const reply = fold([
      [2_000, { kind: "text", text: "Kept. " }],
      [3_000, { kind: "tool", id: "t1", title: "bash", status: "completed", detail: "" }],
      [4_000, { kind: "text", text: "Dropped." }],
      [5_000, { kind: "draftDropped" }],
    ]);
    expect(reply.text).toBe("Kept. ");
    expect(reply.trace).toHaveLength(1);
  });

  it("joins the updates between tools with a break", () => {
    const reply = fold([
      [2_000, { kind: "text", text: "Before I " }],
      [2_100, { kind: "text", text: "assign anything." }],
      [3_000, { kind: "tool", id: "t1", title: "inspect", status: "completed", detail: "" }],
      [4_000, { kind: "text", text: "the 3MF is one body." }],
      [5_000, { kind: "text", text: "Next the slots." }],
    ]);
    expect(reply.text).toBe("Before I assign anything.\n\nthe 3MF is one body.\n\nNext the slots.");
    expect(reply.cuts).toEqual([25, 47]);
  });

  it("folds a substantial whitespace duplicate across a step break", () => {
    const unit =
      "Ha, my underwear situation is strictly theoretical—I'm a text gremlin with no body to dress.";
    const reply = fold([
      [2_000, { kind: "text", text: unit }],
      [3_000, { kind: "tool", id: "t1", title: "inspect", status: "completed", detail: "" }],
      [4_000, { kind: "text", text: unit }],
    ]);
    expect(reply.text).toBe(unit);
  });

  it("keeps a repeated thought once", () => {
    const reply = fold([
      [2_000, { kind: "thought", text: "Look first." }],
      [2_100, { kind: "thought", text: "Look first." }],
    ]);
    expect(reply.trace).toMatchObject([{ kind: "thought", text: "Look first." }]);
  });
});
