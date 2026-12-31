import { describe, expect, it } from "vitest";
import { applyEvent, type Item } from "../../Chat";
import type { ChatEvent } from "../../api";
import {
  argPreview,
  foldAt,
  groupTraceRows,
  LIVE_MAX,
  onlyFoldsChanged,
  savedTraceItems,
  seconds,
  setFold,
  shownLive,
  stampTrace,
  thoughtsBefore,
  thoughtsShown,
  restartClock,
  toolsFromNames,
  toolState,
  traceLabel,
  tracePreview,
  withThoughts,
  type ToolItem,
  type TraceItem,
} from "./trace";

const log: Item[] = [
  { kind: "user", text: "why?" },
  { kind: "thought", text: "hmm" },
  { kind: "tool", id: "t1", title: "read_file", status: "done", detail: "a" },
  { kind: "assistant", text: "because", streaming: false },
];

const tool = (title: string, status: string, over: Partial<TraceItem> = {}): TraceItem =>
  ({ kind: "tool", id: title, title, status, detail: "", ...over }) as TraceItem;

/** Plays events onto a log at given times, as Chat does. */
function play(items: Item[], events: [number, ChatEvent][]): Item[] {
  return events.reduce((now, [at, event]) => stampTrace(now, applyEvent(now, event), at), items);
}

describe("groupTraceRows", () => {
  it("makes one tree of interleaved thoughts and tools, in order", () => {
    expect(
      groupTraceRows([
        { kind: "user" },
        { kind: "thought" },
        { kind: "tool" },
        { kind: "tool" },
        { kind: "thought" },
        { kind: "assistant" },
      ]),
    ).toEqual([
      { type: "single", index: 0 },
      { type: "trace", start: 1, end: 4 },
      { type: "single", index: 5 },
    ]);
  });

  it("joins a saved tools line with the thought beside it", () => {
    expect(groupTraceRows([{ kind: "tools" }, { kind: "thought" }])).toEqual([{ type: "trace", start: 0, end: 1 }]);
  });

  it("leaves a question outside, between two trees", () => {
    expect(groupTraceRows([{ kind: "tool" }, { kind: "elicit" }, { kind: "tool" }])).toEqual([
      { type: "trace", start: 0, end: 0 },
      { type: "single", index: 1 },
      { type: "trace", start: 2, end: 2 },
    ]);
  });
});

describe("the clock", () => {
  it("counts the silent pause before the first thought and stops when the answer starts", () => {
    const items = play([{ kind: "user", text: "why?", at: 1_000 }], [
      [6_000, { kind: "thought", text: "Hmm. " }],
      [7_000, { kind: "tool", id: "t1", title: "read_file", status: "in_progress", detail: "{}" }],
      [8_000, { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "ok" }],
      [9_000, { kind: "text", text: "Be" }],
      [20_000, { kind: "text", text: "cause" }],
    ]);
    expect(traceLabel(items.slice(1, 3) as TraceItem[])).toBe("Thought for 8s · 1 tool");
  });

  it("a thought that lands mid-reply leaves the time of the reply alone", () => {
    const items = play([{ kind: "user", text: "why?", at: 0 }], [
      [1_000, { kind: "text", text: "Let me look." }],
      [2_000, { kind: "thought", text: "Waiting" }],
      [5_000, { kind: "thought", text: " still" }],
    ]);
    expect(items.map((item) => item.kind)).toEqual(["user", "thought", "assistant"]);
    expect(items[1]).toMatchObject({ text: "Waiting still", startedAt: 0, endedAt: 0 });
  });

  it("a late note joins the thought above a streaming answer without adding its time", () => {
    const items = play([{ kind: "user", text: "why?", at: 0 }], [
      [5_000, { kind: "thought", text: "Hmm." }],
      [5_000, { kind: "text", text: "Because" }],
      [65_000, { kind: "thought", text: " Checked." }],
    ]);
    expect(items[1]).toMatchObject({ text: "Hmm. Checked." });
    expect(traceLabel(items.slice(1, 2) as TraceItem[])).toBe("Thought for 5s");
  });

  it("a second call under a used id is a step of its own, with its own argument", () => {
    const items = play([{ kind: "user", text: "read both", at: 0 }], [
      [1_000, { kind: "tool", id: "x", title: "read_file", status: "in_progress", detail: '{"path":"a.rs"}' }],
      [2_000, { kind: "tool", id: "x", title: "read_file", status: "completed", detail: "A" }],
      [3_000, { kind: "tool", id: "x", title: "read_file", status: "in_progress", detail: '{"path":"b.rs"}' }],
      [4_000, { kind: "tool", id: "x", title: "read_file", status: "completed", detail: "B" }],
    ]);
    expect(items.slice(1)).toMatchObject([
      { args: '{"path":"a.rs"}', detail: "A" },
      { args: '{"path":"b.rs"}', detail: "B" },
    ]);
  });

  it("a message that goes again counts from its new try, not from its first", () => {
    const tried = play([{ kind: "user", text: "why?", at: 0 }], [[2_000, { kind: "thought", text: "Hmm." }]]);
    const items = play(restartClock(tried, 7_200_000), [
      [7_203_000, { kind: "thought", text: " Now." }],
      [7_204_000, { kind: "text", text: "Because" }],
    ]);
    expect(traceLabel(items.slice(1, 2) as TraceItem[])).toBe("Thought for 4s");
    expect(restartClock([{ kind: "thought", text: "x" }], 1)).toEqual([{ kind: "thought", text: "x" }]);
  });

  it("writes seconds and minutes, and nothing under a second", () => {
    expect([seconds(undefined), seconds(999), seconds(8_900), seconds(65_000)]).toEqual(["", "", "8s", "1m 5s"]);
  });
});

