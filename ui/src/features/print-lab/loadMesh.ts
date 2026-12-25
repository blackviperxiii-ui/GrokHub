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

export async function loadMesh(format: ModelFormat, bytes: ArrayBuffer): Promise<THREE.Object3D> {
  switch (format) {
    case "stl": {
      const geometry = new STLLoader().parse(bytes);
      return meshFromGeometry(geometry);
    }
    case "obj": {
      const text = new TextDecoder().decode(bytes);
      return firstMesh(new OBJLoader().parse(text));
    }
    case "3mf": {
      return firstMesh(new ThreeMFLoader().parse(bytes));
    }
    case "glb": {
      const gltf = await new GLTFLoader().parseAsync(bytes, "");
      return firstMesh(gltf.scene);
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
