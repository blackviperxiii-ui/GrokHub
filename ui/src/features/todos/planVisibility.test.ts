import { describe, expect, it } from "vitest";
import type { PlanMeta, TodoWire } from "../../api";
import { planDoneLabel, planStoppedLabel, shouldShowPlanInChat } from "./planVisibility";

const BASE: PlanMeta = {
  planId: "plan-1",
  conversationId: "chat-a",
  runId: "run-1",
  activeRunId: "run-1",
  origin: "user",
  trigger: "composer",
  state: "active",
  createdMs: 1,
  updatedMs: 1,
  revision: 1,
};

const TODOS: TodoWire[] = [
  { id: "a", content: "One", status: "completed" },
  { id: "b", content: "Two", status: "pending" },
];

describe("planVisibility", () => {
  it("shows only user-origin plans in the owning conversation", () => {
    expect(
      shouldShowPlanInChat({
        plan: BASE,
        conversationId: "chat-a",
        viewingConversationId: "chat-a",
      }),
    ).toBe(true);
    expect(
      shouldShowPlanInChat({
        plan: { ...BASE, origin: "nyx" },
        conversationId: "chat-a",
        viewingConversationId: "chat-a",
      }),
    ).toBe(false);
    expect(
      shouldShowPlanInChat({
        plan: { ...BASE, conversationId: "other" },
        conversationId: "chat-a",
        viewingConversationId: "chat-a",
      }),
    ).toBe(false);
    expect(shouldShowPlanInChat({ plan: undefined, conversationId: "chat-a", viewingConversationId: "chat-a" })).toBe(
      false,
    );
  });

  it("labels done and stopped summaries with counts", () => {
    expect(planDoneLabel(TODOS)).toBe("✓ Plan done · 1/2");
    // Plain plans hide cancelled rows in the summary; keep one open + one done.
    const stopped = [
      { ...TODOS[0], status: "completed" },
      { ...TODOS[1], status: "pending" },
    ];
    expect(planStoppedLabel(stopped)).toBe("Plan stopped · 1/2");
  });
});