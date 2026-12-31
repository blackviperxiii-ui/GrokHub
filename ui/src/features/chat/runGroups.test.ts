import { describe, expect, it } from "vitest";
import type { Item } from "../../Chat";
import type { ActivityDensity } from "../activity-density/density";
import { traceLabel, traceLiveLabel, type Fold } from "../trace-tree/trace";
import { projectRunRows } from "./runGroups";

function toolItem(id: string, title = "read_file", status = "done", over: Partial<Extract<Item, { kind: "tool" }>> = {}): Item {
  return { kind: "tool", id, title, status, detail: "", ...over };
}

function project(
  items: Item[],
  opts: {
    running?: boolean;
    density?: ActivityDensity;
    showThinking?: boolean;
    hidden?: ReadonlySet<number>;
    rowMsgIds?: (string | undefined)[];
    segmentFolds?: Readonly<Record<string, Fold>>;
  } = {},
) {
  return projectRunRows({
    items,
    rowMsgIds: opts.rowMsgIds ?? items.map((_, i) => `m-${i}`),
    hidden: opts.hidden ?? new Set(),
    showThinking: opts.showThinking ?? true,
    running: opts.running ?? false,
    density: opts.density ?? "all",
    segmentFolds: opts.segmentFolds,
  });
}

function buildSixUpdateFortyFourToolRun(running: boolean): Item[] {
  const items: Item[] = [{ kind: "user", text: "refactor module", at: 1_000 }];
  let toolNum = 0;
  const counts = [8, 7, 8, 7, 7, 7]; // 44 tools total
  for (let u = 0; u < 6; u++) {
    items.push({
      kind: "assistant",
      text: `Progress update ${u + 1}`,
      streaming: false,
    });
    for (let k = 0; k < counts[u]; k++) {
      toolNum += 1;
      const isLast = u === 5 && k === counts[u] - 1;
      items.push(
        toolItem(`t-${toolNum}`, `tool_${toolNum}`, isLast && running ? "running" : "completed", {
          startedAt: 1_000 + toolNum * 1_000,
          endedAt: running && isLast ? undefined : 542_000,
        }),
      );
    }
  }
  if (!running) {
    items.push({ kind: "assistant", text: "All 44 steps finished.", streaming: false });
  }
  return items;
}

