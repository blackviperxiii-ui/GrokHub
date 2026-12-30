import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { call, inShell } from "../../transport";
import { copyImage } from "./copyImage";

vi.mock("../../transport", () => ({
  call: vi.fn(),
  inShell: vi.fn(() => false),
}));

const PNG_URL = "data:image/png;base64,iVBORw0KGgo=";
const JPEG_URL = "data:image/jpeg;base64,/9j/2Q==";

class FakeClipboardItem {
  readonly items: Record<string, Blob | Promise<Blob>>;
  constructor(items: Record<string, Blob | Promise<Blob>>) {
    this.items = items;
  }
}

class SyncOnlyClipboardItem {
  readonly items: Record<string, Blob>;
  constructor(items: Record<string, Blob | Promise<Blob>>) {
    for (const value of Object.values(items)) {
      if (value instanceof Promise) {
        throw new TypeError("Promise values are not supported");
      }
    }
    this.items = items as Record<string, Blob>;
  }
}

function stubImageDecode() {
  class FakeImage {
    naturalWidth = 4;
    naturalHeight = 2;
    width = 4;
    height = 2;
    onload: (() => void) | null = null;
    onerror: (() => void) | null = null;
    set src(_value: string) {
      queueMicrotask(() => this.onload?.());
    }
  }
  vi.stubGlobal("Image", FakeImage);
  const drawImage = vi.fn();
  const contextMock = function (this: HTMLCanvasElement) {
    return { canvas: this, drawImage } as unknown as CanvasRenderingContext2D;
  };
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(
    contextMock as unknown as typeof HTMLCanvasElement.prototype.getContext,
  );
  const toBlob = vi
    .spyOn(HTMLCanvasElement.prototype, "toBlob")
    .mockImplementation(function (cb, type) {
      cb(new Blob([new Uint8Array([137, 80, 78, 71])], { type: type ?? "image/png" }));
    });
  return { drawImage, toBlob };
}

beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(inShell).mockReturnValue(false);
  vi.mocked(call).mockResolvedValue(undefined);
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("copyImage", () => {
  it("writes a PNG data URL via navigator.clipboard.write and ClipboardItem", async () => {
    const write = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("ClipboardItem", FakeClipboardItem);
    Object.defineProperty(navigator, "clipboard", {
      value: { write },
      configurable: true,
    });

    await expect(copyImage(PNG_URL)).resolves.toBe(true);
    expect(write).toHaveBeenCalledTimes(1);
    const [items] = write.mock.calls[0] as [FakeClipboardItem[]];
    const blob = await items[0].items["image/png"];
    expect(blob.type).toBe("image/png");
    expect(blob.size).toBeGreaterThan(0);
    expect(call).not.toHaveBeenCalled();
  });

  it("converts a JPEG data URL to PNG before writing to navigator.clipboard", async () => {
    const { drawImage, toBlob } = stubImageDecode();
    const write = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("ClipboardItem", FakeClipboardItem);
    Object.defineProperty(navigator, "clipboard", {
      value: { write },
      configurable: true,
    });

    await expect(copyImage(JPEG_URL)).resolves.toBe(true);
    expect(write).toHaveBeenCalledTimes(1);
    const [items] = write.mock.calls[0] as [FakeClipboardItem[]];
    const blob = await items[0].items["image/png"];
    expect(blob.type).toBe("image/png");
    expect(drawImage).toHaveBeenCalledTimes(1);
    expect(toBlob).toHaveBeenCalledWith(expect.any(Function), "image/png");
    expect(call).not.toHaveBeenCalled();
  });

  it("retries with a resolved Blob when ClipboardItem rejects Promise inputs", async () => {
    const write = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("ClipboardItem", SyncOnlyClipboardItem);
    Object.defineProperty(navigator, "clipboard", {
      value: { write },
      configurable: true,
    });

    await expect(copyImage(PNG_URL)).resolves.toBe(true);
    expect(write).toHaveBeenCalledTimes(1);
    const [items] = write.mock.calls[0] as [SyncOnlyClipboardItem[]];
    expect(items[0].items["image/png"]).toBeInstanceOf(Blob);
    expect(items[0].items["image/png"].type).toBe("image/png");
  });

  it("falls back to copy_clipboard_image in the shell when clipboard.write rejects", async () => {
    const write = vi.fn().mockRejectedValue(new Error("NotAllowedError"));
    vi.stubGlobal("ClipboardItem", FakeClipboardItem);
    Object.defineProperty(navigator, "clipboard", {
      value: { write },
      configurable: true,
    });
    vi.mocked(inShell).mockReturnValue(true);

    await expect(copyImage(PNG_URL)).resolves.toBe(true);
    expect(write).toHaveBeenCalledTimes(1);
    expect(call).toHaveBeenCalledWith("copy_clipboard_image", { dataUrl: PNG_URL });
  });

  it("falls back to copy_clipboard_image in the shell when ClipboardItem is missing", async () => {
    vi.stubGlobal("ClipboardItem", undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: undefined,
      configurable: true,
    });
    vi.mocked(inShell).mockReturnValue(true);

    await expect(copyImage(JPEG_URL)).resolves.toBe(true);
    expect(call).toHaveBeenCalledWith("copy_clipboard_image", { dataUrl: JPEG_URL });
  });

  it("returns false when web clipboard fails outside the shell", async () => {
    vi.stubGlobal("ClipboardItem", undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: undefined,
      configurable: true,
    });
    vi.mocked(inShell).mockReturnValue(false);

    await expect(copyImage(JPEG_URL)).resolves.toBe(false);
    expect(call).not.toHaveBeenCalled();
  });

  it("returns false when both web clipboard and shell fallback fail", async () => {
    const write = vi.fn().mockRejectedValue(new Error("denied"));
    vi.stubGlobal("ClipboardItem", FakeClipboardItem);
    Object.defineProperty(navigator, "clipboard", {
      value: { write },
      configurable: true,
    });
    vi.mocked(inShell).mockReturnValue(true);
    vi.mocked(call).mockRejectedValue(new Error("no clipboard tool"));

    await expect(copyImage(PNG_URL)).resolves.toBe(false);
    expect(call).toHaveBeenCalledWith("copy_clipboard_image", { dataUrl: PNG_URL });
  });
});
