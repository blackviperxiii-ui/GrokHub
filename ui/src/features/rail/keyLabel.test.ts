import { afterEach, describe, expect, it, vi } from "vitest";
import { ariaKeyShortcuts, isMac, keyLabel } from "./keyLabel";
import { shellKeys } from "./paletteShell";
import { commandRows } from "../../paletteCommands";
import { CORE_ONLY } from "../../api";

const MAC_UA = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36";
const WIN_UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";

describe("keyLabel platform formatting", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("returns Windows/Linux labels on a Windows user agent", () => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(WIN_UA);
    expect(isMac()).toBe(false);
    expect(keyLabel("Ctrl+K")).toBe("Ctrl+K");
    expect(keyLabel("Ctrl+Shift+A")).toBe("Ctrl+Shift+A");
    expect(keyLabel("Ctrl+Alt+H", { literal: true })).toBe("Ctrl+Alt+H");
    expect(keyLabel("Super+Shift+Esc")).toBe("Super+Shift+Esc");
    expect(ariaKeyShortcuts("Ctrl+K")).toBe("Control+K");
  });

  it("formats Cmd/Meta labels on a Mac user agent while keeping Halt literal", () => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(MAC_UA);
    expect(isMac()).toBe(true);
    expect(keyLabel("Ctrl+K")).toBe("⌘K");
    expect(keyLabel("Ctrl+N")).toBe("⌘N");
    expect(keyLabel("Ctrl+/")).toBe("⌘/");
    expect(keyLabel("Ctrl+,")).toBe("⌘,");
    expect(keyLabel("Ctrl+F")).toBe("⌘F");
    expect(keyLabel("Ctrl+P")).toBe("⌘P");
    expect(keyLabel("Ctrl+Shift+A")).toBe("⌘Shift+A");
    expect(keyLabel("Ctrl+Alt+S")).toBe("⌘⌥S");
    expect(keyLabel("Ctrl+Alt+H", { literal: true })).toBe("Ctrl+Alt+H");
    expect(keyLabel("Super+Shift+Esc")).toBe("⌘+Shift+Esc");

    expect(ariaKeyShortcuts("⌘K")).toBe("Meta+K");
    expect(ariaKeyShortcuts("⌘,")).toBe("Meta+,");
    expect(ariaKeyShortcuts("⌘Shift+A")).toBe("Meta+Shift+A");
    expect(ariaKeyShortcuts(keyLabel("Ctrl+Alt+S"))).toBe("Meta+Alt+S");
    expect(ariaKeyShortcuts("Ctrl+Alt+H")).toBe("Control+Alt+H");
  });

  it("shellKeys and commandRows emit ⌘ forms on Mac and Ctrl forms on Windows", () => {
    const runners = { "new-chat": () => {}, halt: () => {}, shortcuts: () => {} };
    const desktop = { ...CORE_ONLY, desktopControl: true };

    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(MAC_UA);
    const macSheet = shellKeys(desktop, runners).map((r) => r.keys);
    expect(macSheet).toContain("⌘K");
    expect(macSheet).toContain("⌘N");
    expect(macSheet).toContain("⌘/");
    expect(macSheet).toContain("⌘,");
    expect(macSheet).toContain("⌘F");
    expect(macSheet).toContain("⌘Shift+A");
    expect(macSheet).toContain("Ctrl+Alt+H");
    expect(macSheet).not.toContain("Ctrl+K");
    expect(commandRows(desktop, { runners, signedOut: false }).map((r) => r.keys)).toEqual([
      "⌘N",
      "Ctrl+Alt+H",
      "⌘/",
    ]);

    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(WIN_UA);
    const winSheet = shellKeys(desktop, runners).map((r) => r.keys);
    expect(winSheet).toContain("Ctrl+K");
    expect(winSheet).not.toContain("⌘K");
    expect(commandRows(desktop, { runners, signedOut: false }).map((r) => r.keys)).toEqual([
      "Ctrl+N",
      "Ctrl+Alt+H",
      "Ctrl+/",
    ]);
  });
});
