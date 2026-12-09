/** Puts `text` on the clipboard.
 *
 * Tries `navigator.clipboard.writeText` first. When that is missing or throws
 * (common on WebKit and plain http), tries the Tauri clipboard plugin if the
 * shell has loaded one, then a hidden textarea + `document.execCommand("copy")`.
 */
export async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall through to Tauri / textarea.
  }

  if (await tryTauriClipboard(text)) return true;
  return copyViaTextarea(text);
}

async function tryTauriClipboard(text: string): Promise<boolean> {
  try {
    // Optional dependency. A string import keeps TypeScript from requiring the
    // package; Vite skips resolving it when the module is absent at runtime.
    const name = "@tauri-apps/plugin-clipboard-manager";
    const mod = (await import(/* @vite-ignore */ name)) as {
      writeText?: (value: string) => Promise<void>;
    };
    if (typeof mod.writeText !== "function") return false;
    await mod.writeText(text);
    return true;
  } catch {
    return false;
  }
}

function copyViaTextarea(text: string): boolean {
  const area = document.createElement("textarea");
  area.value = text;
  area.setAttribute("readonly", "");
  area.style.position = "fixed";
  area.style.opacity = "0";
  document.body.appendChild(area);
  area.select();
  try {
    return document.execCommand?.("copy") ?? false;
  } catch {
    return false;
  } finally {
    area.remove();
  }
}
