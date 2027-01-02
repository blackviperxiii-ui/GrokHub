import * as THREE from "three";
import {
  inflateZipEntryExact,
  isRootModelEntry,
  readZipDirectory,
  streamZipEntry,
  THREE_MF_UNIT_MM,
  type ZipEntry,
} from "./loadMesh";
import { plateInfo, type Vec3 } from "./plateApi";
import type { Footprint } from "./plateLayout";
import type { ModelPose } from "./ViewportScene";
import type { BuildVolume } from "./volume";

/** Matches the backend slicer's 1 GiB limit for streaming placement scans. */
export const STREAM_PLACEMENT_MAX = 1024 * 1024 * 1024;
const PLATE_INFO_MAX = 64 * 1024;
const MAX_XML_TOKEN_CHARS = 1024 * 1024;
const MAX_INSTANCE_DEPTH = 64;
const MAX_INSTANCES = 65_536;

export interface StreamedBounds {
  min: Vec3;
  max: Vec3;
}

export interface Streamed3mfPlacement {
  isBedLayout: boolean;
  hasPlateInfo: boolean;
  savedBounds: StreamedBounds;
  posedBounds: Record<string, StreamedBounds>;
}

const normZero = (value: number): number => (value === 0 ? 0 : value);

/** Cache key for the linear part of a pose (rotation + scale). Translations,
 * dropToBed, filament and printer changes all reuse the same bounds. */
export function linearPoseKey(pose: ModelPose): string {
  const [sx, sy, sz] = pose.scale ?? [1, 1, 1];
  return [pose.rx, pose.ry, pose.rz, sx, sy, sz].map(normZero).join(",");
}

const IDENTITY_KEY = "0,0,0,1,1,1";

interface XmlToken {
  kind: "open" | "self" | "close";
  localName: string;
  rawAttrs: string;
}

type ParserMode = "text" | "tag" | "comment" | "pi" | "cdata" | "doctype";

const TERMINATORS: Record<"comment" | "pi" | "cdata", string> = { comment: "-->", pi: "?>", cdata: "]]>" };

/** Incremental XML tag scanner that streams arbitrary UTF-8 chunks without
 * building a DOM or holding the entire file in memory. */
class StreamingXmlScanner {
  private readonly onToken: (token: XmlToken) => void;
  private mode: ParserMode = "text";
  private buf = "";
  private quote = "";

  constructor(onToken: (token: XmlToken) => void) {
    this.onToken = onToken;
  }

  private ensureBudget(): void {
    if (this.buf.length > MAX_XML_TOKEN_CHARS) {
      throw new Error("This 3MF file has broken XML in it.");
    }
  }

  /** Where `chunk` resumes after `end`, which may begin in the tail kept from
   * earlier chunks. Returns -1 and keeps a new tail when `end` isn't there yet. */
  private skipPast(chunk: string, from: number, end: string): number {
    const keep = end.length - 1;
    let resume = -1;
    if (this.buf) {
      const seam = (this.buf + chunk.slice(from, from + keep)).indexOf(end);
      if (seam >= 0) resume = from + seam + end.length - this.buf.length;
    }
    if (resume < 0) {
      const at = chunk.indexOf(end, from);
      if (at >= 0) resume = at + end.length;
    }
    if (resume < 0) {
      this.buf = (this.buf + chunk.slice(Math.max(from, chunk.length - keep))).slice(-keep);
      return -1;
    }
    this.mode = "text";
    this.buf = "";
    return resume;
  }