describe("traceLabel", () => {
  it("names thoughts and tools", () => {
    expect(traceLabel([{ kind: "thought", text: "hmm" }])).toBe("Thought");
    expect(traceLabel([{ kind: "thought", text: "hmm" }, tool("a", "done"), tool("b", "done")])).toBe("Thought · 2 tools");
    expect(traceLabel([tool("a", "done")])).toBe("Used 1 tool");
    expect(traceLabel([{ kind: "tools", text: "read_file, web_search, grep" }])).toBe("Used 3 tools");
  });

  it("an empty thought is nothing without a time, and its time with one", () => {
    expect(traceLabel([{ kind: "thought", text: " " }])).toBeNull();
    expect(traceLabel([{ kind: "thought", text: "", startedAt: 0, endedAt: 400 }])).toBeNull();
    expect(traceLabel([{ kind: "thought", text: "", startedAt: 0, endedAt: 4_000 }])).toBe("Thought for 4s");
    expect(traceLabel([{ kind: "thought", text: "" }, tool("a", "done")])).toBe("Used 1 tool");
    expect(traceLabel([{ kind: "thought", text: "", source: "redacted" }])).toBe("Thought");
  });
});

describe("tracePreview", () => {
  it("shows the newest line of the latest thought without its Markdown", () => {
    expect(tracePreview([{ kind: "thought", text: "First.\n\n- **Check** the `config`\n" }])).toBe("Check the config");
  });

  it("names the tool that runs, then goes back to the thought", () => {
    const thought: TraceItem = { kind: "thought", text: "Look." };
    expect(tracePreview([thought, tool("read_file", "in_progress")])).toBe("Running read_file…");
    expect(tracePreview([thought, tool("read_file", "completed")])).toBe("Look.");
    expect(tracePreview([tool("read_file", "completed")])).toBe("");
  });

  it("hides leaked rehearsal from collapsed previews", () => {
    const leaked =
      "This turn's required elements are checked. Now the reply per the turn's style: warm.";
    expect(tracePreview([{ kind: "commentary", itemIndex: 0, text: leaked }])).toBe("");
    expect(tracePreview([{ kind: "thought", text: leaked }])).toBe("");
  });
});

