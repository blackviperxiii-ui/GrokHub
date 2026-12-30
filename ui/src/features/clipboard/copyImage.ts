import { call, inShell } from "../../transport";

const PNG_PREFIX = "data:image/png;base64,";
const JPEG_PREFIX = "data:image/jpeg;base64,";

function base64ToBlob(encoded: string, type: string): Blob {
  const binary = atob(encoded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return new Blob([bytes], { type });
}

function dataUrlToPngBlob(dataUrl: string): Promise<Blob> {
  if (dataUrl.startsWith(PNG_PREFIX)) {
    try {
      return Promise.resolve(base64ToBlob(dataUrl.slice(PNG_PREFIX.length), "image/png"));
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error("Invalid PNG data."));
    }
  }
  if (!dataUrl.startsWith(JPEG_PREFIX)) {
    return Promise.reject(new Error("Only JPEG and PNG pictures can be copied."));
  }
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => {
      try {
        const width = img.naturalWidth || img.width;
        const height = img.naturalHeight || img.height;
        if (width <= 0 || height <= 0) {
          reject(new Error("The picture has no dimensions."));
          return;
        }
        const canvas = document.createElement("canvas");
        canvas.width = width;
        canvas.height = height;
        const context = canvas.getContext("2d");
        if (!context) {
          reject(new Error("Couldn't convert the picture to PNG."));
          return;
        }
        context.drawImage(img, 0, 0, width, height);
        canvas.toBlob((blob) => {
          if (blob) resolve(blob);
          else reject(new Error("Couldn't encode the picture as PNG."));
        }, "image/png");
      } catch (error) {
        reject(error instanceof Error ? error : new Error("Couldn't convert the picture to PNG."));
      }
    };
    img.onerror = () => reject(new Error("Couldn't decode the picture."));
    img.src = dataUrl;
  });
}

async function tryNavigatorClipboard(dataUrl: string): Promise<boolean> {
  if (typeof ClipboardItem !== "function" || typeof navigator.clipboard?.write !== "function") {
    return false;
  }
  const pngPromise = dataUrlToPngBlob(dataUrl);
  // Keep any rejection handled if constructing ClipboardItem fails synchronously.
  pngPromise.catch(() => undefined);
  try {
    let item: ClipboardItem;
    try {
      item = new ClipboardItem({ "image/png": pngPromise });
    } catch {
      const blob = await pngPromise;
      item = new ClipboardItem({ "image/png": blob });
    }
    await navigator.clipboard.write([item]);
    return true;
  } catch {
    return false;
  }
}

/** Puts a JPEG or PNG data URL on the clipboard as a PNG image.
 *
 * Tries `navigator.clipboard.write` with `ClipboardItem` first (preserving
 * transient user activation where supported). When that is missing or throws
 * (common on WebKitGTK, WKWebView, and plain HTTP), falls back to the native
 * desktop shell command `copy_clipboard_image` on Windows, macOS, and Linux.
 */
export async function copyImage(dataUrl: string): Promise<boolean> {
  if (await tryNavigatorClipboard(dataUrl)) return true;
  if (!inShell()) return false;
  try {
    await call<void>("copy_clipboard_image", { dataUrl });
    return true;
  } catch {
    return false;
  }
}