  push(chunk: string): void {
    let i = 0;
    const len = chunk.length;
    while (i < len) {
      if (this.mode === "text") {
        const lt = chunk.indexOf("<", i);
        if (lt < 0) return;
        this.mode = "tag";
        this.buf = "";
        this.quote = "";
        i = lt + 1;
        continue;
      }

      if (this.mode === "comment" || this.mode === "pi" || this.mode === "cdata") {
        i = this.skipPast(chunk, i, TERMINATORS[this.mode]);
        if (i < 0) return;
        continue;
      }

      if (this.mode === "doctype") {
        const end = chunk.indexOf(">", i);
        if (end >= 0) {
          this.mode = "text";
          this.buf = "";
          i = end + 1;
        } else {
          return;
        }
        continue;
      }

      // mode === "tag"
      if (this.buf.length === 0 && !this.quote) {
        if (chunk[i] === "?") {
          this.mode = "pi";
          i += 1;
          continue;
        }
        if (chunk[i] === "!") {
          this.buf = "!";
          i += 1;
          continue;
        }
      } else if (this.buf.startsWith("!") && !this.quote) {
        this.buf += chunk[i];
        i += 1;
        if (this.buf === "!--") {
          this.mode = "comment";
          this.buf = "";
          continue;
        }
        if (this.buf === "![CDATA[") {
          this.mode = "cdata";
          this.buf = "";
          continue;
        }
        if (this.buf.length >= 8 || (this.buf.length === 2 && this.buf[1] !== "-" && this.buf[1] !== "[")) {
          if (this.buf.endsWith(">")) {
            this.mode = "text";
            this.buf = "";
          } else {
            this.mode = "doctype";
            this.buf = "";
          }
          continue;
        }
        continue;
      }

      // Fast-scan tag body while respecting quotes.
      if (this.quote) {
        const q = chunk.indexOf(this.quote, i);
        if (q < 0) {
          this.buf += chunk.slice(i);
          this.ensureBudget();
          return;
        }
        this.buf += chunk.slice(i, q + 1);
        this.ensureBudget();
        this.quote = "";
        i = q + 1;
        continue;
      }

      let j = i;
      while (j < len) {
        const ch = chunk.charCodeAt(j);
        if (ch === 34 || ch === 39 || ch === 62) break; // ", ', >
        j += 1;
      }
      if (j > i) {
        this.buf += chunk.slice(i, j);
        this.ensureBudget();
        i = j;
      }
      if (i >= len) return;

      const ch = chunk[i];
      if (ch === '"' || ch === "'") {
        this.quote = ch;
        this.buf += ch;
        this.ensureBudget();
        i += 1;
      } else {
        // ch === ">"
        const raw = this.buf.trim();
        this.buf = "";
        this.mode = "text";
        i += 1;
        if (!raw) throw new Error("This 3MF file has broken XML in it.");
        if (raw.startsWith("/")) {
          const fullName = raw.slice(1).trim();
          const colon = fullName.indexOf(":");
          this.onToken({ kind: "close", localName: colon >= 0 ? fullName.slice(colon + 1) : fullName, rawAttrs: "" });
        } else {
          const self = raw.endsWith("/");
          const body = self ? raw.slice(0, -1).trimEnd() : raw;
          let nameEnd = 0;
          while (nameEnd < body.length) {
            const code = body.charCodeAt(nameEnd);
            if (code === 32 || code === 10 || code === 13 || code === 9) break;
            nameEnd += 1;
          }
          const fullName = body.slice(0, nameEnd);
          if (!fullName) throw new Error("This 3MF file has broken XML in it.");
          const colon = fullName.indexOf(":");
          this.onToken({
            kind: self ? "self" : "open",
            localName: colon >= 0 ? fullName.slice(colon + 1) : fullName,
            rawAttrs: body.slice(nameEnd),
          });
        }
      }
    }
  }

  finish(): void {
    if (this.mode !== "text") {
      throw new Error("This 3MF file has broken XML in it.");
    }
  }
}

