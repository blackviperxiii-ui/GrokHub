import { describe, expect, it, vi } from "vitest";
import { loadPrefillHistory, mayHaveHistory, withHistory } from "./prefillHistory";

const loadChat = vi.hoisted(() => vi.fn());
vi.mock("../../api", () => ({ loadChat }));

describe("prefill history", () => {
  it("loads for the app's own chats on desktop, Pulse chats included", () => {
    expect(mayHaveHistory("shell-abc")).toBe(true);
    expect(mayHaveHistory("shell-pulse-crash-1__2")).toBe(true);
    expect(mayHaveHistory("shell-abc", true)).toBe(false);
    expect(mayHaveHistory("grok-session")).toBe(false);
  });

  it("treats a chat with nothing saved as empty", async () => {
    const saved = { id: "shell-a", title: "A", lines: [], earlier: 0 };
    loadChat.mockResolvedValueOnce(saved).mockRejectedValueOnce("no such chat");
    expect(await loadPrefillHistory("shell-a")).toEqual(saved);
    expect(await loadPrefillHistory("shell-b")).toBeNull();
  });

  it("puts saved lines above newer ones", () => {
    expect(withHistory(["old"], ["new"])).toEqual(["old", "new"]);
  });
});
