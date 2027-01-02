import * as THREE from "three";
import { ThreeMFLoader } from "three/examples/jsm/loaders/3MFLoader.js";
import { GLTFLoader } from "three/examples/jsm/loaders/GLTFLoader.js";
import { OBJLoader } from "three/examples/jsm/loaders/OBJLoader.js";
import { STLLoader } from "three/examples/jsm/loaders/STLLoader.js";
import { Inflate, zipSync, type Zippable } from "three/examples/jsm/libs/fflate.module.js";
import type { ModelFormat } from "./decode";
import { plateInfo, type PlateInfo } from "./plateApi";

function meshFromGeometry(geometry: THREE.BufferGeometry): THREE.Mesh {
  geometry.computeVertexNormals();
  return new THREE.Mesh(geometry, new THREE.MeshStandardMaterial({ color: 0xc8ccd0, metalness: 0.1, roughness: 0.6 }));
}

/** A 3MF whose build items have a place on the bed, measured in mm from its
 * front left corner. Each child is one build item. */
export class BedLayout extends THREE.Group {}

/** Millimeters in each unit a 3MF can state. */
export const THREE_MF_UNIT_MM: Record<string, number | undefined> = {
  micron: 0.001,
  millimeter: 1,
  centimeter: 10,
  inch: 25.4,
  foot: 304.8,
  meter: 1000,
};

/** How much a 3MF's preview entries may unpack to on the page itself. */
export const ARCHIVE_MAX = 128 * 1024 * 1024;
/** Maximum number of directory entries allowed in a 3MF archive. */
export const MAX_ARCHIVE_ENTRIES = 2048;
const PLATE_INFO_MAX = 64 * 1024;
const THUMBNAIL_MAX = 4 * 1024 * 1024;
const THUMBNAILS_TOTAL_MAX = 16 * 1024 * 1024;
const RELS_MAX = 1024 * 1024;

const ROOT_MODEL_ENTRY = /^3D\/[^/]*\.model$/;
const NESTED_MODEL_ENTRY = /^3D\/.*\/.*\.model$/;
// Matches Three.js 0.182.0 ThreeMFLoader.js regex semantics verbatim.
const PACKAGE_RELS_ENTRY = /_rels\/.rels$/;
const MODEL_RELS_ENTRY = /3D\/_rels\/.*\.model\.rels$/;
const TEXTURE_ENTRY = /^3D\/Textures?\/.*/;
const PLATE_INFO_ENTRY = "Metadata/grokhub-plate.json";

const PNG_MAGIC = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
const JPEG_MAGIC = [0xff, 0xd8, 0xff];

export interface ZipEntry {
  name: string;
  compression: number;
  compressedSize: number;
  originalSize: number;
  localHeaderOffset: number;
}

export interface PreviewTooLargeOptions {
  message?: string;
  thumbnail?: string | null;
  ownFilaments?: boolean;
  source?: ArrayBuffer;
}

/** Raised when a 3MF's previewable data exceeds the safe preview cap. */
export class PreviewTooLargeError extends Error {
  readonly code = "PREVIEW_TOO_LARGE" as const;
  readonly thumbnail: string | null;
  readonly ownFilaments: boolean;
  readonly source?: ArrayBuffer;

  constructor(options: PreviewTooLargeOptions = {}) {
    super(options.message ?? "3MF archive is too large to preview safely.");
    this.name = "PreviewTooLargeError";
    this.thumbnail = options.thumbnail ?? null;
    this.ownFilaments = options.ownFilaments ?? false;
    this.source = options.source;
  }
}

export function isPreviewTooLargeError(error: unknown): error is PreviewTooLargeError {
  return (
    error instanceof PreviewTooLargeError ||
    (typeof error === "object" && error !== null && (error as { code?: unknown }).code === "PREVIEW_TOO_LARGE")
  );
}

/** Model XML files that ThreeMFLoader parses for rendering. */
export function isPreviewModelEntry(name: string): boolean {
  return ROOT_MODEL_ENTRY.test(name) || NESTED_MODEL_ENTRY.test(name);
}

