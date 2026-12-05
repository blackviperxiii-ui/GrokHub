import { afterEach, describe, expect, it, vi } from "vitest";
import { copyText } from "./copyText";

function stubExecCommand(result: boolean) {
  const exec = vi.fn().mockReturnValue(result);
  Object.defineProperty(document, "execCommand", {
    value: exec,
    configurable: true,
    writable: true,
  });
  return exec;
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("copyText", () => {
  it("succeeds through navigator.clipboard.writeText", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    await expect(copyText("hello")).resolves.toBe(true);
    expect(writeText).toHaveBeenCalledWith("hello");
  });

  it("falls back to textarea execCommand when clipboard write rejects", async () => {
    const writeText = vi.fn().mockRejectedValue(new Error("denied"));
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    const exec = stubExecCommand(true);

    await expect(copyText("fallback body")).resolves.toBe(true);
    expect(writeText).toHaveBeenCalledWith("fallback body");
    expect(exec).toHaveBeenCalledWith("copy");
  });

  it("falls back when clipboard API is missing", async () => {
    Object.defineProperty(navigator, "clipboard", {
      value: undefined,
      configurable: true,
    });
    const exec = stubExecCommand(true);

    await expect(copyText("no api")).resolves.toBe(true);
    expect(exec).toHaveBeenCalledWith("copy");
  });

  it("returns false when every path fails", async () => {
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText: vi.fn().mockRejectedValue(new Error("denied")) },
      configurable: true,
    });
    stubExecCommand(false);

    await expect(copyText("nowhere")).resolves.toBe(false);
  });
});
