import { describe, expect, it, vi } from "vitest";
import { externalUrlOk, noteLink, openExternal, safeExternalUrl } from "./external";

describe("noteLink", () => {
  it("opens a vault note in Obsidian and leaves web links alone", () => {
    expect(noteLink("file:///home/user/vault/Code%20board.md#^card-1")).toBe(
      "obsidian://open?path=%2Fhome%2Fuser%2Fvault%2FCode%20board.md",
    );
    expect(noteLink("file:///C:/Users/user/vault/Code.md#^card-1")).toBe(
      "obsidian://open?path=C%3A%2FUsers%2Fuser%2Fvault%2FCode.md",
    );
    expect(noteLink("https://example.com/card")).toBe("https://example.com/card");
    expect(noteLink("file:///home/user/run.sh")).toBe("file:///home/user/run.sh");
  });

  it("lets web pages and obsidian://open out, and nothing else", () => {
    expect(externalUrlOk("obsidian://open?path=%2Fa.md")).toBe(true);
    expect(externalUrlOk("https://example.com")).toBe(true);
    expect(externalUrlOk("obsidian://advanced-uri?commandid=x")).toBe(false);
    expect(externalUrlOk("file:///home/user/vault/Code.md")).toBe(false);
  });

  it("rejects javascript: and data: links while normalizing https://example.com", async () => {
    expect(externalUrlOk("javascript:alert(1)")).toBe(false);
    expect(safeExternalUrl("javascript:alert(1)")).toBeNull();
    expect(externalUrlOk("data:text/html,<script>alert(1)</script>")).toBe(false);
    expect(safeExternalUrl("data:text/html,<script>alert(1)</script>")).toBeNull();
    expect(externalUrlOk("https://example.com")).toBe(true);
    expect(safeExternalUrl("https://example.com")).toBe("https://example.com/");
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);
    await expect(openExternal("javascript:alert(1)")).rejects.toThrow("That link can't be opened.");
    expect(openSpy).not.toHaveBeenCalled();
    openSpy.mockRestore();
  });
});