/** Single shared predicate for entries the preview counts and extracts. */
export function isPreviewEntry(name: string, originalSize: number): boolean {
  return (
    isPreviewModelEntry(name) ||
    PACKAGE_RELS_ENTRY.test(name) ||
    MODEL_RELS_ENTRY.test(name) ||
    TEXTURE_ENTRY.test(name) ||
    (name === PLATE_INFO_ENTRY && originalSize <= PLATE_INFO_MAX)
  );
}

export function isRootModelEntry(name: string): boolean {
  return ROOT_MODEL_ENTRY.test(name);
}

function checkArchivePath(name: string): void {
  if (
    name.startsWith("/") ||
    name.includes("\\") ||
    name.split("/").some((part) => part === ".." || part === "__proto__" || part === "constructor")
  ) {
    throw new Error("Invalid file path in 3MF archive.");
  }
}

function readU64Safe(view: DataView, offset: number): number {
  if (offset + 8 > view.byteLength) throw new Error("Invalid 3MF archive.");
  const value = view.getBigUint64(offset, true);
  if (value > BigInt(Number.MAX_SAFE_INTEGER)) {
    throw new Error("Invalid 3MF archive.");
  }
  return Number(value);
}

/** Parse and validate every ZIP Central Directory entry without inflating anything.
 * Rejects > 2048 entries immediately and validates paths across all entries. */
export function readZipDirectory(bytes: ArrayBuffer): ZipEntry[] {
  if (bytes.byteLength < 22) throw new Error("Invalid 3MF archive.");
  const view = new DataView(bytes);
  const minOffset = Math.max(0, bytes.byteLength - 22 - 65535);
  let eocdOffset = -1;
  for (let offset = bytes.byteLength - 22; offset >= minOffset; offset--) {
    if (view.getUint32(offset, true) === 0x06054b50) {
      const commentLen = view.getUint16(offset + 20, true);
      if (offset + 22 + commentLen === bytes.byteLength) {
        eocdOffset = offset;
        break;
      }
    }
  }
  if (eocdOffset < 0) throw new Error("Invalid 3MF archive.");

  let totalEntries = view.getUint16(eocdOffset + 10, true);
  let cdSize = view.getUint32(eocdOffset + 12, true);
  let cdOffset = view.getUint32(eocdOffset + 16, true);

  if (totalEntries === 0xffff || cdSize === 0xffffffff || cdOffset === 0xffffffff) {
    if (eocdOffset >= 20 && view.getUint32(eocdOffset - 20, true) === 0x07064b50) {
      const zip64EocdOffset = readU64Safe(view, eocdOffset - 12);
      if (zip64EocdOffset + 56 > bytes.byteLength || view.getUint32(zip64EocdOffset, true) !== 0x06064b50) {
        throw new Error("Invalid 3MF archive.");
      }
      totalEntries = readU64Safe(view, zip64EocdOffset + 32);
      cdSize = readU64Safe(view, zip64EocdOffset + 40);
      cdOffset = readU64Safe(view, zip64EocdOffset + 48);
    }
  }

  if (totalEntries > MAX_ARCHIVE_ENTRIES) {
    throw new Error("3MF archive has too many entries to preview safely.");
  }
  if (cdOffset + cdSize > bytes.byteLength) {
    throw new Error("Invalid 3MF archive.");
  }

  const decoder = new TextDecoder();
  const entries: ZipEntry[] = [];
  let cursor = cdOffset;
  const cdEnd = cdOffset + cdSize;
  let count = 0;

  while (cursor < cdEnd) {
    count += 1;
    if (count > MAX_ARCHIVE_ENTRIES) {
      throw new Error("3MF archive has too many entries to preview safely.");
    }
    if (cursor + 46 > cdEnd || view.getUint32(cursor, true) !== 0x02014b50) {
      throw new Error("Invalid 3MF archive.");
    }
    const compression = view.getUint16(cursor + 10, true);
    let compressedSize = view.getUint32(cursor + 20, true);
    let originalSize = view.getUint32(cursor + 24, true);
    const nameLen = view.getUint16(cursor + 28, true);
    const extraLen = view.getUint16(cursor + 30, true);
    const commentLen = view.getUint16(cursor + 32, true);
    let localHeaderOffset = view.getUint32(cursor + 42, true);

    const nameStart = cursor + 46;
    const extraStart = nameStart + nameLen;
    const nextCursor = extraStart + extraLen + commentLen;
    if (nextCursor > cdEnd) throw new Error("Invalid 3MF archive.");

    const name = decoder.decode(new Uint8Array(bytes, nameStart, nameLen));
    checkArchivePath(name);

    if (originalSize === 0xffffffff || compressedSize === 0xffffffff || localHeaderOffset === 0xffffffff) {
      let ex = extraStart;
      const exEnd = extraStart + extraLen;
      while (ex + 4 <= exEnd) {
        const tag = view.getUint16(ex, true);
        const len = view.getUint16(ex + 2, true);
        if (ex + 4 + len > exEnd) throw new Error("Invalid 3MF archive.");
        if (tag === 0x0001) {
          let field = ex + 4;
          const fieldEnd = field + len;
          if (originalSize === 0xffffffff && field + 8 <= fieldEnd) {
            originalSize = readU64Safe(view, field);
            field += 8;
          }
          if (compressedSize === 0xffffffff && field + 8 <= fieldEnd) {
            compressedSize = readU64Safe(view, field);
            field += 8;
          }
          if (localHeaderOffset === 0xffffffff && field + 8 <= fieldEnd) {
            localHeaderOffset = readU64Safe(view, field);
          }
          break;
        }
        ex += 4 + len;
      }
    }

    entries.push({ name, compression, compressedSize, originalSize, localHeaderOffset });
    cursor = nextCursor;
  }

  if (count !== totalEntries) throw new Error("Invalid 3MF archive.");
  return entries;
}

