/** Local QR decoding for imported images and camera frames. Nothing leaves the device. */
import type decodeWithJsQr from "jsqr";

type QrSource = ImageBitmap | HTMLImageElement | HTMLVideoElement;
type JsQr = typeof decodeWithJsQr;

interface BarcodeDetectorLike {
  detect(source: ImageBitmapSource): Promise<{ rawValue?: string }[]>;
}

interface BarcodeDetectorCtor {
  new (options?: { formats?: string[] }): BarcodeDetectorLike;
  getSupportedFormats?: () => Promise<string[]>;
}

declare global {
  interface Window {
    BarcodeDetector?: BarcodeDetectorCtor;
  }
}

/** Longest canvas edge jsQR sees. Larger frames cost time and rarely help. */
const FRAME_EDGE = 960;
const IMAGE_EDGES = [1280, 2560];

let jsQrLoad: Promise<JsQr> | null = null;

function loadJsQr(): Promise<JsQr> {
  jsQrLoad ??= import("jsqr").then(
    (mod) => mod.default,
    (err: unknown) => {
      jsQrLoad = null;
      throw err;
    },
  );
  return jsQrLoad;
}

async function nativeDetector(): Promise<BarcodeDetectorLike | null> {
  const Detector = window.BarcodeDetector;
  if (typeof Detector !== "function") return null;
  try {
    if (typeof Detector.getSupportedFormats === "function") {
      const formats = await Detector.getSupportedFormats();
      if (!formats.includes("qr_code")) return null;
    }
    return new Detector({ formats: ["qr_code"] });
  } catch {
    return null;
  }
}

function sourceSize(source: QrSource): { width: number; height: number } {
  if (source instanceof HTMLVideoElement) {
    return { width: source.videoWidth, height: source.videoHeight };
  }
  if (source instanceof HTMLImageElement) {
    return { width: source.naturalWidth, height: source.naturalHeight };
  }
  return { width: source.width, height: source.height };
}

function readPixels(
  canvas: HTMLCanvasElement,
  source: QrSource,
  maxEdge: number,
): ImageData {
  const size = sourceSize(source);
  const scale = Math.min(1, maxEdge / Math.max(size.width, size.height));
  const width = Math.max(1, Math.round(size.width * scale));
  const height = Math.max(1, Math.round(size.height * scale));
  if (canvas.width !== width) canvas.width = width;
  if (canvas.height !== height) canvas.height = height;
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  if (!ctx) throw new Error("Canvas is unavailable");
  // Transparent pixels would otherwise read as black and hide the code.
  ctx.fillStyle = "#ffffff";
  ctx.fillRect(0, 0, width, height);
  ctx.drawImage(source, 0, 0, width, height);
  return ctx.getImageData(0, 0, width, height);
}

/**
 * Builds one decoder for a scan or an import. It uses the native detector when
 * that supports QR codes and switches to the bundled jsQR chunk otherwise, or
 * as soon as native detection fails. Resolves null when no code is visible.
 */
export function createQrDecoder(kind: "image" | "frame"): (source: QrSource) => Promise<string | null> {
  let native: Promise<BarcodeDetectorLike | null> | null = null;
  let canvas: HTMLCanvasElement | null = null;
  const edges = kind === "image" ? IMAGE_EDGES : [FRAME_EDGE];

  return async (source) => {
    const { width, height } = sourceSize(source);
    if (!width || !height) {
      if (kind === "frame") return null;
      throw new Error("Image has no pixels");
    }

    native ??= nativeDetector();
    const detector = await native;
    if (detector) {
      try {
        const hits = await detector.detect(source);
        const raw = hits.find((hit) => hit.rawValue)?.rawValue;
        if (raw) return raw;
        // A live camera keeps scanning; a single image gets a second opinion.
        if (kind === "frame") return null;
      } catch {
        native = Promise.resolve(null);
      }
    }

    const jsQR = await loadJsQr();
    canvas ??= document.createElement("canvas");
    for (const edge of edges) {
      const pixels = readPixels(canvas, source, edge);
      const hit = jsQR(pixels.data, pixels.width, pixels.height, {
        inversionAttempts: "attemptBoth",
      });
      if (hit?.data) return hit.data;
      if (Math.max(width, height) <= edge) break;
    }
    return null;
  };
}

async function loadImageElement(file: Blob): Promise<HTMLImageElement> {
  // The app's CSP allows data: images and blocks blob: ones.
  const url = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () =>
      typeof reader.result === "string" ? resolve(reader.result) : reject(new Error("Unreadable file"));
    reader.onerror = () => reject(new Error("Unreadable file"));
    reader.readAsDataURL(file);
  });
  const img = new Image();
  await new Promise<void>((resolve, reject) => {
    img.onload = () => resolve();
    img.onerror = () => reject(new Error("Unreadable image"));
    img.src = url;
  });
  return img;
}

/** Decodes the QR code in an imported image. Resolves null when it has none. */
export async function decodeQrImage(file: Blob): Promise<string | null> {
  const decode = createQrDecoder("image");
  let bitmap: ImageBitmap | null = null;
  if (typeof createImageBitmap === "function") {
    bitmap = await createImageBitmap(file).catch(() => null);
  }
  if (!bitmap) return decode(await loadImageElement(file));
  try {
    return await decode(bitmap);
  } finally {
    bitmap.close();
  }
}
