import { describe, expect, it } from "vitest";
import { chipDraft } from "./chipDraft";

const MORE = ". Investigate with your tools for real evidence. Root cause, fix, verify.";

describe("chipDraft", () => {
  it("replaces the draft with a chip built from it", () => {
    expect(chipDraft("fix my wifi", { id: "pred-draft-fix", value: `fix my wifi${MORE}` })).toBe(`fix my wifi${MORE}`);
    expect(chipDraft("  plan a trip ", { id: "pred-expand-draft", value: "plan a trip. Be concrete." })).toBe(
      "plan a trip. Be concrete.",
    );
    expect(chipDraft("summ", { id: "pred-prefix-summar", value: "Summarize this thread." })).toBe(
      "Summarize this thread.",
    );
  });

  it("keeps what was typed after the chip was built", () => {
    expect(chipDraft("fix my wifi now", { id: "pred-draft-fix", value: `fix my wifi${MORE}` })).toBe(
      `fix my wifi now${MORE}`,
    );
    expect(chipDraft("fix a. then b", { id: "pred-draft-fix", value: `fix a. then${MORE}` })).toBe(
      `fix a. then b${MORE}`,
    );
  });

  it("adds any other chip after the draft", () => {
    expect(chipDraft("half typed", { id: "pred-1", value: "Explain the error." })).toBe(
      "half typed Explain the error.",
    );
    expect(chipDraft("", { id: "reply-0", value: "Add a test." })).toBe("Add a test.");
  });
});