/** Stream one ZIP entry with strict declared-size and maxOutput enforcement. */
export function streamZipEntry(
  bytes: ArrayBuffer,
  entry: ZipEntry,
  maxOutput: number,
  onChunk: (chunk: Uint8Array) => void,
  signal?: AbortSignal,
): number {
  signal?.throwIfAborted();
  if (entry.originalSize > maxOutput) {
    throw new PreviewTooLargeError();
  }
  const view = new DataView(bytes);
  const lfh = entry.localHeaderOffset;
  if (lfh + 30 > bytes.byteLength || view.getUint32(lfh, true) !== 0x04034b50) {
    throw new Error("Invalid 3MF archive.");
  }
  const lfhNameLen = view.getUint16(lfh + 26, true);
  const lfhExtraLen = view.getUint16(lfh + 28, true);
  const dataStart = lfh + 30 + lfhNameLen + lfhExtraLen;
  const dataEnd = dataStart + entry.compressedSize;
  if (dataEnd > bytes.byteLength) throw new Error("Invalid 3MF archive.");

  const compressed = new Uint8Array(bytes, dataStart, entry.compressedSize);
  if (entry.compression === 0) {
    if (compressed.byteLength !== entry.originalSize) {
      throw new PreviewTooLargeError();
    }
    const SLICE = 64 * 1024;
    for (let i = 0; i < compressed.byteLength; i += SLICE) {
      signal?.throwIfAborted();
      onChunk(compressed.subarray(i, Math.min(i + SLICE, compressed.byteLength)));
    }
    return compressed.byteLength;
  }

  if (entry.compression !== 8) {
    throw new Error("Unsupported compression method in 3MF archive.");
  }

  let actualLen = 0;
  const inflate = new Inflate((chunk: Uint8Array) => {
    signal?.throwIfAborted();
    actualLen += chunk.byteLength;
    if (actualLen > entry.originalSize || actualLen > maxOutput) {
      throw new PreviewTooLargeError();
    }
    if (chunk.byteLength > 0) onChunk(chunk);
  });

  try {
    if (compressed.byteLength === 0) {
      inflate.push(new Uint8Array(0), true);
    } else {
      const CHUNK = 8192;
      for (let i = 0; i < compressed.byteLength; i += CHUNK) {
        signal?.throwIfAborted();
        const end = Math.min(i + CHUNK, compressed.byteLength);
        inflate.push(compressed.subarray(i, end), end === compressed.byteLength);
      }
    }
  } catch (error) {
    if (isPreviewTooLargeError(error) || signal?.aborted) throw error;
    throw new Error("Invalid 3MF archive.", { cause: error });
  }

  if (actualLen !== entry.originalSize) {
    throw new PreviewTooLargeError();
  }
  return actualLen;
}