const ATTR_RE = /([A-Za-z0-9_.:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g;

function unescapeXml(value: string): string {
  if (!value.includes("&")) return value;
  return value.replace(/&(#x[\da-f]+|#\d+|amp|lt|gt|quot|apos);/gi, (whole, name: string) => {
    switch (name) {
      case "amp": return "&";
      case "lt": return "<";
      case "gt": return ">";
      case "quot": return '"';
      case "apos": return "'";
      default: {
        if (!name.startsWith("#")) return whole;
        const code = /^#x/i.test(name) ? Number.parseInt(name.slice(2), 16) : Number(name.slice(1));
        return Number.isFinite(code) && code <= 0x10ffff ? String.fromCodePoint(code) : whole;
      }
    }
  });
}

function readAttr(rawAttrs: string, targetLocal: string): string | null {
  ATTR_RE.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = ATTR_RE.exec(rawAttrs)) !== null) {
    const name = match[1];
    const colon = name.indexOf(":");
    const local = colon >= 0 ? name.slice(colon + 1) : name;
    if (local === targetLocal) {
      return unescapeXml(match[2] ?? match[3] ?? "");
    }
  }
  return null;
}

function parse3mfMatrix(text: string | null): { matrix: THREE.Matrix4; tx: number; ty: number } {
  const matrix = new THREE.Matrix4();
  if (!text) return { matrix, tx: 0, ty: 0 };
  const t = text.trim().split(/\s+/).map(Number);
  if (t.length !== 12 || !t.every(Number.isFinite)) return { matrix, tx: 0, ty: 0 };
  matrix.set(
    t[0], t[3], t[6], t[9],
    t[1], t[4], t[7], t[10],
    t[2], t[5], t[8], t[11],
    0, 0, 0, 1,
  );
  return { matrix, tx: t[9], ty: t[10] };
}

function normalizeModelPath(raw: string | null, fallbackFile: string): string {
  if (!raw) return fallbackFile;
  const trimmed = raw.trim().replace(/^\/+/, "");
  if (
    !trimmed ||
    trimmed.includes("\\") ||
    trimmed.split("/").some((part) => part === ".." || part === "__proto__" || part === "constructor")
  ) {
    throw new Error("Invalid file path in 3MF archive.");
  }
  return trimmed;
}

interface ComponentRef {
  file: string;
  objectId: string;
  matrix: THREE.Matrix4;
}

interface ModelObject {
  hasMesh: boolean;
  components: ComponentRef[];
}

interface BuildItem {
  file: string;
  objectId: string;
  matrix: THREE.Matrix4;
  tx: number;
  ty: number;
}

function streamXmlEntry(
  bytes: ArrayBuffer,
  entry: ZipEntry,
  maxRemaining: number,
  onToken: (token: XmlToken) => void,
  signal?: AbortSignal,
): number {
  const decoder = new TextDecoder();
  const scanner = new StreamingXmlScanner(onToken);
  const used = streamZipEntry(
    bytes,
    entry,
    maxRemaining,
    (chunk) => {
      scanner.push(decoder.decode(chunk, { stream: true }));
    },
    signal,
  );
  scanner.push(decoder.decode());
  scanner.finish();
  return used;
}

function poseLinearMatrix(pose: ModelPose): THREE.Matrix4 {
  const quat = new THREE.Quaternion().setFromEuler(new THREE.Euler(pose.rx, pose.ry, pose.rz));
  const scale = pose.scale ? new THREE.Vector3(pose.scale[0], pose.scale[1], pose.scale[2]) : new THREE.Vector3(1, 1, 1);
  return new THREE.Matrix4().compose(new THREE.Vector3(0, 0, 0), quat, scale);
}

interface MutableBox {
  minX: number;
  minY: number;
  minZ: number;
  maxX: number;
  maxY: number;
  maxZ: number;
}

function emptyMutableBox(): MutableBox {
  return {
    minX: Infinity,
    minY: Infinity,
    minZ: Infinity,
    maxX: -Infinity,
    maxY: -Infinity,
    maxZ: -Infinity,
  };
}

function freezeBox(box: MutableBox): StreamedBounds {
  return {
    min: [box.minX, box.minY, box.minZ],
    max: [box.maxX, box.maxY, box.maxZ],
  };
}

/** Stream a 3MF's XML structure and vertices in bounded chunks to compute exact
 * saved and posed bounding boxes without building a DOM or render mesh. */
