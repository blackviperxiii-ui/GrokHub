import { describe, expect, it } from "vitest";
import { parseCodeReview } from "./codeReview";

const unwrap = {
  severity: "high",
  title: "unwrap on input",
  body: "parse unwraps the reply.",
  file: "src/a.rs",
  line_start: 12,
  line_end: 14,
  confidence: 0.9,
  recommendation: "Return an error.",
  next_steps: [],
};

const unwrapFinding = {
  severity: "high",
  title: "unwrap on input",
  body: "parse unwraps the reply.",
  file: "src/a.rs",
  lineStart: 12,
  lineEnd: 14,
  confidence: 0.9,
  recommendation: "Return an error.",
  nextSteps: [],
};

describe("parseCodeReview", () => {
  it("keeps a finding with a null line as a file-level note", () => {
    const general = {
      ...unwrap,
      severity: "info",
      title: "No tests added",
      file: "",
      line_start: null,
      line_end: null,
    };
    const reply = JSON.stringify({ verdict: "needs-attention", summary: "s", findings: [unwrap, general] });
    expect(parseCodeReview(reply)).toEqual({
      kind: "structured",
      review: {
        verdict: "needs-attention",
        summary: "s",
        findings: [
          unwrapFinding,
          {
            ...unwrapFinding,
            severity: "info",
            title: "No tests added",
            file: "",
            lineStart: undefined,
            lineEnd: undefined,
          },
        ],
      },
    });
  });

  it("reads line numbers sent as strings", () => {
    const reply = JSON.stringify({
      verdict: "approve",
      summary: "s",
      findings: [{ ...unwrap, line_start: "12", line_end: "14" }],
    });
    expect(parseCodeReview(reply)).toEqual({
      kind: "structured",
      review: { verdict: "approve", summary: "s", findings: [unwrapFinding] },
    });
  });

  it("finds the JSON between prose that has braces of its own", () => {
    const reply =
      "Here is the review of {this change}:\n```json\n" +
      JSON.stringify({ verdict: "approve", summary: "s", findings: [unwrap] }) +
      "\n```\nI can also check the `{config}` block if you like.";
    expect(parseCodeReview(reply)).toEqual({
      kind: "structured",
      review: { verdict: "approve", summary: "s", findings: [unwrapFinding] },
    });
  });
});