/** Inflate one entry into an exact-sized buffer after verifying declared and actual sizes. */
export function inflateZipEntryExact(
  bytes: ArrayBuffer,
  entry: ZipEntry,
  maxRemaining: number,
  signal?: AbortSignal,
): Uint8Array {
  if (entry.originalSize > maxRemaining) {
    throw new PreviewTooLargeError();
  }
  const out = new Uint8Array(entry.originalSize);
  let offset = 0;
  const written = streamZipEntry(
    bytes,
    entry,
    Math.min(entry.originalSize, maxRemaining),
    (chunk) => {
      if (offset + chunk.byteLength > out.byteLength) {
        throw new PreviewTooLargeError();
      }
      out.set(chunk, offset);
      offset += chunk.byteLength;
    },
    signal,
  );
  if (written !== entry.originalSize || offset !== entry.originalSize) {
    throw new PreviewTooLargeError();
  }
  return out;
}

/** Inspect directory entries: validates count and paths for ALL entries first,
 * then checks cumulative declared size of previewable entries against `max`. */
function inspect3mfArchive(bytes: ArrayBuffer, max = ARCHIVE_MAX): ZipEntry[] {
  const entries = readZipDirectory(bytes);
  let expanded = 0;
  for (const entry of entries) {
    if (isPreviewEntry(entry.name, entry.originalSize)) {
      expanded += entry.originalSize;
    }
  }
  if (expanded > max) {
    throw new PreviewTooLargeError();
  }
  return entries;
}

/** The first element of a 3MF model file, with its attributes. It steps over
 * comments, so a model element quoted in one doesn't count. */
const ROOT_MODEL = /^\s*(?:<\?(?:(?!\?>)[\s\S])*\?>\s*|<!DOCTYPE[^>]*>\s*|<!--(?:(?!-->)[\s\S])*-->\s*)*<(?:\w+:)?model(\s[^>]*)>/;

/** Millimeters in the unit of a 3MF. The Three.js loader leaves its unit out. */
function threeMfUnitMmFromBytes(main: Uint8Array | undefined): number {
  const attributes = ROOT_MODEL.exec(new TextDecoder().decode(main))?.[1] ?? "";
  const unit = /\sunit\s*=\s*["']([^"']*)["']/.exec(attributes)?.[1] ?? "millimeter";
  const mm = THREE_MF_UNIT_MM[unit];
  if (mm === undefined) throw new Error(`This 3MF file has an unknown unit: ${unit}.`);
  return mm;
}

function threeMfModel(root: THREE.Group, unitMm: number, info: PlateInfo | null): THREE.Group {
  // A CAD export leaves its items at the origin. That is no choice of bed position.
  const loose = root.children.every((item) => item.position.x === 0 && item.position.y === 0);
  const model = loose && !info ? root : new BedLayout().add(...root.children);
  model.scale.setScalar(unitMm);
  if (info) model.userData.plate = info;
  return model;
}

/** Whether a 3MF says which filament each of its parts uses (reads directory only). */
export function hasOwnFilaments(bytes: ArrayBuffer): boolean {
  try {
    return readZipDirectory(bytes).some((entry) => entry.name === "Metadata/model_settings.config");
  } catch {
    return false;
  }
}