export function stream3mfPlacement(
  bytes: ArrayBuffer,
  poses: ModelPose[],
  options: { maxBytes?: number; signal?: AbortSignal } = {},
): Streamed3mfPlacement {
  const maxBytes = options.maxBytes ?? STREAM_PLACEMENT_MAX;
  const signal = options.signal;
  signal?.throwIfAborted();

  const entries = readZipDirectory(bytes);
  const byName = new Map<string, ZipEntry>();
  let rootEntry: ZipEntry | undefined;
  let plateInfoEntry: ZipEntry | undefined;

  for (const entry of entries) {
    byName.set(entry.name, entry);
    if (isRootModelEntry(entry.name)) rootEntry = entry;
    if (entry.name === "Metadata/grokhub-plate.json" && entry.originalSize <= PLATE_INFO_MAX) {
      plateInfoEntry = entry;
    }
  }
  if (!rootEntry) throw new Error("The model has no renderable geometry.");

  let hasPlateInfo = false;
  if (plateInfoEntry) {
    try {
      const data = inflateZipEntryExact(bytes, plateInfoEntry, PLATE_INFO_MAX, signal);
      hasPlateInfo = plateInfo(JSON.parse(new TextDecoder().decode(data))) !== null;
    } catch {
      hasPlateInfo = false;
    }
  }

  // Pass 1: collect units, object component graph, and build items.
  const objectsByFile = new Map<string, Map<string, ModelObject>>();
  const buildItems: BuildItem[] = [];
  const queue: string[] = [rootEntry.name];
  const queued = new Set<string>([rootEntry.name]);
  let unitMm = 1;
  let pass1Used = 0;

  while (queue.length > 0) {
    signal?.throwIfAborted();
    const file = queue.shift()!;
    const entry = byName.get(file);
    if (!entry) continue;
    const isRoot = file === rootEntry.name;
    const fileObjects = new Map<string, ModelObject>();
    objectsByFile.set(file, fileObjects);

    let currentObject: ModelObject | null = null;
    let inBuild = false;
    let inComponents = false;
    let inMesh = false;
    let sawModelRoot = false;
    const stack: string[] = [];

    const used = streamXmlEntry(
      bytes,
      entry,
      maxBytes - pass1Used,
      (token) => {
        if (token.kind === "close") {
          const closed = stack.pop();
          if (closed === "object") currentObject = null;
          else if (closed === "build") inBuild = false;
          else if (closed === "components") inComponents = false;
          else if (closed === "mesh") inMesh = false;
          return;
        }

        const name = token.localName;
        if (!sawModelRoot && name === "model") {
          sawModelRoot = true;
          if (isRoot) {
            const unit = readAttr(token.rawAttrs, "unit") ?? "millimeter";
            const mm = THREE_MF_UNIT_MM[unit];
            if (mm === undefined) throw new Error(`This 3MF file has an unknown unit: ${unit}.`);
            unitMm = mm;
          }
        } else if (name === "object" && !currentObject) {
          const id = readAttr(token.rawAttrs, "id");
          if (id) {
            const obj: ModelObject = { hasMesh: false, components: [] };
            fileObjects.set(id, obj);
            if (token.kind === "open") currentObject = obj;
          }
        } else if (name === "mesh" && currentObject) {
          currentObject.hasMesh = true;
          if (token.kind === "open") inMesh = true;
        } else if (name === "components" && currentObject && !inMesh) {
          if (token.kind === "open") inComponents = true;
        } else if (name === "component" && currentObject && inComponents) {
          const objectId = readAttr(token.rawAttrs, "objectid");
          if (objectId) {
            const targetFile = normalizeModelPath(readAttr(token.rawAttrs, "path"), file);
            const { matrix } = parse3mfMatrix(readAttr(token.rawAttrs, "transform"));
            currentObject.components.push({ file: targetFile, objectId, matrix });
            if (!queued.has(targetFile) && byName.has(targetFile)) {
              queued.add(targetFile);
              queue.push(targetFile);
            }
          }
        } else if (isRoot && name === "build" && !currentObject) {
          if (token.kind === "open") inBuild = true;
        } else if (isRoot && name === "item" && inBuild) {
          const objectId = readAttr(token.rawAttrs, "objectid");
          if (objectId) {
            const targetFile = normalizeModelPath(readAttr(token.rawAttrs, "path"), file);
            const { matrix, tx, ty } = parse3mfMatrix(readAttr(token.rawAttrs, "transform"));
            buildItems.push({ file: targetFile, objectId, matrix, tx, ty });
            if (!queued.has(targetFile) && byName.has(targetFile)) {
              queued.add(targetFile);
              queue.push(targetFile);
            }
          }
        }

        if (token.kind === "open") stack.push(name);
      },
      signal,
    );
    pass1Used += used;
  }

  if (buildItems.length === 0) throw new Error("The model has no renderable geometry.");
  const isBedLayout = hasPlateInfo || !buildItems.every((item) => item.tx === 0 && item.ty === 0);

  // Resolve all reachable mesh instances into world-in-mm matrices.
  const scaleRoot = new THREE.Matrix4().makeScale(unitMm, unitMm, unitMm);
  const meshMatricesByFile = new Map<string, Map<string, THREE.Matrix4[]>>();
  let instanceCount = 0;

  const visit = (file: string, objectId: string, parentMatrix: THREE.Matrix4, path: Set<string>, depth: number): void => {
    if (depth > MAX_INSTANCE_DEPTH) throw new Error("This 3MF file is nested too deeply to measure safely.");
    const visitKey = `${file}\0${objectId}`;
    if (path.has(visitKey)) throw new Error("This 3MF file contains a circular object reference.");
    const obj = objectsByFile.get(file)?.get(objectId);
    if (!obj) return;
    if (obj.hasMesh) {
      instanceCount += 1;
      if (instanceCount > MAX_INSTANCES) throw new Error("This 3MF file has too many object instances to measure safely.");
      let byObj = meshMatricesByFile.get(file);
      if (!byObj) {
        byObj = new Map();
        meshMatricesByFile.set(file, byObj);
      }
      let list = byObj.get(objectId);
      if (!list) {
        list = [];
        byObj.set(objectId, list);
      }
      list.push(parentMatrix.clone());
    }
    if (obj.components.length > 0) {
      path.add(visitKey);
      for (const comp of obj.components) {
        const nextMatrix = parentMatrix.clone().multiply(comp.matrix);
        visit(comp.file, comp.objectId, nextMatrix, path, depth + 1);
      }
      path.delete(visitKey);
    }
  };

  for (const item of buildItems) {
    const itemWorld = scaleRoot.clone().multiply(item.matrix);
    visit(item.file, item.objectId, itemWorld, new Set(), 0);
  }
  if (instanceCount === 0) throw new Error("The model has no renderable geometry.");

  // Deduplicate requested linear poses (always including identity for savedBounds).
  const poseMatrices = new Map<string, THREE.Matrix4>();
  poseMatrices.set(IDENTITY_KEY, new THREE.Matrix4());
  for (const pose of poses) {
    const key = linearPoseKey(pose);
    if (!poseMatrices.has(key)) poseMatrices.set(key, poseLinearMatrix(pose));
  }

  const poseEntries = [...poseMatrices.entries()].map(([key, matrix]) => ({
    key,
    matrix,
    box: emptyMutableBox(),
  }));

  // Pass 2: stream vertices of each referenced model file and expand bounds directly.
  let vertexCount = 0;
  let pass2Used = 0;

  for (const [file, byObj] of meshMatricesByFile) {
    signal?.throwIfAborted();
    const entry = byName.get(file);
    if (!entry) continue;

    // Precompute combined affine matrices per objectId in this file.
    const combinedByObj = new Map<string, { box: MutableBox; elems: Float64Array }[]>();
    for (const [objectId, worldList] of byObj) {
      const targets: { box: MutableBox; elems: Float64Array }[] = [];
      for (const { matrix: poseMat, box } of poseEntries) {
        for (const worldMat of worldList) {
          const e = poseMat.clone().multiply(worldMat).elements;
          targets.push({
            box,
            elems: Float64Array.from([
              e[0], e[4], e[8], e[12],
              e[1], e[5], e[9], e[13],
              e[2], e[6], e[10], e[14],
            ]),
          });
        }
      }
      combinedByObj.set(objectId, targets);
    }

    let currentTargets: { box: MutableBox; elems: Float64Array }[] | null = null;
    let inMesh = false;
    let inVertices = false;
    const stack: string[] = [];

    const used = streamXmlEntry(
      bytes,
      entry,
      maxBytes - pass2Used,
      (token) => {
        if (token.kind === "close") {
          const closed = stack.pop();
          if (closed === "vertices") inVertices = false;
          else if (closed === "mesh") inMesh = false;
          else if (closed === "object") currentTargets = null;
          return;
        }
        const name = token.localName;
        if (name === "object" && token.kind === "open") {
          const id = readAttr(token.rawAttrs, "id");
          currentTargets = id ? (combinedByObj.get(id) ?? null) : null;
        } else if (name === "mesh" && currentTargets && token.kind === "open") {
          inMesh = true;
        } else if (name === "vertices" && inMesh && token.kind === "open") {
          inVertices = true;
        } else if (name === "vertex" && inVertices && currentTargets) {
          const xs = readAttr(token.rawAttrs, "x");
          const ys = readAttr(token.rawAttrs, "y");
          const zs = readAttr(token.rawAttrs, "z");
          if (xs === null || ys === null || zs === null) {
            throw new Error("The model has no renderable geometry.");
          }
          const px = Number(xs);
          const py = Number(ys);
          const pz = Number(zs);
          if (!Number.isFinite(px) || !Number.isFinite(py) || !Number.isFinite(pz)) {
            throw new Error("The model has no renderable geometry.");
          }
          vertexCount += 1;
          for (let i = 0; i < currentTargets.length; i++) {
            const target = currentTargets[i];
            const m = target.elems;
            const x = m[0] * px + m[1] * py + m[2] * pz + m[3];
            const y = m[4] * px + m[5] * py + m[6] * pz + m[7];
            const z = m[8] * px + m[9] * py + m[10] * pz + m[11];
            const b = target.box;
            if (x < b.minX) b.minX = x;
            if (y < b.minY) b.minY = y;
            if (z < b.minZ) b.minZ = z;
            if (x > b.maxX) b.maxX = x;
            if (y > b.maxY) b.maxY = y;
            if (z > b.maxZ) b.maxZ = z;
          }
        }
        if (token.kind === "open") stack.push(name);
      },
      signal,
    );
    pass2Used += used;
  }

  if (vertexCount === 0) throw new Error("The model has no renderable geometry.");

  const posedBounds: Record<string, StreamedBounds> = {};
  for (const { key, box } of poseEntries) {
    const sx = box.maxX - box.minX;
    const sy = box.maxY - box.minY;
    const sz = box.maxZ - box.minZ;
    if (![box.minX, box.minY, box.minZ, box.maxX, box.maxY, box.maxZ, sx, sy, sz].every(Number.isFinite) || Math.max(sx, sy, sz) <= 0) {
      throw new Error("The model has no renderable geometry.");
    }
    posedBounds[key] = freezeBox(box);
  }

  return {
    isBedLayout,
    hasPlateInfo,
    savedBounds: posedBounds[IDENTITY_KEY],
    posedBounds,
  };
}

