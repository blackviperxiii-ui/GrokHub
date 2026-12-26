import { describe, expect, it } from "vitest";
import type { QueueTask } from "../../api";
import {
  emptyRun,
  noteChatEvent,
  noteHelpers,
  phaseLabel,
  runFooter,
  runTokens,
  startRun,
} from "./runPhase";

const helper = (id: string, live: boolean, status: QueueTask["status"], tokens: number): QueueTask => ({
  id,
  title: id,
  status,
  live,
  model: "grok-4",
  progress: { steps: 1, lastStep: "read", tokens, seconds: 4 },
});

describe("run phase", () => {
  it("stays hidden when the turn starts no helper", () => {
    const note = startRun(emptyRun(), [], 1_000);
    const planned = noteChatEvent(note, { kind: "plan", text: "look" }, 1_100);
    expect(phaseLabel(planned, [])).toBeNull();
    const done = noteChatEvent(planned, { kind: "done", stop: "end_turn" }, 2_000);
    expect(phaseLabel(done, [])).toBeNull();
    expect(runFooter(done, [], 2_000)).toBeNull();
  });

  it("moves Planning, N working, Writing, then Done", () => {
    let note = startRun(emptyRun(), [], 0);
    note = noteChatEvent(note, { kind: "plan", text: "split" }, 10);
    const pending = [helper("a", true, "running", 0), helper("b", true, "running", 0), helper("c", true, "running", 0)];
    expect(phaseLabel(note, pending)).toBe("3 working");
    const finished = pending.map((task) => ({ ...task, live: false, status: "done" as const }));
    note = noteChatEvent(note, { kind: "text", text: "Here is the answer." }, 20);
    expect(phaseLabel(note, finished)).toBe("Writing");
    note = noteChatEvent(note, { kind: "done", stop: "end_turn" }, 4_000);
    expect(phaseLabel(note, finished)).toBe("Done");
  });

  it("shows Planning after the plan and before helpers are working", () => {
    let note = startRun(emptyRun(), [], 0);
    note = noteChatEvent(note, { kind: "plan", text: "split" }, 10);
    expect(phaseLabel(note, [helper("a", false, "done", 10)])).toBe("Planning");
    expect(phaseLabel(note, [])).toBeNull();
  });

  it("reads Stopped, and a failed helper instead of Done", () => {
    let note = startRun(emptyRun(), [], 0);
    note = noteChatEvent(note, { kind: "done", stop: "cancelled" }, 1_000);
    expect(phaseLabel(note, [helper("a", false, "stopped", 4)])).toBe("Stopped");
    note = startRun(emptyRun(), [], 0);
    note = noteChatEvent(note, { kind: "done", stop: "end_turn" }, 1_000);
    expect(phaseLabel(note, [helper("a", false, "failed", 4)])).toBe("Failed");
  });

  it("shows time, sources and tokens when the helper run ends", () => {
    let note = startRun(
      { ...emptyRun(), usageNow: 100 },
      [],
      0,
    );
    note = noteChatEvent(
      note,
      { kind: "text", text: "Answer.\n\nSources:\n- https://a.example/one\n- https://b.example/two" },
      10,
    );
    note = noteChatEvent(note, { kind: "usage", inputTokens: 40, outputTokens: 10, totalTokens: 150 }, 20);
    const helpers = [helper("a", false, "done", 20), helper("b", false, "done", 30)];
    note = noteHelpers(note, helpers);
    note = noteChatEvent(note, { kind: "usage", inputTokens: 40, outputTokens: 10, totalTokens: 150 }, 30);
    note = noteChatEvent(note, { kind: "done", stop: "end_turn" }, 5_000);
    expect(runFooter(note, helpers, 5_000)).toEqual({ time: "5s", sources: 2, tokens: 50 });
  });

  it("adds helper tokens when usage never folded them in, and hides unknown usage", () => {
    let note = startRun(emptyRun(), [], 0);
    const helpers = [helper("a", false, "done", 40)];
    note = noteChatEvent(note, { kind: "done", stop: "end_turn" }, 1_000);
    expect(runTokens(note, helpers)).toBe(40);
    expect(runTokens(note, [helper("a", false, "done", 0)])).toBeNull();
    expect(runFooter(note, helpers, 1_000)?.sources).toBeNull();
  });

  it("keeps an earlier helper off this turn", () => {
    const note = startRun(emptyRun(), ["old"], 0);
    expect(phaseLabel(note, [helper("old", false, "done", 9)])).toBeNull();
  });
});