/** Whether faces of a 3MF preview model are painted with their own filaments. */
export function isPainted(bytes: ArrayBuffer, max = ARCHIVE_MAX): boolean {
  const entries = inspect3mfArchive(bytes, max);
  const needle = "paint_color=";
  const keepTail = needle.length - 1;
  let remaining = max;
  for (const entry of entries) {
    if (!isPreviewModelEntry(entry.name)) continue;
    const decoder = new TextDecoder();
    let tail = "";
    let found = false;
    const used = streamZipEntry(bytes, entry, remaining, (chunk) => {
      if (found) return;
      const text = tail + decoder.decode(chunk, { stream: true });
      if (text.includes(needle)) {
        found = true;
      } else {
        tail = text.slice(-keepTail);
      }
    });
    remaining -= used;
    if (found) return true;
    const endText = tail + decoder.decode();
    if (endText.includes(needle)) return true;
  }
  return false;
}

function parsePlateInfo(entry: Uint8Array | undefined): PlateInfo | null {
  if (!entry) return null;
  try {
    return plateInfo(JSON.parse(new TextDecoder().decode(entry)));
  } catch {
    return null;
  }
}

/** Three.js decomposes transforms into rotation and scale, which loses shear.
 * A saved copy can contain shear after a rotation followed by a non-uniform
 * scale, so restore its exact build-item matrices. */
function restorePlateMatrices(root: THREE.Group, main: Uint8Array | undefined): void {
  if (!main) return;
  const doc = new DOMParser().parseFromString(new TextDecoder().decode(main), "application/xml");
  const build = Array.from(doc.documentElement.children).find((child) => child.localName === "build");
  if (!build) return;
  const items = Array.from(build.children).filter((child) => child.localName === "item");
  if (items.length !== root.children.length) return;
  items.forEach((item, i) => {
    const text = item.getAttribute("transform");
    if (!text) return;
    const t = text.trim().split(/\s+/).map(Number);
    if (t.length !== 12 || !t.every(Number.isFinite)) return;
    const child = root.children[i];
    child.matrix.set(
      t[0], t[3], t[6], t[9],
      t[1], t[4], t[7], t[10],
      t[2], t[5], t[8], t[11],
      0, 0, 0, 1,
    );
    child.matrixAutoUpdate = false;
    child.matrixWorldNeedsUpdate = true;
  });
}

function hasMagic(data: Uint8Array, magic: number[]): boolean {
  if (data.byteLength < magic.length) return false;
  for (let i = 0; i < magic.length; i++) {
    if (data[i] !== magic[i]) return false;
  }
  return true;
}

function bytesToBase64(data: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < data.byteLength; i += 8192) {
    binary += String.fromCharCode(...data.subarray(i, i + 8192));
  }
  return btoa(binary);
}

function unescapeXmlAttr(value: string): string {
  if (!value.includes("&")) return value;
  return value.replace(/&(amp|lt|gt|quot|apos);/g, (_, name: string) => {
    switch (name) {
      case "amp": return "&";
      case "lt": return "<";
      case "gt": return ">";
      case "quot": return '"';
      case "apos": return "'";
      default: return _;
    }
  });
}

