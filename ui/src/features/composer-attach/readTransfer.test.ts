import { describe, expect, it } from "vitest";
import { dataUrlFile, dragMayHoldPicture, readTransfer } from "./readTransfer";

const png = () => new File([new Uint8Array([0x89, 0x50, 0x4e, 0x47])], "shot.png", { type: "image/png" });

async function bytes(file: File): Promise<number[]> {
  return Array.from(new Uint8Array(await file.arrayBuffer()));
}

describe("readTransfer", () => {
  it("takes a picture from files and keeps no text", () => {
    const shot = png();
    expect(readTransfer({ files: [shot], types: ["Files"] })).toEqual({
      files: [shot],
      unreadable: false,
      held: true,
      keepText: false,
    });
  });

  it("takes a picture that is only in items", () => {
    const shot = png();
    const got = readTransfer({ files: [], items: [{ kind: "file", getAsFile: () => shot }], types: ["Files"] });
    expect(got.files).toEqual([shot]);
    expect(got.unreadable).toBe(false);
  });

  it("takes every inline picture from html, in order", async () => {
    const html =
      '<p>chart</p><img src="data:image/png;base64,iVBORw=="><img alt=x src=\'data:image/jpeg;base64,/9j/\'>';
    const got = readTransfer({
      files: [],
      types: ["text/html", "text/plain"],
      getData: (t) => (t === "text/html" ? html : "chart"),
    });
    expect(got.files.map((f) => [f.name, f.type])).toEqual([
      ["pasted.png", "image/png"],
      ["pasted-2.jpg", "image/jpeg"],
    ]);
    expect(await bytes(got.files[0])).toEqual([0x89, 0x50, 0x4e, 0x47]);
    expect(await bytes(got.files[1])).toEqual([0xff, 0xd8, 0xff]);
    expect(got.keepText).toBe(true);
  });

  it("leaves plain text to the box", () => {
    expect(readTransfer({ files: [], types: ["text/plain"], getData: () => "hello" })).toEqual({
      files: [],
      unreadable: false,
      held: false,
      keepText: true,
    });
  });

  it("keeps the text of a paste that also holds a picture", () => {
    const shot = png();
    const got = readTransfer({ files: [shot], types: ["Files", "text/plain"], getData: () => "see this" });
    expect(got).toEqual({ files: [shot], unreadable: false, held: true, keepText: true });
  });

  it("drops the file names a file manager puts beside copied files", () => {
    const shot = png();
    const got = readTransfer({
      files: [shot],
      types: ["Files", "text/plain"],
      getData: () => "shot.png\nfile:///tmp/shot.png",
    });
    expect(got.keepText).toBe(false);
  });

  it("says when a picture was there and none of it could be read", () => {
    expect(readTransfer({ files: [], items: [], types: ["image/png"], getData: () => "" }).unreadable).toBe(true);
    const remote = '<img src="https://example.com/a.png">';
    expect(readTransfer({ files: [], types: ["text/html"], getData: () => remote }).unreadable).toBe(true);
  });

  it("a picture dragged from a page is held even when its address comes as text", () => {
    const html = '<img src="https://example.com/a.png">';
    const got = readTransfer({
      files: [],
      types: ["text/html", "text/uri-list", "text/plain"],
      getData: (t) => (t === "text/html" ? html : "https://example.com/a.png"),
    });
    expect([got.files.length, got.unreadable, got.held]).toEqual([0, false, true]);
  });

  it("reads a test's plain object with no getData and no transfer at all", () => {
    expect(readTransfer({ files: [], types: [] })).toEqual({ files: [], unreadable: false, held: false, keepText: false });
    expect(readTransfer(null)).toEqual({ files: [], unreadable: false, held: false, keepText: false });
  });
});

describe("dataUrlFile", () => {
  it("refuses what isn't a base64 picture", () => {
    expect(dataUrlFile("data:text/plain;base64,aGk=", "x")).toBeNull();
    expect(dataUrlFile("data:image/png;base64,", "x")).toBeNull();
    expect(dataUrlFile("data:image/png;base64,***", "x")).toBeNull();
  });
});

describe("dragMayHoldPicture", () => {
  it("lets in files, image data and a page's html, and nothing else", () => {
    expect(dragMayHoldPicture(["Files"])).toBe(true);
    expect(dragMayHoldPicture(["image/png"])).toBe(true);
    expect(dragMayHoldPicture(["text/uri-list", "text/html"])).toBe(true);
    expect(dragMayHoldPicture(["text/plain"])).toBe(false);
    expect(dragMayHoldPicture(undefined)).toBe(false);
  });
});
