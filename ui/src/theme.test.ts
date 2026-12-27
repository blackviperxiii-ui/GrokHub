import { afterEach, describe, expect, it, vi } from "vitest";
import { applyCachedTheme, applyHostOs, applyTheme } from "./theme";
import type { Theme } from "./api";
import indexHtml from "../index.html?raw";

afterEach(() => {
  vi.unstubAllGlobals();
  localStorage.clear();
  delete document.documentElement.dataset.theme;
  delete document.documentElement.dataset.os;
  document.querySelector('meta[name="theme-color"]')?.remove();
});

describe("theme", () => {
  it("remembers a pinned theme and paints it on the next start", () => {
    applyTheme("light");
    delete document.documentElement.dataset.theme;
    applyCachedTheme();
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(document.querySelector('meta[name="theme-color"]')?.getAttribute("content")).toBe("#f6f6f4");
  });

  it("forgets the theme when Settings goes back to System with no media preference", () => {
    vi.stubGlobal("matchMedia", undefined);
    applyTheme("oled-black");
    expect(document.querySelector('meta[name="theme-color"]')?.getAttribute("content")).toBe("#000000");
    applyTheme("system");
    delete document.documentElement.dataset.theme;
    applyCachedTheme();
    expect(document.documentElement.dataset.theme).toBeUndefined();
    expect(document.querySelector('meta[name="theme-color"]')?.getAttribute("content")).toBe("#0b0b0d");
  });

  it.each(["dark", "ops-dark", "oled-black", "soft-charcoal", "light"] as const)(
    "stores and restores the known theme %s",
    (theme) => {
      applyTheme(theme);
      expect(localStorage.getItem("shell.theme")).toBe(theme);
      delete document.documentElement.dataset.theme;
      applyCachedTheme();
      expect(document.documentElement.dataset.theme).toBe(theme);
    },
  );

  it.each(["system", undefined, "neon", "sk-abcdefghijklmnopqrstuv", "__proto__"])(
    "clears the cached theme instead of storing %s",
    (theme) => {
      localStorage.setItem("shell.theme", "dark");
      applyTheme(theme as Theme | undefined);
      expect(localStorage.getItem("shell.theme")).toBeNull();
      expect(document.documentElement.dataset.theme).toBeUndefined();
    },
  );

  it("ignores a cached value that isn't a theme", () => {
    localStorage.setItem("shell.theme", "neon");
    applyCachedTheme();
    expect(document.documentElement.dataset.theme).toBeUndefined();
  });

  it("gives the page the app icon as its favicon, sets color-scheme and theme-color", () => {
    expect(indexHtml).toContain('<link rel="icon" type="image/svg+xml" href="/icons/app-icon.svg" />');
    expect(indexHtml).toContain('<meta name="color-scheme" content="light dark" />');
    expect(indexHtml).toContain('<meta name="theme-color" content="#0b0b0d" />');
  });

  it("tags the host OS on <html> for CSS (Linux drops backdrop blur)", () => {
    applyHostOs("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36");
    expect(document.documentElement.dataset.os).toBe("linux");
    applyHostOs("Mozilla/5.0 (Windows NT 10.0; Win64; x64)");
    expect(document.documentElement.dataset.os).toBe("windows");
    applyHostOs("Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)");
    expect(document.documentElement.dataset.os).toBe("macos");
  });
  it("syncs theme-color when OS color scheme changes under system theme", () => {
    let matches = false;
    const holder: { fn: (() => void) | null } = { fn: null };
    vi.stubGlobal(
      "matchMedia",
      vi.fn(() => ({
        get matches() {
          return matches;
        },
        addEventListener: (_event: string, fn: () => void) => {
          holder.fn = fn;
        },
        removeEventListener: (_event: string, fn: () => void) => {
          if (holder.fn === fn) holder.fn = null;
        },
      })),
    );
    applyTheme("system");
    expect(document.querySelector('meta[name="theme-color"]')?.getAttribute("content")).toBe("#0b0b0d");
    matches = true;
    holder.fn?.();
    expect(document.querySelector('meta[name="theme-color"]')?.getAttribute("content")).toBe("#f6f6f4");
    applyTheme("oled-black");
    expect(holder.fn).toBeNull();
    expect(document.querySelector('meta[name="theme-color"]')?.getAttribute("content")).toBe("#000000");
  });
});
