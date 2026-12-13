/** Dynamic macOS/iOS check so tests can mock `navigator.userAgent`. */
export function isMac(): boolean {
  return typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.userAgent);
}

export interface KeyLabelOptions {
  /** Keep physical `Ctrl` / `Alt` (for shortcuts whose handler checks `ctrlKey && altKey`, like Halt). */
  literal?: boolean;
}

/** Format a Windows/Linux shortcut label for the current platform.
 * On macOS: `Ctrl+X` becomes `⌘X`, `Alt+` becomes `⌥`, and `Super+` becomes `⌘+`. */
export function keyLabel(keys: string, opts?: KeyLabelOptions): string {
  if (!isMac() || opts?.literal) return keys;
  return keys
    .replace(/\bSuper\+/g, "⌘+")
    .replace(/\bCtrl\+/g, "⌘")
    .replace(/\bAlt\+/g, "⌥");
}

/** Convert a displayed shortcut label (Windows or macOS form) into standard `aria-keyshortcuts`. */
export function ariaKeyShortcuts(keys: string): string {
  return keys
    .replace(/⌘\+/g, "Meta+")
    .replace(/⌘/g, "Meta+")
    .replace(/⌥/g, "Alt+")
    .replace(/\bCtrl\b/g, "Control");
}