describe("argPreview", () => {
  it("picks the argument that says what the call was about", () => {
    expect(argPreview('{"limit":5,"note":"x","path":"src/main.rs"}')).toBe("src/main.rs");
    expect(argPreview('{"depth":2,"topic":"fans"}')).toBe("fans");
    expect(argPreview("git log\n  -1")).toBe("git log -1");
    expect(argPreview('{"path":"src/ma')).toBe('{"path":"src/ma');
    expect(argPreview('{"content":"a \\"b\\" c","target_file":"C:\\\\x\\\\a.rs","more":"cut…')).toBe("C:\\x\\a.rs");
    expect([argPreview("{}"), argPreview(undefined)]).toEqual(["", ""]);
    expect(argPreview("x".repeat(100))).toBe(`${"x".repeat(79)}…`);
  });

  it("a finished call keeps the arguments it ran with", () => {
    const items = play([], [
      [1, { kind: "tool", id: "t1", title: "read_file", status: "in_progress", detail: '{"path":"a.rs"}' }],
      [2, { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "fn main() {}" }],
    ]);
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({ args: '{"path":"a.rs"}', detail: "fn main() {}", status: "completed" });
  });
});

describe("toolState", () => {
  it("reads every status the engines send", () => {
    expect(["pending", "running", "in_progress"].map(toolState)).toEqual(["running", "running", "running"]);
    expect(["failed", "error"].map(toolState)).toEqual(["failed", "failed"]);
    expect(["done", "completed"].map(toolState)).toEqual(["done", "done"]);
  });
});

describe("folds", () => {
  it("opens one tree and leaves the others", () => {
    const two = [...log, { kind: "user", text: "and?" }, { kind: "thought", text: "more" }] as Item[];
    const open = setFold(two, 1, 2, "expanded");
    expect([foldAt(open, 1, 2), foldAt(open, 5, 5)]).toEqual(["expanded", undefined]);
    expect(foldAt(setFold(open, 1, 2, "minimized"), 1, 2)).toBe("minimized");
  });

  it("a choice stays when the step it sits on changes", () => {
    let items: Item[] = [{ kind: "tool", id: "t1", title: "read_file", status: "running", detail: "" }];
    items = setFold(items, 0, 0, "expanded");
    items = applyEvent(items, { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "ok" });
    expect(foldAt(items, 0, 0)).toBe("expanded");
  });
});

describe("thoughtsShown", () => {
  it("shows thoughts by default, and before settings load goes by the last known choice", () => {
    expect(thoughtsShown(null, { local: null })).toBe(true);
    expect(thoughtsShown({}, { local: null })).toBe(true);
    expect(thoughtsShown(null, { local: false })).toBe(false);
  });

  it("follows Show thinking once settings load", () => {
    expect(thoughtsShown({ showThinking: false }, { local: true })).toBe(false);
    expect(thoughtsShown({ showThinking: true }, { local: false })).toBe(true);
  });

  it("a chat with a project always shows them", () => {
    expect(thoughtsShown({ showThinking: false }, { local: false, always: true })).toBe(true);
  });

  it("the web app's own choice wins there", () => {
    expect(thoughtsShown({ showThinking: false }, { local: true, remote: true })).toBe(true);
    expect(thoughtsShown({ showThinking: true }, { local: false, remote: true, always: true })).toBe(false);
    expect(thoughtsShown({ showThinking: false }, { local: null, remote: true })).toBe(false);
  });
});

describe("onlyFoldsChanged", () => {
  it("is true when a fold is the only change", () => {
    expect(onlyFoldsChanged(log, setFold(log, 1, 2, "expanded"))).toBe(true);
  });

  it("is false when a row is added, so the log follows the new row", () => {
    expect(onlyFoldsChanged(log, [...log, { kind: "assistant", text: "more", streaming: false }])).toBe(false);
  });

  it("is true when a panel is only dismissed, and false when its spec changes", () => {
    const spec = { title: "CI", elements: [{ type: "text" as const, text: "ok" }] };
    const shown: Item[] = [...log, { kind: "panel", id: "call-1", spec }];
    const hidden = shown.map((item) => (item.kind === "panel" ? { ...item, dismissed: true } : item));
    expect(onlyFoldsChanged(shown, hidden)).toBe(true);
    const replaced = shown.map((item) =>
      item.kind === "panel" ? { ...item, spec: { ...spec, title: "CI (green)" } } : item,
    );
    expect(onlyFoldsChanged(shown, replaced)).toBe(false);
  });

  it("is false when a thought or a reply grows in place, or a tool ends", () => {
    expect(onlyFoldsChanged(log, log.map((item) => (item.kind === "assistant" ? { ...item, text: "because so" } : item)))).toBe(false);
    expect(onlyFoldsChanged(log, log.map((item) => (item.kind === "thought" ? { ...item, text: "hmm, well" } : item)))).toBe(false);
    expect(onlyFoldsChanged(log, log.map((item) => (item.kind === "tool" ? { ...item, status: "failed" } : item)))).toBe(false);
  });
});