function computePlacementOffset(
  placement: Streamed3mfPlacement,
  pose: ModelPose,
  volume: BuildVolume,
): { box: StreamedBounds; px: number; py: number; pz: number; linear: THREE.Matrix4 } | null {
  const key = linearPoseKey(pose);
  const box = placement.posedBounds[key] ?? (key === IDENTITY_KEY ? placement.savedBounds : undefined);
  if (!box) return null;
  const cx = (box.min[0] + box.max[0]) / 2;
  const cy = (box.min[1] + box.max[1]) / 2;
  const cz = (box.min[2] + box.max[2]) / 2;
  let px = -cx;
  let py = -cy;
  let pz = -cz + (box.max[2] - box.min[2]) / 2;
  if (placement.isBedLayout) {
    const saved = placement.savedBounds;
    const savedCx = (saved.min[0] + saved.max[0]) / 2;
    const savedCy = (saved.min[1] + saved.max[1]) / 2;
    px += savedCx - volume.min[0] - volume.size[0] / 2;
    py += savedCy - volume.min[1] - volume.size[1] / 2;
    if (placement.hasPlateInfo && !pose.dropToBed && pose.rx === 0 && pose.ry === 0 && pose.rz === 0) {
      pz += saved.min[2];
    }
  }
  if (pose.offset) {
    px += pose.offset[0];
    py += pose.offset[1];
    pz += pose.offset[2];
  }
  return { box, px, py, pz, linear: poseLinearMatrix(pose) };
}

