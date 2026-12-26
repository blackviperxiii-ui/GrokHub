import * as THREE from "three";
import { ThreeMFLoader } from "three/examples/jsm/loaders/3MFLoader.js";
import { GLTFLoader } from "three/examples/jsm/loaders/GLTFLoader.js";
import { OBJLoader } from "three/examples/jsm/loaders/OBJLoader.js";
import { STLLoader } from "three/examples/jsm/loaders/STLLoader.js";
import { unzipSync } from "three/examples/jsm/libs/fflate.module.js";
import type { ModelFormat } from "./decode";

function meshFromGeometry(geometry: THREE.BufferGeometry): THREE.Mesh {
  geometry.computeVertexNormals();
  return new THREE.Mesh(geometry, new THREE.MeshStandardMaterial({ color: 0xc8ccd0, metalness: 0.1, roughness: 0.6 }));
}

/** A 3MF whose build items have a place on the bed, measured in mm from its
 * front left corner. Each child is one build item. */
export class BedLayout extends THREE.Group {}

function threeMfModel(root: THREE.Group): THREE.Group {
  // A CAD export leaves its items at the origin. That is no choice of bed position.
  if (root.children.every((item) => item.position.x === 0 && item.position.y === 0)) return root;
  return new BedLayout().add(...root.children);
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
      return threeMfModel(new ThreeMFLoader(manager).parse(bytes));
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