describe("saved lines", () => {
  it("turns a names-only tools line into one step per name", () => {
    expect(toolsFromNames("read_file, web_search")).toEqual([
      { kind: "tool", id: "saved-tool-0-read_file", title: "read_file", status: "done", detail: "" },
      { kind: "tool", id: "saved-tool-1-web_search", title: "web_search", status: "done", detail: "" },
    ]);
  });

  it("turns saved steps into tools with arguments, output and status", () => {
    expect(
      savedTraceItems({
        role: "tools",
        text: "read_file, bash",
        steps: [
          { callId: "c1", name: "read_file", arguments: '{"path":"a"}', output: "hi", status: "completed" },
          { callId: "", name: "bash", arguments: "", output: "", status: "failed" },
        ],
      }),
    ).toEqual([
      { kind: "tool", id: "c1", title: "read_file", status: "completed", detail: "hi", args: '{"path":"a"}' },
      { kind: "tool", id: "saved-step-1-bash", title: "bash", status: "failed", detail: "" },
    ]);
  });

  it("keeps a thought's source and leaves other lines alone", () => {
    expect(savedTraceItems({ role: "thought", text: "x", source: "summary" })).toEqual([
      { kind: "thought", text: "x", source: "summary" },
    ]);
    expect(savedTraceItems({ role: "user", text: "x" })).toEqual([]);
  });
});

describe("copy with thoughts", () => {
  it("takes the thoughts of that turn only", () => {
    const two = [...log, { kind: "user", text: "and?" }, { kind: "thought", text: "more" }, { kind: "assistant", text: "so", streaming: false }] as Item[];
    expect(thoughtsBefore(two, 3)).toBe("hmm");
    expect(thoughtsBefore(two, 6)).toBe("more");
    expect(withThoughts("more", "so")).toBe("Thinking:\n\nmore\n\nAnswer:\n\nso");
  });
});

describe("live output", () => {
  const start: ChatEvent = { kind: "tool", id: "c1", title: "run_terminal_command", status: "in_progress", detail: '{"command":"make"}' };
  const wrote = (chunk: string, id = "c1"): ChatEvent => ({ kind: "toolOutput", id, chunk });
  const step = (items: Item[]) => items.filter((item) => item.kind === "tool").pop();

  it("grows the running step, and the result takes its place", () => {
    let items = play([{ kind: "user", text: "build" }], [[1, start], [2, wrote("one\n")], [3, wrote("two\n")]]);
    expect(step(items)).toMatchObject({ status: "in_progress", live: "one\ntwo\n" });
    items = play(items, [[4, { ...start, status: "completed", detail: "exit 0" }]]);
    expect(step(items)).toMatchObject({ status: "completed", detail: "exit 0", args: '{"command":"make"}' });
    expect(step(items)).not.toHaveProperty("live");
    // A late chunk changes nothing once the step ended.
    expect(applyEvent(items, wrote("late"))).toBe(items);
  });

  it("goes on after a message steers the running turn, and the result still ends the same step", () => {
    const steered: Item = { kind: "user", text: "also lint", steered: true };
    let items: Item[] = [...play([{ kind: "user", text: "build" }], [[1, start], [2, wrote("one\n")]]), steered];
    items = play(items, [[3, wrote("two\n")]]);
    expect(step(items)).toMatchObject({ live: "one\ntwo\n" });
    items = play(items, [[4, { ...start, status: "completed", detail: "exit 0" }]]);
    expect(items.filter((item) => item.kind === "tool")).toHaveLength(1);
    expect(step(items)).toMatchObject({ status: "completed", detail: "exit 0", endedAt: 4 });
  });

  it("leaves other calls and earlier turns alone", () => {
    const items: Item[] = [...play([{ kind: "user", text: "build" }], [[1, start]]), { kind: "user", text: "again" }];
    expect(applyEvent(items, wrote("x"))).toBe(items);
    const now = play(items, [[2, { ...start, id: "c2" }]]);
    expect(applyEvent(now, wrote("x", "c3"))).toBe(now);
  });

  it("keeps only the newest part of a long stream", () => {
    const items = play([{ kind: "user", text: "build" }], [[1, start], [2, wrote("a".repeat(LIVE_MAX))], [3, wrote("end")]]);
    const live = (step(items) as { live: string }).live;
    expect(live).toHaveLength(LIVE_MAX);
    expect(live.endsWith("aend")).toBe(true);
  });

  it("shows a progress line as it last was, and the newest line under a folded tree", () => {
    expect(shownLive("get\n10%\r50%\r")).toBe("get\n50%");
    const running = tool("run_terminal_command", "in_progress", { live: "get\n10%\r50%" });
    expect(tracePreview([running])).toBe("50%");
    expect(tracePreview([tool("run_terminal_command", "in_progress")])).toBe("Running run_terminal_command…");
  });
});

