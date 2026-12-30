import { describe, expect, it } from "vitest";
import FIXTURE from "./fixtures/reported_tuneup_monologue.txt?raw";
import { classifyVisibleReply, visibleReplyText, type StepMeta } from "./visibleReply";

const BANNED = [
  "This turn's required elements",
  "Now the reply per the turn's style",
  "Count: ~60 words",
  "Sentence 1:",
  "the chip instruction says",
  "Let me call report_findings",
] as const;

function assertNoBanned(answer: string) {
  for (const banned of BANNED) {
    expect(answer.includes(banned), `answer contains ${banned}: ${answer.slice(0, 120)}`).toBe(false);
  }
}

function metaPretool(): StepMeta {
  return {
    turnId: "t1",
    stepId: "s1",
    role: "PreTool",
    offeredTools: ["report_findings"],
  };
}

describe("visibleReply fixture", () => {
  it("A: whole fixture is leaked with empty visible answer", () => {
    const parts = classifyVisibleReply(FIXTURE, metaPretool());
    expect(parts.leaked).toBe(true);
    expect(parts.answer.trim()).toBe("");
    assertNoBanned(parts.answer);
    expect(
      parts.thought.includes("This turn's required elements") ||
        parts.thought.includes("Let me call report_findings"),
    ).toBe(true);
  });

  it("B: split chunks still hide banned phrases from the answer", () => {
    const mid = Math.floor(FIXTURE.length / 2);
    const parts = classifyVisibleReply(FIXTURE.slice(0, mid) + FIXTURE.slice(mid), metaPretool());
    expect(parts.leaked).toBe(true);
    assertNoBanned(parts.answer);
  });

  it("preserves fenced code and requested drafts", () => {
    const code = "Use this:\n```\n<think>not thinking</think>\nDraft: example\n```\nDone.";
    const parts = classifyVisibleReply(code);
    expect(parts.answer).toContain("<think>not thinking</think>");
    expect(parts.answer).toContain("Draft: example");

    const draft = "Draft:\nDear team,\nPlease review.\nCount: ~60 words.";
    const kept = classifyVisibleReply(draft, { requestedWriting: true });
    expect(kept.answer).toContain("Dear team");
    expect(kept.leaked).toBe(false);
  });

  it("visibleReplyText is idempotent on the fixture", () => {
    const once = visibleReplyText(FIXTURE);
    expect(visibleReplyText(once)).toBe(once);
    assertNoBanned(once);
  });
});
