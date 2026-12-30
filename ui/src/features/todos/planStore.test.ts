import { beforeEach, describe, expect, it } from "vitest";
import type { Mission, PlanMeta, TodoWire } from "../../api";
import {
  beginPlanPoll,
  dedupeTodos,
  dismissPlan,
  getPlanSnapshot,
  mergeMissionWithPlan,
  publishLiveTodos,
  publishManualToggle,
  publishPolledTodos,
  resetPlanStore,
} from "./planStore";

function meta(over: Partial<PlanMeta> = {}): PlanMeta {
  return {
    planId: "plan-1",
    conversationId: "c1",
    runId: "run-1",
    activeRunId: "run-1",
    origin: "user",
    state: "active",
    createdMs: 1000,
    updatedMs: 1000,
    revision: 1,
    ...over,
  };
}

function step(id: string, content: string, status: string): TodoWire {
  return { id, content, status };
}

function mission(over: Partial<Mission> = {}): Mission {
  return {
    conversationId: "c1",
    title: "Local coding card",
    status: "active",
    done: 0,
    total: 4,
    canAccept: false,
    accepted: false,
    steps: [
      { id: "1", text: "Find card", status: "planned" },
      { id: "2", text: "Read card", status: "planned" },
      { id: "3", text: "Implement task", status: "planned" },
      { id: "4", text: "Update card", status: "planned" },
    ],
    ...over,
  };
}

describe("planStore", () => {
  beforeEach(() => {
    resetPlanStore();
  });

  it("deduplicates rows by id keeping latest status in place", () => {
    const out = dedupeTodos([
      step("1", "Find card", "pending"),
      step("2", "Read card", "pending"),
      step("1", "Find card", "completed"),
    ]);
    expect(out).toEqual([
      step("1", "Find card", "completed"),
      step("2", "Read card", "pending"),
    ]);
  });

  it("publishes live updates and rejects stale polls", () => {
    const pollToken = beginPlanPoll("c1");
    publishLiveTodos(
      "c1",
      [
        step("1", "Find card", "completed"),
        step("2", "Read card", "completed"),
        step("3", "Implement task", "in_progress"),
        step("4", "Update card", "pending"),
      ],
      meta({ revision: 2 }),
    );
    // Stale poll that started before the live event must be dropped.
    publishPolledTodos(
      "c1",
      [step("1", "Find card", "pending"), step("2", "Read card", "pending")],
      pollToken,
      meta({ revision: 1 }),
    );
    const snap = getPlanSnapshot("c1");
    expect(snap?.todos).toHaveLength(4);
    expect(snap?.todos[0].status).toBe("completed");
    expect(snap?.revision).toBe(2);

    const merged = mergeMissionWithPlan(mission(), snap, "c1");
    expect(merged?.done).toBe(2);
    expect(merged?.total).toBe(4);
    expect(merged?.steps[0].status).toBe("unverified");
    expect(merged?.steps[2].status).toBe("attempted");
    expect(merged?.steps[3].status).toBe("planned");
  });

  it("isolates plans across conversations and ignores non-user origins", () => {
    publishLiveTodos("c1", [step("1", "Chat 1 task", "in_progress")], meta({ conversationId: "c1", origin: "user" }));
    publishLiveTodos("c2", [step("1", "Background task", "pending")], meta({ conversationId: "c2", planId: "bg-1", origin: "nyx" }));
    expect(getPlanSnapshot("c1")?.todos[0].content).toBe("Chat 1 task");
    expect(getPlanSnapshot("c2")).toBeNull();
    expect(mergeMissionWithPlan(mission({ conversationId: "c2" }), getPlanSnapshot("c1"), "c2")?.total).toBe(4);
  });

  it("hides Objectives when a completed plan is dismissed and ignores late events for that planId", () => {
    const done = [
      step("1", "Step 1", "completed"),
      step("2", "Step 2", "completed"),
    ];
    publishLiveTodos("c1", done, meta({ planId: "p-done", revision: 3 }));
    expect(mergeMissionWithPlan(mission(), getPlanSnapshot("c1"), "c1")?.done).toBe(2);

    dismissPlan("c1", "p-done");
    expect(getPlanSnapshot("c1")?.dismissed).toBe(true);
    expect(mergeMissionWithPlan(mission(), getPlanSnapshot("c1"), "c1")).toBeNull();

    // Late event for the dismissed plan must not revive it.
    publishLiveTodos("c1", done, meta({ planId: "p-done", revision: 4 }));
    expect(getPlanSnapshot("c1")?.dismissed).toBe(true);
    expect(mergeMissionWithPlan(mission(), getPlanSnapshot("c1"), "c1")).toBeNull();

    // A genuinely new plan replaces it.
    publishLiveTodos("c1", [step("n1", "New work", "in_progress")], meta({ planId: "p-new", revision: 1 }));
    expect(getPlanSnapshot("c1")?.dismissed).toBe(false);
    expect(mergeMissionWithPlan(mission(), getPlanSnapshot("c1"), "c1")?.steps[0].text).toBe("New work");
  });

  it("updates synchronously on manual checkbox toggle", () => {
    publishLiveTodos("c1", [step("1", "Step 1", "pending"), step("2", "Step 2", "pending")], meta({ revision: 1 }));
    publishManualToggle("c1", [step("1", "Step 1", "completed"), step("2", "Step 2", "pending")]);
    const snap = getPlanSnapshot("c1");
    expect(snap?.revision).toBe(2);
    expect(mergeMissionWithPlan(mission(), snap, "c1")?.done).toBe(1);
  });
});