/** Exact bed footprint matching `footprint(object, pose, volume)`. */
export function footprintFromStreamed(
  placement: Streamed3mfPlacement,
  pose: ModelPose,
  volume: BuildVolume,
): Footprint | null {
  const placed = computePlacementOffset(placement, pose, volume);
  if (!placed) return null;
  const { box, px, py, pz } = placed;
  return {
    min: [box.min[0] + px, box.min[1] + py, box.min[2] + pz],
    max: [box.max[0] + px, box.max[1] + py, box.max[2] + pz],
  };
}

/** Exact row-vector 3MF transform matching `bedMatrix(object, pose, volume)`. */
export function bedMatrixFromStreamed(
  placement: Streamed3mfPlacement,
  pose: ModelPose,
  volume: BuildVolume,
): number[] | null {
  const placed = computePlacementOffset(placement, pose, volume);
  if (!placed) return null;
  const { px, py, pz, linear } = placed;
  const m = linear.clone().setPosition(px, py, pz).premultiply(
    new THREE.Matrix4().makeTranslation(volume.min[0] + volume.size[0] / 2, volume.min[1] + volume.size[1] / 2, 0),
  );
  const e = m.elements;
  return [e[0], e[1], e[2], e[4], e[5], e[6], e[8], e[9], e[10], e[12], e[13], e[14]];
}

