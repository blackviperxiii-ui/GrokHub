import { describe, expect, it, vi } from "vitest";
import { preloadView, preloadViews, VIEW_LOADERS } from "./viewRegistry";

describe("viewRegistry preloading", () => {
  it("preloadViews only warms home and does not touch other heavy tabs", () => {
    const homeSpy = vi.spyOn(VIEW_LOADERS, "home").mockResolvedValue({ default: () => null } as never);
    const codeSpy = vi.spyOn(VIEW_LOADERS, "code").mockResolvedValue({ default: () => null } as never);
    const settingsSpy = vi
      .spyOn(VIEW_LOADERS, "settings")
      .mockResolvedValue({ default: () => null } as never);

    preloadViews();
    expect(homeSpy).toHaveBeenCalledTimes(1);
    expect(codeSpy).toHaveBeenCalledTimes(0);
    expect(settingsSpy).toHaveBeenCalledTimes(0);

    // Intent preload fetches a hovered/focused tab once.
    preloadView("code");
    preloadView("code");
    expect(codeSpy).toHaveBeenCalledTimes(1);
    expect(settingsSpy).toHaveBeenCalledTimes(0);

    homeSpy.mockRestore();
    codeSpy.mockRestore();
    settingsSpy.mockRestore();
  });
});
