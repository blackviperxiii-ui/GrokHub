/** Pictures go to the model at this long edge at most; bigger ones are drawn
 * smaller before they are staged. */
export const PICTURE_EDGE = 2048;
/** Past this a picture is not worth decoding: it is refused as too large. */
export const PICTURE_BYTES_ABSURD = 50 * 1024 * 1024;

/** The size a `width` x `height` picture is drawn at so its long edge fits `edge`. */
export function fitEdge(width: number, height: number, edge = PICTURE_EDGE): { width: number; height: number } {
  const long = Math.max(width, height);
  if (long <= edge) return { width, height };
  const scale = edge / long;
  return { width: Math.max(1, Math.round(width * scale)), height: Math.max(1, Math.round(height * scale)) };
}

/** Kinds the desktop reads as they are. */
const PLAIN = new Set(["image/png", "image/jpeg"]);

/** A picture made ready to stage: PNG or JPEG, long edge at most
 * [`PICTURE_EDGE`], and under `limit` bytes when it can be. `null` when the
 * browser can't decode it; the caller then sends the file as it is, and the
 * desktop says why it won't take it. Anything that isn't a picture comes back
 * as it is. */
export async function fitPicture(file: File, limit: number): Promise<{ name: string; blob: Blob } | null> {
  if (!file.type.startsWith("image/") || typeof createImageBitmap !== "function") {
    return { name: file.name, blob: file };
  }
  let bitmap: ImageBitmap;
  try {
    bitmap = await createImageBitmap(file);
  } catch {
    return null;
  }
  const size = fitEdge(bitmap.width, bitmap.height);
  if (PLAIN.has(file.type) && size.width === bitmap.width && file.size <= limit) {
    bitmap.close?.();
    return { name: file.name, blob: file };
  }
  const base = file.name.replace(/\.[^.]*$/, "") || "picture";
  const photo = file.type === "image/jpeg";
  let { width, height } = size;
  let blob: Blob | null = null;
  let jpeg = photo;
  for (let tries = 0; tries < 6; tries += 1) {
    blob = await draw(bitmap, width, height, jpeg);
    if (!blob || blob.size <= limit) break;
    if (!jpeg) jpeg = true;
    else ({ width, height } = fitEdge(width, height, Math.round(Math.max(width, height) * 0.75)));
  }
  bitmap.close?.();
  if (!blob) return null;
  return { name: `${base}.${jpeg ? "jpg" : "png"}`, blob };
}

async function draw(bitmap: ImageBitmap, width: number, height: number, jpeg: boolean): Promise<Blob | null> {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext("2d");
  if (!context) return null;
  if (jpeg) {
    // JPEG has no transparency: a see-through picture gets a white page.
    context.fillStyle = "#fff";
    context.fillRect(0, 0, width, height);
  }
  context.drawImage(bitmap, 0, 0, width, height);
  return new Promise((done) => canvas.toBlob(done, jpeg ? "image/jpeg" : "image/png", jpeg ? 0.85 : undefined));
}