/** Measure skipped-model bounds off the main thread when Workers exist.
 * Transfers `bytes` and returns the same buffer as `source` for reuse. */
export async function measure3mfPlacement(
  bytes: ArrayBuffer,
  poses: ModelPose[],
  signal?: AbortSignal,
): Promise<{ placement: Streamed3mfPlacement; source: ArrayBuffer }> {
  signal?.throwIfAborted();
  if (typeof Worker !== "undefined") {
    const worker = new Worker(new URL("./mesh.worker.ts", import.meta.url), { type: "module" });
    return await new Promise<{ placement: Streamed3mfPlacement; source: ArrayBuffer }>((resolve, reject) => {
      const settle = (done: () => void) => {
        signal?.removeEventListener("abort", abort);
        worker.onmessage = null;
        worker.onerror = null;
        worker.terminate();
        done();
      };
      const abort = () => settle(() => reject(signal?.reason as Error));
      signal?.addEventListener("abort", abort, { once: true });
      worker.onmessage = (event: MessageEvent<{ kind: string; placement?: Streamed3mfPlacement; bytes?: ArrayBuffer; text?: string }>) => {
        const reply = event.data;
        if (reply.kind === "measured" && reply.placement && reply.bytes) {
          settle(() => resolve({ placement: reply.placement!, source: reply.bytes! }));
        } else if (reply.kind === "failed") {
          settle(() => reject(new Error(reply.text ?? "Couldn't measure this 3MF file.")));
        } else {
          settle(() => reject(new Error(`Unknown reply: ${reply.kind}`)));
        }
      };
      worker.onerror = (event) => settle(() => reject(new Error(event.message || "The model reader stopped working.")));
      worker.postMessage({ kind: "measure-3mf", bytes, poses }, [bytes]);
    });
  }
  const placement = stream3mfPlacement(bytes, poses, { signal });
  return { placement, source: bytes };
}
