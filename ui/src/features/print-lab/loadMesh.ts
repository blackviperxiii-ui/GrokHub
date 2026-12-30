import * as THREE from "three";
import { ThreeMFLoader } from "three/examples/jsm/loaders/3MFLoader.js";
import { GLTFLoader } from "three/examples/jsm/loaders/GLTFLoader.js";
import { OBJLoader } from "three/examples/jsm/loaders/OBJLoader.js";
import { STLLoader } from "three/examples/jsm/loaders/STLLoader.js";
import { unzipSync } from "three/examples/jsm/libs/fflate.module.js";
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
const UNIT_MM: Record<string, number | undefined> = {
  micron: 0.001,
  millimeter: 1,
  centimeter: 10,
  inch: 25.4,
  foot: 304.8,
  meter: 1000,
};

/** The first element of a 3MF model file, with its attributes. It steps over
 * comments, so a model element quoted in one doesn't count. */
const ROOT_MODEL = /^\s*(?:<\?(?:(?!\?>)[\s\S])*\?>\s*|<!DOCTYPE[^>]*>\s*|<!--(?:(?!-->)[\s\S])*-->\s*)*<(?:\w+:)?model(\s[^>]*)>/;

/** Millimeters in the unit of a 3MF. The Three.js loader leaves its unit out. */
function threeMfUnitMm(bytes: ArrayBuffer): number {
  // The loader builds the last of these, so that one's unit counts.
  const main = Object.values(unzipSync(new Uint8Array(bytes), { filter: ({ name }) => /^3D\/[^/]*\.model$/.test(name) })).at(-1);
  const attributes = ROOT_MODEL.exec(new TextDecoder().decode(main))?.[1] ?? "";
  const unit = /\sunit\s*=\s*["']([^"']*)["']/.exec(attributes)?.[1] ?? "millimeter";
  const mm = UNIT_MM[unit];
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

/** Whether a 3MF says which filament each of its parts uses. */
export function hasOwnFilaments(bytes: ArrayBuffer): boolean {
  let found = false;
  unzipSync(new Uint8Array(bytes), {
    filter: ({ name }) => {
      if (name === "Metadata/model_settings.config") found = true;
      return false;
    },
  });
  return found;
}

/** Whether faces of a 3MF are painted with their own filaments. */
export function isPainted(bytes: ArrayBuffer): boolean {
  const models = unzipSync(new Uint8Array(bytes), { filter: ({ name }) => name.endsWith(".model") });
  return Object.values(models).some((model) => new TextDecoder().decode(model).includes("paint_color="));
}

function threeMfPlateInfo(bytes: ArrayBuffer): PlateInfo | null {
  const entry = unzipSync(new Uint8Array(bytes), {
    filter: ({ name, originalSize }) => name === "Metadata/grokhub-plate.json" && originalSize <= 64 * 1024,
  })["Metadata/grokhub-plate.json"];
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
function restorePlateMatrices(root: THREE.Group, bytes: ArrayBuffer): void {
  const main = Object.values(unzipSync(new Uint8Array(bytes), { filter: ({ name }) => /^3D\/[^/]*\.model$/.test(name) })).at(-1);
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

/** How much a 3MF may unpack to on the page itself. */
const ARCHIVE_MAX = 128 * 1024 * 1024;

/** Inspect the directory without inflating any entry. The preview loader
 * inflates ZIP contents in memory, so the compressed file cap alone is
 * insufficient for an untrusted 3MF attachment. */
export function check3mfArchive(bytes: ArrayBuffer, max = ARCHIVE_MAX) {
  if (bytes.byteLength < 22) throw new Error("Invalid 3MF archive.");
  let entries = 0;
  let expanded = 0;
  unzipSync(new Uint8Array(bytes), {
    filter: (entry) => {
      entries += 1;
      expanded += entry.originalSize;
      if (entries > 2048 || expanded > max) {
        throw new Error("3MF archive is too large to preview safely.");
      }
      if (entry.name.startsWith("/") || entry.name.includes("\\") ||
          entry.name.split("/").some((part) => part === ".." || part === "__proto__" || part === "constructor")) {
        throw new Error("Invalid file path in 3MF archive.");
      }
      return false;
    },
  });
}

/** Parse every part of a model into an object with a real, finite size. The
 * caller owns it and hands it to `disposeMesh`. `archiveMax` is how much a 3MF
 * may unpack to. */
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
      check3mfArchive(bytes, archiveMax);
      const unitMm = threeMfUnitMm(bytes);
      const root = new ThreeMFLoader(manager).parse(bytes);
      await pictures;
      const info = threeMfPlateInfo(bytes);
      if (info) restorePlateMatrices(root, bytes);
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
