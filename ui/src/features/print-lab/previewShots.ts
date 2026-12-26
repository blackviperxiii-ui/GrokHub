import { PRODUCT_NAME } from "../../brand";

export const PREVIEW_MISSING_NOTE =
  `Headless Blender previews appear here after a Workbench or Cycles render. Split and connector previews appear after a split result. ${PRODUCT_NAME} never buys paid add-ons.`;

export type PreviewShotKind = "workbench" | "cycles" | "split" | "connector";

export interface HeadlessPreviewShot {
  kind: PreviewShotKind;
  name: string;
  mime: string;
  bytesBase64: string;
}

export type HeadlessPreviewState =
  | { kind: "missing"; note: string }
  | { kind: "ready"; shots: HeadlessPreviewShot[] };

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function asKind(value: unknown): PreviewShotKind | null {
  switch (value) {
    case "workbench":
    case "cycles":
    case "split":
    case "connector":
      return value;
    default:
      return null;
  }
}

function asShot(value: unknown): HeadlessPreviewShot | null {
  if (!isRecord(value)) return null;
  const kind = asKind(value.kind);
  const name = typeof value.name === "string" ? value.name.trim() : "";
  const mime = typeof value.mime === "string" ? value.mime.trim() : "";
  const bytesBase64 = typeof value.bytesBase64 === "string" ? value.bytesBase64.trim() : "";
  if (!kind || !name || !mime.startsWith("image/") || !bytesBase64) return null;
  return { kind, name, mime, bytesBase64 };
}

export function parseHeadlessPreviews(raw: unknown): HeadlessPreviewState {
  if (!isRecord(raw)) {
    return { kind: "missing", note: PREVIEW_MISSING_NOTE };
  }
  const list = Array.isArray(raw.shots) ? raw.shots : [];
  const shots = list.map(asShot).filter((shot): shot is HeadlessPreviewShot => shot !== null);
  if (shots.length === 0) {
    const note = typeof raw.note === "string" && raw.note.trim() ? raw.note.trim() : PREVIEW_MISSING_NOTE;
    return { kind: "missing", note };
  }
  return { kind: "ready", shots };
}

export function previewKindLabel(kind: PreviewShotKind): string {
  switch (kind) {
    case "workbench":
      return "Workbench";
    case "cycles":
      return "Cycles";
    case "split":
      return "Split";
    case "connector":
      return "Connector";
    default: {
      const _exhaustive: never = kind;
      return _exhaustive;
    }
  }
}
