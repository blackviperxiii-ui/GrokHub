/** What a paste or a drop hands the composer.
 *
 * Browsers put a copied picture in different places: `files` (a screenshot,
 * a file copied in the file manager), only in `items` (some WebKit builds),
 * or only as an `<img>` inside `text/html` (a picture copied from a web page
 * or a document). This reads all three, in that order, and says when the
 * clipboard held a picture none of them could read. */

/** The parts of a `DataTransfer` this reads; tests pass plain objects. */
export interface TransferLike {
  files?: ArrayLike<File> | null;
  items?: ArrayLike<{ kind: string; getAsFile: () => File | null }> | null;
  types?: ArrayLike<string> | null;
  getData?: (format: string) => string;
}

export interface Transfer {
  /** The pictures and files to stage, in clipboard order. */
  files: File[];
  /** The clipboard held a picture, and none of it could be read. */
  unreadable: boolean;
  /** It held a picture or a file, read or not. */
  held: boolean;
  /** Text the box should still take the browser's way. */
  keepText: boolean;
}

const EXTENSIONS: Record<string, string> = {
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/gif": "gif",
  "image/webp": "webp",
  "image/bmp": "bmp",
  "image/svg+xml": "svg",
};

const DATA_URL = /^data:(image\/[a-z0-9.+-]+);base64,([a-z0-9+/=\s]+)$/i;
const IMG_SRC = /<img\b[^>]*?\bsrc\s*=\s*["']?(data:image\/[^"'\s>]+)/gi;

/** A picture written inline as a `data:` URL, as a file named `base`. */
export function dataUrlFile(url: string, base: string): File | null {
  const match = DATA_URL.exec(url.trim());
  if (!match) return null;
  const type = match[1].toLowerCase();
  try {
    const binary = atob(match[2].replace(/\s+/g, ""));
    const bytes = Uint8Array.from(binary, (c) => c.charCodeAt(0));
    if (bytes.length === 0) return null;
    return new File([bytes], `${base}.${EXTENSIONS[type] ?? "png"}`, { type });
  } catch {
    return null;
  }
}

function read(data: TransferLike, format: string): string {
  try {
    return data.getData?.(format) ?? "";
  } catch {
    return "";
  }
}

/** Plain text a file manager puts beside copied files: their names or
 * `file://` addresses. Pasting that into the box would only add noise. */
function onlyNames(text: string, files: File[]): boolean {
  const names = new Set(files.map((f) => f.name));
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)
    .every((line) => names.has(line) || line.startsWith("file://"));
}

/** A drag shows only its types until the drop: a file, image data, or a web
 * page's html (a picture dragged from a page) may carry a picture. */
export function dragMayHoldPicture(types: ArrayLike<string> | null | undefined): boolean {
  return Array.from(types ?? []).some((t) => t === "Files" || t === "text/html" || t.startsWith("image/"));
}

export function readTransfer(data: TransferLike | null | undefined): Transfer {
  if (!data) return { files: [], unreadable: false, held: false, keepText: false };
  const types = Array.from(data.types ?? []);
  const items = Array.from(data.items ?? []);
  const files = Array.from(data.files ?? []);
  if (files.length === 0) {
    for (const item of items) {
      if (item.kind !== "file") continue;
      const file = item.getAsFile();
      if (file) files.push(file);
    }
  }
  const html = types.includes("text/html") ? read(data, "text/html") : "";
  if (files.length === 0 && html) {
    for (const [, url] of html.matchAll(IMG_SRC)) {
      const file = dataUrlFile(url, files.length === 0 ? "pasted" : `pasted-${files.length + 1}`);
      if (file) files.push(file);
    }
  }
  const heldPicture =
    types.includes("Files") ||
    types.some((t) => t.startsWith("image/")) ||
    items.some((i) => i.kind === "file") ||
    /<img\b/i.test(html);
  const text = types.includes("text/plain") ? read(data, "text/plain") : "";
  return {
    files,
    unreadable: files.length === 0 && heldPicture && !text.trim(),
    held: heldPicture,
    keepText: text.trim() !== "" && !onlyNames(text, files),
  };
}
