import { afterEach, describe, expect, it, vi } from "vitest";
import type { Capabilities } from "../../api";
import { hasPage, preloadView, preloadViews, resetPreloadedViewsForTest, VIEW_LOADERS, type View } from "./viewRegistry";

const DESKTOP: Capabilities = {
  desktopControl: true,
  pulse: true,
  localAi: true,
  tray: true,
  webAccess: true,
  plugins: true,
  library: true,
  printLab: true,
};

describe("print lab gating", () => {
  it("opens Print Lab on a desktop with printLab and hides it on remote and phone reports", () => {
    expect(hasPage(DESKTOP, "print-lab")).toBe(true);
    expect(hasPage({ ...DESKTOP, remote: true }, "print-lab")).toBe(false);
    expect(hasPage({ ...DESKTOP, printLab: false }, "print-lab")).toBe(false);
    expect(hasPage({ ...DESKTOP, printLab: undefined }, "print-lab")).toBe(false);
  });
});

describe("hasPage", () => {
  it("says no to a page this app does not have", () => {
    for (const gone of ["imagine", "", "toString"]) {
      expect(hasPage(DESKTOP, gone as View)).toBe(false);
    }
    expect(hasPage(DESKTOP, "skills")).toBe(true);
  });
});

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
