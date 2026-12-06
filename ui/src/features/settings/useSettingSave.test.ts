import "@testing-library/jest-dom/vitest";
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useSettingSave } from "./useSettingSave";

describe("useSettingSave", () => {
  it("emits a named toast via onToast on success and clears previous errors", async () => {
    const onToast = vi.fn();
    const { result } = renderHook(() => useSettingSave<"chat" | "notifications">(onToast));

    await act(async () => {
      await result.current.runSave("Quiet hours saved", () => Promise.reject(new Error("disk busy")), "notifications");
    });
    expect(result.current.error).toBe("disk busy");
    expect(result.current.errorScope).toBe("notifications");
    expect(onToast).not.toHaveBeenCalled();

    await act(async () => {
      const value = await result.current.runSave("Quiet hours saved", () => Promise.resolve("ok"), "notifications");
      expect(value).toBe("ok");
    });
    expect(result.current.error).toBeNull();
    expect(result.current.errorScope).toBeUndefined();
    expect(onToast).toHaveBeenCalledWith("success", "Quiet hours saved", undefined, "Settings");
  });

  it("records localNotices when no external onToast handler is provided", async () => {
    const { result } = renderHook(() => useSettingSave());
    await act(async () => {
      await result.current.runSave("Sentence autocomplete saved", () => Promise.resolve(true));
    });
    expect(result.current.localNotices.items[0]).toMatchObject({
      kind: "success",
      text: "Sentence autocomplete saved",
      from: "Settings",
    });
  });
});