function relsThumbTargets(xml: string): string[] {
  const targets: string[] = [];
  const tagRe = /<(?:[A-Za-z0-9_.-]+:)?Relationship\b([^>]*)>/g;
  const attrRe = /([A-Za-z0-9_.:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g;
  for (const tagMatch of xml.matchAll(tagRe)) {
    const attrs = new Map<string, string>();
    for (const attrMatch of tagMatch[1].matchAll(attrRe)) {
      const local = attrMatch[1].slice(attrMatch[1].indexOf(":") + 1).toLowerCase();
      attrs.set(local, unescapeXmlAttr(attrMatch[2] ?? attrMatch[3] ?? ""));
    }
    const mode = attrs.get("targetmode");
    if (mode && mode.toLowerCase() === "external") continue;
    const type = attrs.get("type") ?? "";
    if (!type.toLowerCase().endsWith("/metadata/thumbnail")) continue;
    const rawTarget = attrs.get("target")?.trim() ?? "";
    if (!rawTarget || /^[a-z][a-z0-9+.-]*:/i.test(rawTarget)) continue;
    const normalized = rawTarget.replace(/^\/+/, "");
    if (
      !normalized ||
      normalized.includes("\\") ||
      normalized.split("/").some((part) => part === ".." || part === "__proto__" || part === "constructor")
    ) {
      continue;
    }
    targets.push(normalized);
  }
  return targets;
}

/** Extract a single bounded embedded PNG/JPEG thumbnail as a data URI for the
 * oversized-3MF fallback. Never throws and refuses archives with bad paths or
 * more than 2048 entries. */
export function extract3mfThumbnail(bytes: ArrayBuffer): string | null {
  try {
    const entries = readZipDirectory(bytes);
    const chosen: number[] = [];
    const seen = new Set<number>();
    const pushIndex = (index: number) => {
      if (index >= 0 && !seen.has(index)) {
        seen.add(index);
        chosen.push(index);
      }
    };

    // 1. Lowest-numbered Metadata/plate_<n>.(png|jpg|jpeg)
    const plates: { plate: number; index: number }[] = [];
    entries.forEach((entry, index) => {
      const match = /^metadata\/plate_(\d+)\.(png|jpe?g)$/i.exec(entry.name);
      if (match) plates.push({ plate: Number(match[1]), index });
    });
    plates.sort((a, b) => a.plate - b.plate || a.index - b.index);
    for (const p of plates) pushIndex(p.index);

    // 2. Internal thumbnail relationships in _rels/.rels (capped at 1 MiB)
    const relsEntry = entries.find((e) => e.name.toLowerCase() === "_rels/.rels");
    if (relsEntry && relsEntry.originalSize > 0 && relsEntry.originalSize <= RELS_MAX) {
      try {
        const relsBytes = inflateZipEntryExact(bytes, relsEntry, RELS_MAX);
        const relsXml = new TextDecoder().decode(relsBytes);
        for (const target of relsThumbTargets(relsXml)) {
          const idx = entries.findIndex((e) => e.name.toLowerCase() === target.toLowerCase());
          pushIndex(idx);
        }
      } catch {
        // Ignore oversized or invalid _rels/.rels and continue to fallback names.
      }
    }

    // 3. Common fixed thumbnail paths
    for (const fallback of [
      "Metadata/thumbnail.png",
      "Metadata/thumbnail.jpg",
      "Metadata/thumbnail.jpeg",
      "3D/3dmodel.png",
    ]) {
      const lower = fallback.toLowerCase();
      pushIndex(entries.findIndex((e) => e.name.toLowerCase() === lower));
    }

    // 4. Other common slicer thumbnails: Metadata/plate_<n>_small.*, then Metadata/*.{png,jpg,jpeg}
    const smallPlates: { plate: number; index: number }[] = [];
    const otherMeta: { lower: string; index: number }[] = [];
    entries.forEach((entry, index) => {
      const small = /^metadata\/plate_(\d+)_small\.(png|jpe?g)$/i.exec(entry.name);
      if (small) {
        smallPlates.push({ plate: Number(small[1]), index });
      } else if (/^metadata\/[^/]+\.(png|jpe?g)$/i.test(entry.name)) {
        otherMeta.push({ lower: entry.name.toLowerCase(), index });
      }
    });
    smallPlates.sort((a, b) => a.plate - b.plate || a.index - b.index);
    for (const p of smallPlates) pushIndex(p.index);
    otherMeta.sort((a, b) => a.lower.localeCompare(b.lower) || a.index - b.index);
    for (const item of otherMeta) pushIndex(item.index);

    let totalRead = 0;
    for (const index of chosen) {
      const entry = entries[index];
      if (entry.originalSize === 0 || entry.originalSize > THUMBNAIL_MAX) continue;
      const remaining = THUMBNAILS_TOTAL_MAX - totalRead;
      if (remaining <= 0 || entry.originalSize > remaining) continue;
      const maxForEntry = Math.min(THUMBNAIL_MAX, remaining);
      let attemptBytes = 0;
      const out = new Uint8Array(entry.originalSize);
      try {
        const written = streamZipEntry(bytes, entry, maxForEntry, (chunk) => {
          attemptBytes += chunk.byteLength;
          if (attemptBytes > out.byteLength) throw new PreviewTooLargeError();
          out.set(chunk, attemptBytes - chunk.byteLength);
        });
        totalRead += attemptBytes;
        if (written !== entry.originalSize || attemptBytes !== entry.originalSize) continue;
      } catch {
        totalRead += Math.min(entry.originalSize, maxForEntry);
        continue;
      }
      const mime = hasMagic(out, PNG_MAGIC)
        ? "image/png"
        : hasMagic(out, JPEG_MAGIC)
          ? "image/jpeg"
          : null;
      if (!mime) continue;
      return `data:${mime};base64,${bytesToBase64(out)}`;
    }
    return null;
  } catch {
    return null;
  }
}

/** Inspect the directory without inflating any entry. The preview loader
 * inflates ZIP contents in memory, so only entries used by the preview count
 * toward `max`; entry count and paths are checked for every entry. */
export function check3mfArchive(bytes: ArrayBuffer, max = ARCHIVE_MAX): void {
  inspect3mfArchive(bytes, max);
}

/** Extract only preview entries once with exact-length checks, and repack with
 * level 0 when unused entries exist so ThreeMFLoader never inflates them. */
function prepare3mfPreview(bytes: ArrayBuffer, archiveMax: number): {
  loaderBytes: ArrayBuffer;
  rootModelBytes: Uint8Array | undefined;
  plateInfoBytes: Uint8Array | undefined;
} {
  const entries = inspect3mfArchive(bytes, archiveMax);
  const selected: { entry: ZipEntry; data: Uint8Array }[] = [];
  let actualTotal = 0;
  let rootModelBytes: Uint8Array | undefined;
  let plateInfoBytes: Uint8Array | undefined;

  for (const entry of entries) {
    if (!isPreviewEntry(entry.name, entry.originalSize)) continue;
    const data = inflateZipEntryExact(bytes, entry, archiveMax - actualTotal);
    actualTotal += data.byteLength;
    selected.push({ entry, data });
    if (isRootModelEntry(entry.name)) rootModelBytes = data;
    if (entry.name === PLATE_INFO_ENTRY) plateInfoBytes = data;
  }

  if (selected.length === entries.length) {
    return { loaderBytes: bytes, rootModelBytes, plateInfoBytes };
  }

  const zippable: Zippable = {};
  for (const { entry, data } of selected) {
    zippable[entry.name] = [data, { level: 0 }];
  }
  const repacked = zipSync(zippable, { level: 0 });
  const loaderBytes =
    repacked.byteOffset === 0 && repacked.byteLength === repacked.buffer.byteLength
      ? (repacked.buffer as ArrayBuffer)
      : repacked.slice().buffer;
  return { loaderBytes, rootModelBytes, plateInfoBytes };
}

/** Parse every part of a model into an object with a real, finite size. The
 * caller owns it and hands it to `disposeMesh`. `archiveMax` is how much a 3MF
 * preview may unpack to. */
export async function loadMesh(format: ModelFormat, bytes: ArrayBuffer, archiveMax = ARCHIVE_MAX): Promise<THREE.Object3D> {
  const object = await parseMesh(format, bytes, archiveMax);
  const { x, y, z } = meshSizeMm(object);
  if (![x, y, z].every(Number.isFinite) || Math.max(x, y, z) <= 0) {
    disposeMesh(object);
    throw new Error("The model has no renderable geometry.");
  }
  return object;
}

async function parseMesh(format: ModelFormat, bytes: ArrayBuffer, archiveMax: number): Promise<THREE.Object3D> {
  // A chat model is untrusted data. GLB may refer to external buffers or textures.
  // Only self-contained model bytes, embedded data and loader-owned blobs are allowed.
  const manager = new THREE.LoadingManager();
  manager.setURLModifier((url) => {
    if (/^(blob:|data:)/i.test(url)) return url;
    throw new Error("External model resources are not allowed in previews.");
  });
  // A 3MF's pictures arrive after its shapes. The scene draws once, so wait.
  let pictures: Promise<void> | undefined;
  manager.onStart = () => {
    pictures ??= new Promise((resolve) => {
      manager.onLoad = resolve;
    });
  };
  switch (format) {
    case "stl": {
      const geometry = new STLLoader().parse(bytes);
      return meshFromGeometry(geometry);
    }
    case "obj": {
      const text = new TextDecoder().decode(bytes);
      return new OBJLoader(manager).parse(text);
    }
    case "3mf": {
      const { loaderBytes, rootModelBytes, plateInfoBytes } = prepare3mfPreview(bytes, archiveMax);
      const unitMm = rootModelBytes ? threeMfUnitMmFromBytes(rootModelBytes) : 1;
      const root = new ThreeMFLoader(manager).parse(loaderBytes);
      await pictures;
      const info = parsePlateInfo(plateInfoBytes);
      if (info) restorePlateMatrices(root, rootModelBytes);
      return threeMfModel(root, unitMm, info);
    }
    case "glb": {
      const gltf = await new GLTFLoader(manager).parseAsync(bytes, "");
      return gltf.scene;
    }
    default: {
      const _exhaustive: never = format;
      throw new Error(`Unsupported format: ${_exhaustive}`);
    }
  }
}

/** Grow `box` by every point, turned and moved by `matrix`. */
function expandByPoints(box: THREE.Box3, points: ArrayLike<number>, { elements: m }: THREE.Matrix4): void {
  let { x: x0, y: y0, z: z0 } = box.min;
  let { x: x1, y: y1, z: z1 } = box.max;
  for (let i = 0; i + 2 < points.length; i += 3) {
    const px = points[i];
    const py = points[i + 1];
    const pz = points[i + 2];
    const x = m[0] * px + m[4] * py + m[8] * pz + m[12];
    const y = m[1] * px + m[5] * py + m[9] * pz + m[13];
    const z = m[2] * px + m[6] * py + m[10] * pz + m[14];
    // Math.min keeps a broken coordinate as NaN, so the model is refused.
    x0 = Math.min(x0, x);
    y0 = Math.min(y0, y);
    z0 = Math.min(z0, z);
    x1 = Math.max(x1, x);
    y1 = Math.max(y1, y);
    z1 = Math.max(z1, z);
  }
  box.min.set(x0, y0, z0);
  box.max.set(x1, y1, z1);
}

/** Bounds from the points themselves. By default Three.js turns each part's own
 * box, which makes a part saved at an angle look bigger than it is.
 *
 * Every turn and move measures the model again, so plain meshes skip the vector
 * Three.js makes of each point. */
export function boundsMm(object: THREE.Object3D): THREE.Box3 {
  const box = new THREE.Box3();
  const measure = (child: THREE.Object3D) => {
    const position = child instanceof THREE.Mesh ? (child.geometry as THREE.BufferGeometry).getAttribute("position") : undefined;
    const simple = position instanceof THREE.BufferAttribute && position.itemSize === 3 && !position.normalized &&
      !(child instanceof THREE.InstancedMesh || child instanceof THREE.SkinnedMesh) &&
      Object.keys((child as THREE.Mesh).geometry.morphAttributes).length === 0;
    child.updateWorldMatrix(false, false);
    if (simple) {
      expandByPoints(box, position.array, child.matrixWorld);
    } else {
      const { children } = child;
      child.children = [];
      box.expandByObject(child, true);
      child.children = children;
    }
    child.children.forEach(measure);
  };
  measure(object);
  return box;
}

export function meshSizeMm(object: THREE.Object3D): { x: number; y: number; z: number } {
  const box = boundsMm(object);
  const size = new THREE.Vector3();
  box.getSize(size);
  return { x: size.x, y: size.y, z: size.z };
}

/** Preview instances own their parsed resources. Drop them when a model closes. */
export function disposeMesh(root: THREE.Object3D) {
  root.traverse((child) => {
    if (!(child instanceof THREE.Mesh || child instanceof THREE.Line || child instanceof THREE.Points)) return;
    child.geometry.dispose();
    for (const material of Array.isArray(child.material) ? child.material : [child.material]) {
      for (const value of Object.values(material)) if (value instanceof THREE.Texture) value.dispose();
      material.dispose();
    }
    if (child instanceof THREE.InstancedMesh) child.dispose();
  });
}
