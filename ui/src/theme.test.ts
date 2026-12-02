import { afterEach, describe, expect, it } from "vitest";
import { applyCachedTheme, applyTheme } from "./theme";
import indexHtml from "../index.html?raw";

afterEach(() => {
  localStorage.clear();
  delete document.documentElement.dataset.theme;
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

  it("forgets the theme when Settings goes back to System", () => {
    applyTheme("oled-black");
    expect(document.querySelector('meta[name="theme-color"]')?.getAttribute("content")).toBe("#000000");
    applyTheme("system");
    delete document.documentElement.dataset.theme;
    applyCachedTheme();
    expect(document.documentElement.dataset.theme).toBeUndefined();
    expect(document.querySelector('meta[name="theme-color"]')?.getAttribute("content")).toBe("#0b0b0d");
  });

  it("ignores a cached value that isn't a theme", () => {
    localStorage.setItem("shell.theme", "neon");
    applyCachedTheme();
    expect(document.documentElement.dataset.theme).toBeUndefined();
  });

  it("gives the page the app icon as its favicon and sets theme-color", () => {
    expect(indexHtml).toContain('<link rel="icon" type="image/svg+xml" href="../brand/app-icon.svg" />');
    expect(indexHtml).toContain('<meta name="theme-color" content="#0b0b0d" />');
  });
});
