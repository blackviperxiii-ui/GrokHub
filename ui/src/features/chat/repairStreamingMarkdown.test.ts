import { describe, expect, it } from "vitest";
import { repairStreamingMarkdown } from "./repairStreamingMarkdown";

describe("repairStreamingMarkdown", () => {
  it("closes half-streamed bold", () => {
    expect(repairStreamingMarkdown("**bold")).toBe("**bold**");
  });

  it("closes half-streamed italic underscore", () => {
    expect(repairStreamingMarkdown("_it")).toBe("_it_");
  });

  it("repairs a half-streamed link to the visible label", () => {
    expect(repairStreamingMarkdown("[text](htt")).toBe("text");
  });

  it("closes half-streamed inline code", () => {
    expect(repairStreamingMarkdown("`code")).toBe("`code`");
  });

  it("leaves complete markdown unchanged", () => {
    const complete = "See **bold**, _it_, [text](https://x.ai/docs), and `code`.";
    expect(repairStreamingMarkdown(complete)).toBe(complete);
  });

  it("returns empty input unchanged", () => {
    expect(repairStreamingMarkdown("")).toBe("");
  });
});
