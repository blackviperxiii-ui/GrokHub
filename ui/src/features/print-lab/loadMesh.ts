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

/** Inspect the directory without inflating any entry. The preview loader
 * inflates ZIP contents in memory, so the compressed file cap alone is
 * insufficient for an untrusted 3MF attachment. */
export function check3mfArchive(bytes: ArrayBuffer) {
  if (bytes.byteLength < 22) throw new Error("Invalid 3MF archive.");
  let entries = 0;
  let expanded = 0;
  unzipSync(new Uint8Array(bytes), {
    filter: (entry) => {
      entries += 1;
      expanded += entry.originalSize;
      if (entries > 2048 || expanded > 128 * 1024 * 1024) {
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
 * caller owns it and hands it to `disposeMesh`. */
export async function loadMesh(format: ModelFormat, bytes: ArrayBuffer): Promise<THREE.Object3D> {
  const object = await parseMesh(format, bytes);
  const { x, y, z } = meshSizeMm(object);
  if (![x, y, z].every(Number.isFinite) || Math.max(x, y, z) <= 0) {
    disposeMesh(object);
    throw new Error("The model has no renderable geometry.");
  }
  return object;
}

async function parseMesh(format: ModelFormat, bytes: ArrayBuffer): Promise<THREE.Object3D> {
  // A chat model is untrusted data. GLB may refer to external buffers or textures.
  // Only self-contained model bytes, embedded data and loader-owned blobs are allowed.
  const manager = new THREE.LoadingManager();
  manager.setURLModifier((url) => {
    if (/^(blob:|data:)/i.test(url)) return url;
    throw new Error("External model resources are not allowed in previews.");
  });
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
      check3mfArchive(bytes);
      const unitMm = threeMfUnitMm(bytes);
      const root = new ThreeMFLoader(manager).parse(bytes);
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

/** Bounds from the points themselves. By default Three.js turns each part's own
 * box, which makes a part saved at an angle look bigger than it is. */
export function boundsMm(object: THREE.Object3D): THREE.Box3 {
  return new THREE.Box3().setFromObject(object, true);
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
  });
}