describe("grouped commentary helpers", () => {
  it("formats exact minutes, live Working labels, Worked summaries, and commentary previews", async () => {
    const { failedToolCount, nodeChannel, traceLiveLabel, traceNodes } = await import("./trace");
    expect(seconds(540_000)).toBe("9m 0s");
    expect(seconds(65_000)).toBe("1m 5s");

    const fourteen = Array.from({ length: 14 }, (_, i) => tool(`t${i}`, i === 13 ? "running" : "done"));
    expect(traceLiveLabel(fourteen)).toBe("Working · 14 tools");
    expect(traceLiveLabel([tool("only", "running")])).toBe("Working · 1 tool");

    const commentary = { kind: "commentary" as const, itemIndex: 1, msgId: "m1", text: "Scanning **files** now." };
    const entries = [
      commentary,
      tool("t1", "failed", { startedAt: 1_000, endedAt: 541_000 }),
      tool("t2", "failed"),
      tool("t3", "completed"),
    ];
    expect(traceLabel(entries)).toBe("Worked for 9m · 3 tools");
    expect(traceLabel([commentary, tool("t1", "completed")])).toBe("Worked · 1 tool");
    expect(tracePreview([tool("t1", "completed"), commentary])).toBe("Scanning files now.");
    const nodes = traceNodes(entries);
    expect(nodeChannel(nodes[0])).toBe("commentary");
    expect(failedToolCount(nodes)).toBe(2);
  });

  it("excludes expected baseline test-runner exits from failedToolCount while keeping real failures", async () => {
    const { failedToolCount, isExpectedTestExit, traceNodes } = await import("./trace");
    const makeTool = (id: string, over: Partial<ToolItem> = {}): ToolItem => ({
      kind: "tool",
      id,
      title: id,
      status: "failed",
      detail: "",
      ...over,
    });
    const baselineCargo = makeTool("b1", {
      title: "run_terminal_command",
      args: JSON.stringify({ command: "cargo test" }),
      detail: "exit 101\ntest result: FAILED. 3 passed; 1 failed; 0 ignored",
    });
    const baselineCustom = makeTool("b2", {
      title: "shell",
      detail: "exit 1\n=== FAILURES ===\nAssertionError: 1 != 2\n1 failed, 2 passed",
    });
    const missingBin = makeTool("f1", {
      title: "run_terminal_command",
      args: JSON.stringify({ command: "pytest" }),
      detail: "exit 127\nbash: pytest: command not found",
    });
    const bareExit = makeTool("f2", {
      title: "bash",
      detail: "exit 1",
    });
    const grepErr = makeTool("f3", {
      title: "grep",
      detail: "test result: FAILED",
    });
    expect(isExpectedTestExit(baselineCargo)).toBe(true);
    expect(isExpectedTestExit(baselineCustom)).toBe(true);
    expect(isExpectedTestExit(missingBin)).toBe(false);
    expect(isExpectedTestExit(bareExit)).toBe(false);
    expect(isExpectedTestExit(grepErr)).toBe(false);
    expect(failedToolCount(traceNodes([baselineCargo, baselineCustom]))).toBe(0);
    expect(failedToolCount(traceNodes([baselineCargo, missingBin, bareExit, grepErr]))).toBe(3);
  });
});