describe("projectRunRows", () => {
  it("folds a 6-update, 44-tool live run into one live trace row", () => {
    const items = buildSixUpdateFortyFourToolRun(true);
    const snapshot = JSON.stringify(items);
    const res = project(items, { running: true });
    expect(JSON.stringify(items)).toBe(snapshot);
    expect(res.rows.map((r) => r.type)).toEqual(["single", "trace"]);
    const trace = res.rows[1];
    expect(trace.type).toBe("trace");
    if (trace.type !== "trace") return;
    expect(trace.grouped).toBe(true);
    expect(trace.live).toBe(true);
    expect(trace.active).toBe(true);
    expect(traceLiveLabel(trace.items)).toBe("Working · 44 tools");
    expect(trace.items.filter((e) => e.kind === "commentary")).toHaveLength(6);
  });

  it("folds a reloaded 6-update, 44-tool finished run into one Worked summary plus final reply", () => {
    const items = buildSixUpdateFortyFourToolRun(false);
    const res = project(items, { running: false });
    expect(res.rows.map((r) => r.type)).toEqual(["single", "trace", "single"]);
    const trace = res.rows[1];
    const reply = res.rows[2];
    expect(trace.type).toBe("trace");
    expect(reply.type).toBe("single");
    if (trace.type !== "trace" || reply.type !== "single") return;
    expect(trace.grouped).toBe(true);
    expect(trace.live).toBe(false);
    expect(traceLabel(trace.items)).toBe("Worked for 9m · 44 tools");
    expect(reply.item).toMatchObject({ kind: "assistant", text: "All 44 steps finished." });
    // Commentary msgId maps to the trace row and its segmentKey for jump auto-expand.
    expect(res.msgIdToRow.get("m-1")).toBe(1);
    expect(res.msgIdToSegmentKey.get("m-1")).toBe(trace.segmentKey);
  });

  it("surfaces the latest commentary as the closing reply if a run ends right after a tool", () => {
    const items: Item[] = [
      { kind: "user", text: "check" },
      { kind: "assistant", text: "First note", streaming: false },
      toolItem("t1", "read_file", "done"),
      { kind: "assistant", text: "Partial closing note", streaming: false },
      toolItem("t2", "grep_files", "done"),
    ];
    const res = project(items, { running: false });
    expect(res.rows.map((r) => r.type)).toEqual(["single", "trace", "single"]);
    const trace = res.rows[1];
    const reply = res.rows[2];
    if (trace.type !== "trace" || reply.type !== "single") return;
    expect(trace.items.filter((e) => e.kind === "commentary").map((e) => e.text)).toEqual(["First note"]);
    expect(reply.item).toMatchObject({ kind: "assistant", text: "Partial closing note" });
  });

  it("keeps terminal halt/interrupted, elicit cards, and pictures outside in chronological order", () => {
    const items: Item[] = [
      { kind: "user", text: "go" },
      { kind: "assistant", text: "Checking", streaming: false },
      toolItem("t1", "read_file", "done"),
      {
        kind: "elicit",
        id: "q1",
        server: "app",
        message: "Which?",
        mode: "form",
        url: "",
        fieldName: null,
        fieldTitle: "",
        secret: false,
        answer: null,
      },
      toolItem("t2", "edit_file", "done"),
      { kind: "assistant", text: "Here is the picture", picture: "/home/user/pic.png", streaming: false },
      toolItem("t3", "verify", "done"),
      { kind: "halted" },
    ];
    const res = project(items, { running: false });
    expect(res.rows.map((r) => r.type)).toEqual([
      "single", // user
      "trace", // Checking + t1
      "single", // elicit
      "trace", // t2
      "single", // picture assistant
      "trace", // t3
      "single", // halted
    ]);
  });

  it("splits segments at steer messages without resetting turn identity", () => {
    const items: Item[] = [
      { kind: "user", text: "start" },
      toolItem("t1", "read_file", "done"),
      { kind: "user", text: "steer here", steered: true },
      toolItem("t2", "grep_files", "done"),
      { kind: "assistant", text: "Done.", streaming: false },
    ];
    const res = project(items, { running: false });
    expect(res.rows.map((r) => r.type)).toEqual(["single", "trace", "single", "trace", "single"]);
    const firstTrace = res.rows[1];
    const secondTrace = res.rows[3];
    if (firstTrace.type !== "trace" || secondTrace.type !== "trace") return;
    expect(firstTrace.segmentKey).toBe("turn-1-seg-0");
    expect(secondTrace.segmentKey).toBe("turn-1-seg-2");
    expect(firstTrace.segmentKey).not.toBe(secondTrace.segmentKey);
  });

  it("keeps consecutive final assistant bubbles separate instead of merging them", () => {
    const items: Item[] = [
      { kind: "user", text: "pick a paint colour" },
      { kind: "tools", text: "read_file, web_search" },
      { kind: "assistant", text: "Try blue.", streaming: false },
      { kind: "assistant", text: "White.", streaming: false },
    ];
    const res = project(items, { running: false });
    expect(res.rows.map((r) => r.type)).toEqual(["single", "trace", "single", "single"]);
    expect(res.rows[2].type === "single" && res.rows[2].item).toMatchObject({ text: "Try blue." });
    expect(res.rows[3].type === "single" && res.rows[3].item).toMatchObject({ text: "White." });
  });

  it("preserves visible commentary in hide-successful when all tools were hidden", () => {
    const items: Item[] = [
      { kind: "user", text: "check" },
      { kind: "assistant", text: "Intermediate note", streaming: false },
      toolItem("t1", "read_file", "completed"),
      { kind: "assistant", text: "Final reply", streaming: false },
    ];
    // Hidden set simulates hide-successful hiding the completed tool row (index 2).
    const res = project(items, { density: "hide-successful", hidden: new Set([2]) });
    expect(res.rows.map((r) => r.type)).toEqual(["single", "single", "single"]);
    expect(res.rows[1].type === "single" && res.rows[1].item).toMatchObject({ text: "Intermediate note" });
    expect(res.rows[2].type === "single" && res.rows[2].item).toMatchObject({ text: "Final reply" });
  });

  it("passes through hide-all and zen modes without creating empty trace wrappers", () => {
    const items: Item[] = [
      { kind: "user", text: "check" },
      toolItem("t1", "read_file", "completed"),
      { kind: "assistant", text: "Final reply", streaming: false },
    ];
    for (const density of ["hide-all", "zen"] as const) {
      const res = project(items, { density, hidden: new Set([1]) });
      expect(res.rows.map((r) => r.type)).toEqual(["single", "single"]);
    }
  });

  it("defers and deduplicates modelLine until the turn settles", () => {
    const items: Item[] = [
      { kind: "user", text: "go" },
      { kind: "modelLine", text: "model-a" },
      toolItem("t1", "read_file", "done"),
      { kind: "modelLine", text: "model-b" },
      { kind: "assistant", text: "Answer", streaming: false },
    ];
    const live = project(items, { running: true });
    expect(live.rows.some((r) => r.type === "single" && r.item.kind === "modelLine")).toBe(false);

    const done = project(items, { running: false });
    const modelRows = done.rows.filter((r) => r.type === "single" && r.item.kind === "modelLine");
    expect(modelRows).toHaveLength(1);
    expect(modelRows[0].type === "single" && modelRows[0].item).toMatchObject({ kind: "modelLine", text: "model-b" });
  });

  it("handles 120 tools cleanly and preserves manual segment fold choices", () => {
    const items: Item[] = [{ kind: "user", text: "big job" }];
    for (let i = 1; i <= 120; i++) items.push(toolItem(`t-${i}`, `tool_${i}`, "done"));
    items.push({ kind: "assistant", text: "Done.", streaming: false });
    const res = project(items, { segmentFolds: { "turn-1-seg-0": "expanded" } });
    const trace = res.rows[1];
    expect(trace.type).toBe("trace");
    if (trace.type !== "trace") return;
    expect(trace.fold).toBe("expanded");
    expect(trace.items).toHaveLength(120);
    expect(traceLabel(trace.items)).toBe("Used 120 tools");
  });

  it("keeps a user-requested draft through the runGroups filter pass", () => {
    const draft =
      "Draft:\nDear team,\nPlease review the outage notes.\nCount: ~60 words.\nFinal reply:\nThanks,\nNyx";
    const items: Item[] = [
      { kind: "user", text: "Draft an email to the team about the outage." },
      { kind: "assistant", text: draft, streaming: false },
    ];
    const res = project(items, { running: false });
    const assistant = res.rows.find((r) => r.type === "single" && r.item.kind === "assistant");
    expect(assistant?.type).toBe("single");
    if (assistant?.type !== "single" || assistant.item.kind !== "assistant") return;
    expect(assistant.item.text).toContain("Dear team");
    expect(assistant.item.text).toContain("Count: ~60 words");
  });
});
