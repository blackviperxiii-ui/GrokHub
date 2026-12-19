import { afterEach, describe, expect, it, vi } from "vitest";
import { preloadView, preloadViews, resetPreloadedViewsForTest, VIEW_LOADERS } from "./viewRegistry";

describe("viewRegistry preloading", () => {
  afterEach(() => {
    resetPreloadedViewsForTest();
    vi.restoreAllMocks();
  });

  it("preloadViews only warms home and does not touch other heavy tabs", () => {
    const homeSpy = vi.spyOn(VIEW_LOADERS, "home").mockResolvedValue({ default: () => null } as never);
    const journalSpy = vi.spyOn(VIEW_LOADERS, "journal").mockResolvedValue({ default: () => null } as never);
    const settingsSpy = vi
      .spyOn(VIEW_LOADERS, "settings")
      .mockResolvedValue({ default: () => null } as never);

    preloadViews();
    expect(homeSpy).toHaveBeenCalledTimes(1);
    expect(journalSpy).toHaveBeenCalledTimes(0);
    expect(settingsSpy).toHaveBeenCalledTimes(0);

    // Intent preload fetches a hovered/focused tab once.
    preloadView("journal");
    preloadView("journal");
    expect(journalSpy).toHaveBeenCalledTimes(1);
    expect(settingsSpy).toHaveBeenCalledTimes(0);
  });

  it("clears preloaded cache entry when a chunk preload rejects so retry works", async () => {
    const settingsSpy = vi
      .spyOn(VIEW_LOADERS, "settings")
      .mockRejectedValueOnce(new Error("network glitch"))
      .mockResolvedValueOnce({ default: () => null } as never);

    preloadView("settings");
    expect(settingsSpy).toHaveBeenCalledTimes(1);
    await Promise.resolve();
    await Promise.resolve();

    preloadView("settings");
    expect(settingsSpy).toHaveBeenCalledTimes(2);
  });
});
