import { useState, type ReactNode } from "react";
import { baseName } from "./modelText";
import { safePrintThumbnail } from "./thumbnail";
import "./SkippedPreview.css";

export type SkippedPreviewVariant = "viewport" | "plate" | "artifact";

/** Decode PNG IHDR or JPEG SOF dimensions from a data URI so the browser can
 * reserve the image's aspect ratio before painting. */
export function thumbnailDimensions(src: string): { width: number; height: number } | null {
  const comma = src.indexOf(",");
  if (comma < 0) return null;
  const header = src.slice(0, comma);
  const b64 = src.slice(comma + 1);
  if (!/^data:image\/(png|jpe?g);base64$/i.test(header)) return null;

  try {
    // PNG IHDR needs only the first 24 bytes (32 base64 chars).
    if (/^data:image\/png;/i.test(header)) {
      const bin = atob(b64.slice(0, 44));
      if (bin.length < 24) return null;
      const width =
        ((bin.charCodeAt(16) << 24) >>> 0) +
        (bin.charCodeAt(17) << 16) +
        (bin.charCodeAt(18) << 8) +
        bin.charCodeAt(19);
      const height =
        ((bin.charCodeAt(20) << 24) >>> 0) +
        (bin.charCodeAt(21) << 16) +
        (bin.charCodeAt(22) << 8) +
        bin.charCodeAt(23);
      return width > 0 && height > 0 ? { width, height } : null;
    }

    // JPEG SOF markers live in the first ~64 KiB of typical embedded thumbnails.
    const cap = Math.min(b64.length, 88_000);
    const aligned = cap - (cap % 4);
    const bin = atob(b64.slice(0, aligned));
    if (bin.length < 4 || bin.charCodeAt(0) !== 0xff || bin.charCodeAt(1) !== 0xd8) return null;
    let i = 2;
    while (i + 3 < bin.length) {
      if (bin.charCodeAt(i) !== 0xff) {
        i += 1;
        continue;
      }
      while (i < bin.length && bin.charCodeAt(i) === 0xff) i += 1;
      if (i >= bin.length) break;
      const marker = bin.charCodeAt(i);
      i += 1;
      if (marker === 0xd8 || marker === 0xd9 || marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) continue;
      if (i + 1 >= bin.length) break;
      const segLen = (bin.charCodeAt(i) << 8) | bin.charCodeAt(i + 1);
      if (segLen < 2 || i + segLen > bin.length) break;
      const isSof =
        marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc;
      if (isSof && segLen >= 7) {
        const height = (bin.charCodeAt(i + 3) << 8) | bin.charCodeAt(i + 4);
        const width = (bin.charCodeAt(i + 5) << 8) | bin.charCodeAt(i + 6);
        return width > 0 && height > 0 ? { width, height } : null;
      }
      i += segLen;
    }
    return null;
  } catch {
    return null;
  }
}

export function SkippedPreview({
  model,
  thumbnail,
  variant = "viewport",
  label,
  note,
  actions,
}: {
  model: string;
  thumbnail: string | null;
  variant?: SkippedPreviewVariant;
  label?: string;
  note?: string;
  actions?: ReactNode;
}) {
  const safeThumb = safePrintThumbnail(thumbnail);
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const activeSrc = safeThumb && failedSrc !== safeThumb ? safeThumb : null;
  const dims = activeSrc ? thumbnailDimensions(activeSrc) : null;
  const displayName = baseName(model || "model");

  return (
    <div className="skipped-preview-shell" data-variant={variant}>
      <div
        className="skipped-preview"
        data-variant={variant}
        data-has-thumbnail={activeSrc ? "true" : "false"}
      >
        {activeSrc && (
          <div className="skipped-preview-media">
            <img
              className="skipped-preview-image"
              src={activeSrc}
              alt={`Preview thumbnail for ${displayName}`}
              width={dims?.width}
              height={dims?.height}
              onError={() => setFailedSrc(activeSrc)}
            />
          </div>
        )}
        <div className="skipped-preview-body">
          {label && <p className="skipped-preview-label">{label}</p>}
          <p className="skipped-preview-status" role="status">
            Preview skipped — slicing still works
          </p>
          {note && <p className="skipped-preview-note">{note}</p>}
          {actions && <div className="skipped-preview-actions">{actions}</div>}
        </div>
      </div>
    </div>
  );
}
