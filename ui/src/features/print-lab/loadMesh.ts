import * as THREE from "three";
import { ThreeMFLoader } from "three/examples/jsm/loaders/3MFLoader.js";
import { GLTFLoader } from "three/examples/jsm/loaders/GLTFLoader.js";
import { OBJLoader } from "three/examples/jsm/loaders/OBJLoader.js";
import { STLLoader } from "three/examples/jsm/loaders/STLLoader.js";
import type { ModelFormat } from "./decode";

function meshFromGeometry(geometry: THREE.BufferGeometry): THREE.Mesh {
  geometry.computeVertexNormals();
  return new THREE.Mesh(geometry, new THREE.MeshStandardMaterial({ color: 0xc8ccd0, metalness: 0.1, roughness: 0.6 }));
}

function firstMesh(root: THREE.Object3D): THREE.Object3D {
  let found: THREE.Mesh | null = null;
  root.traverse((child) => {
    if (!found && child instanceof THREE.Mesh) found = child;
  });
  return found ?? root;
}

export async function loadMesh(format: ModelFormat, bytes: ArrayBuffer, whole = false): Promise<THREE.Object3D> {
  // A chat model is untrusted data. GLB may refer to external buffers or textures.
  // Only self-contained model bytes, embedded data and loader-owned blobs are allowed.
  const manager = new THREE.LoadingManager();
  manager.setURLModifier((url) => {
    if (/^(blob:|data:)/i.test(url)) return url;
    throw new Error("External model resources are not allowed in previews.");
  });
  const pick = (root: THREE.Object3D) => whole ? root : firstMesh(root);
  switch (format) {
    case "stl": {
      const geometry = new STLLoader().parse(bytes);
      return meshFromGeometry(geometry);
    }
    case "obj": {
      const text = new TextDecoder().decode(bytes);
      return pick(new OBJLoader(manager).parse(text));
    }
    case "3mf": {
      return pick(new ThreeMFLoader(manager).parse(bytes));
    }
    case "glb": {
      const gltf = await new GLTFLoader(manager).parseAsync(bytes, "");
      return pick(gltf.scene);
    }
    default: {
      const _exhaustive: never = format;
      throw new Error(`Unsupported format: ${_exhaustive}`);
    }
  }
}

export function meshSizeMm(object: THREE.Object3D): { x: number; y: number; z: number } {
  const box = new THREE.Box3().setFromObject(object);
  const size = new THREE.Vector3();
  box.getSize(size);
  return { x: size.x, y: size.y, z: size.z };
}

/** Preview instances own their parsed resources. Drop them when a model closes. */
export function disposeMesh(root: THREE.Object3D) {
  root.traverse((child) => {
    if (!(child instanceof THREE.Mesh)) return;
    child.geometry.dispose();
    for (const material of Array.isArray(child.material) ? child.material : [child.material]) {
      for (const value of Object.values(material)) if (value instanceof THREE.Texture) value.dispose();
      material.dispose();
    }
  });
}
