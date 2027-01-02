import { describe, expect, it } from "vitest";
import cases from "../../../../crates/nyx-core/testdata/visible_reply/reply_filters.json";
import FIXTURE from "./fixtures/reported_tuneup_monologue.txt?raw";
import {
  classifyVisibleReply,
  userRequestedWriting,
  visibleReplyText,
  type StepMeta,
} from "./visibleReply";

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

  it("strips turn labels and drops unclosed chips like Rust", () => {
    const labeled = "TURN_THOUGHT:\nplanning the reply\nTURN_SAY:\nDisk checks look fine.";
    const labeledParts = classifyVisibleReply(labeled);
    expect(labeledParts.answer).toContain("Disk checks look fine");
    expect(labeledParts.answer.includes("planning the reply")).toBe(false);

    const thoughtOnly = classifyVisibleReply("TURN_THOUGHT:\nonly thinking here");
    expect(thoughtOnly.answer.trim()).toBe("");

    // Closed chips with real payload stay for chip_trailer (Rust keeps them too).
    const closed = 'Hello <chips>[{"name":"x"}]</chips> world';
    expect(visibleReplyText(closed)).toContain("<chips>");

    const open = classifyVisibleReply("Hello.\n<chips>\nstatus unfinished");
    expect(open.answer.trimEnd()).toBe("Hello.");
    expect(open.answer.includes("<chips>")).toBe(false);
  });

  it("userRequestedWriting detects multi-signal drafting asks", () => {
    expect(userRequestedWriting("Please draft an email to the team")).toBe(true);
    expect(userRequestedWriting("What is the disk usage?")).toBe(false);
  });

  it("keeps a normal Final reply when tools were only offered", () => {
    const parts = classifyVisibleReply("Disk is fine.", {
      role: "Final",
      offeredTools: ["bash"],
    });
    expect(parts.answer).toBe("Disk is fine.");
    expect(parts.leaked).toBe(false);
  });

  it("keeps requested drafts across a second filter pass", () => {
    const draft =
      "Draft:\nDear team,\nPlease review the outage notes.\nCount: ~60 words.\nFinal reply:\nThanks,\nNyx";
    const once = visibleReplyText(draft, { requestedWriting: true });
    expect(once).toContain("Dear team");
    expect(visibleReplyText(once, { requestedWriting: true })).toContain("Dear team");
    expect(visibleReplyText(once, { requestedWriting: false }).includes("Dear team")).toBe(false);
  });

  // crates/nyx-core/src/visible_reply.rs runs the same cases.
  it.each(cases.leaks)("shared case: $input", ({ input, tools, leaked }) => {
    const parts = classifyVisibleReply(input, { offeredTools: tools });
    expect(parts.leaked).toBe(leaked);
    expect(parts.answer).toBe(leaked ? "" : input);
  });

  it("preserves whitespace-only stream chunks", () => {
    expect(visibleReplyText("\n")).toBe("\n");
    expect(visibleReplyText("   ")).toBe("   ");
    expect(visibleReplyText("")).toBe("");
  });

  it("preserves stream boundary spaces and parameters in code", () => {
    expect(visibleReplyText("Let me ")).toBe("Let me ");
    expect(`${visibleReplyText("Let me ")}${visibleReplyText("check.")}`).toBe("Let me check.");
    const coded = classifyVisibleReply("Example:\n```\n<parameter>name</parameter>\n```\nDone.");
    expect(coded.answer).toContain("<parameter>name</parameter>");
  });
});
