// The webview's own right-click menu (Back, Reload, Inspect) is a browser's,
// not this app's. It stays only where it helps: text fields and selected text.

/** True when the browser's right-click menu helps at `target`. */
export function wantsBrowserMenu(target: EventTarget | null, selection: string): boolean {
  if (selection.trim() !== "") return true;
  if (!(target instanceof Element)) return false;
  return target.closest('input, textarea, [contenteditable=""], [contenteditable="true"]') !== null;
}

/** Hide the browser's right-click menu everywhere else in `doc`. */
export function hideBrowserMenu(doc: Document): void {
  doc.addEventListener("contextmenu", (event) => {
    const selection = doc.getSelection()?.toString() ?? "";
    if (!wantsBrowserMenu(event.target, selection)) event.preventDefault();
  });
}
