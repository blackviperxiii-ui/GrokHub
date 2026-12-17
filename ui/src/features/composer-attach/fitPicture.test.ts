import { describe, expect, it } from "vitest";
import { PICTURE_EDGE, fitEdge, fitPicture } from "./fitPicture";

describe("fitEdge", () => {
  it("draws a big picture with its long edge at the cap, keeping its shape", () => {
    expect(PICTURE_EDGE).toBe(2048);
    expect(fitEdge(4096, 1024)).toEqual({ width: 2048, height: 512 });
    expect(fitEdge(3000, 4000)).toEqual({ width: 1536, height: 2048 });
    expect(fitEdge(10000, 3)).toEqual({ width: 2048, height: 1 });
  });

  it("leaves a picture that already fits", () => {
    expect(fitEdge(2048, 2048)).toEqual({ width: 2048, height: 2048 });
    expect(fitEdge(640, 480)).toEqual({ width: 640, height: 480 });
  });
});

describe("fitPicture", () => {
  it("hands back a file that isn't a picture as it is", async () => {
    const notes = new File(["hi"], "notes.md", { type: "text/markdown" });
    expect(await fitPicture(notes, 10)).toEqual({ name: "notes.md", blob: notes });
  });
});
