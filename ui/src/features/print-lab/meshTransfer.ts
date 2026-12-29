import * as THREE from "three";
import { BedLayout } from "./loadMesh";

interface PackedAttribute {
  name: string;
  array: THREE.TypedArray;
  itemSize: number;
  normalized: boolean;
}

interface PackedGeometry {
  uuid: string;
  attributes: PackedAttribute[];
  index: PackedAttribute | null;
  groups: THREE.BufferGeometry["groups"];
  /** Worked out here, or the first frame would walk every point for it. */
  sphere: { center: [number, number, number]; radius: number } | null;
}

/** A model on its way between a worker and the page. The points travel as they
 * are, so handing them over copies nothing. */
export interface PackedMesh {
  scene: unknown;
  geometries: PackedGeometry[];
  bed: boolean;
}

const PLAIN = new Set(["Object3D", "Group", "Mesh", "Line", "LineSegments", "LineLoop", "Points", "PerspectiveCamera", "OrthographicCamera"]);
type Drawn = THREE.Object3D & { geometry: THREE.BufferGeometry; material: THREE.Material | THREE.Material[] };

function drawn(object: THREE.Object3D): object is Drawn {
  return object instanceof THREE.Mesh || object instanceof THREE.Line || object instanceof THREE.Points;
}

/** Whether a model survives the trip. Pictures, bones and shape keys don't. */
function plain(root: THREE.Object3D): boolean {
  let ok = true;
  root.traverse((child) => {
    if (!PLAIN.has(child.type) || child instanceof THREE.SkinnedMesh) ok = false;
    if (!drawn(child)) return;
    if (Object.keys(child.geometry.morphAttributes).length > 0) ok = false;
    for (const material of [child.material].flat()) {
      if (material instanceof THREE.ShaderMaterial) ok = false;
      if (Object.values(material).some((value) => value instanceof THREE.Texture)) ok = false;
    }
  });
  return ok;
}

/** Take a freshly parsed model apart, or return null when the page has to parse
 * it itself. The model given is used up. */
export function packMesh(root: THREE.Object3D): { packed: PackedMesh; transfer: ArrayBuffer[] } | null {
  if (!plain(root)) return null;
  const buffers = new Set<ArrayBuffer>();
  const pack = (name: string, attribute: THREE.BufferAttribute | THREE.InterleavedBufferAttribute): PackedAttribute => {
    const flat = attribute instanceof THREE.InterleavedBufferAttribute ? attribute.clone() as unknown as THREE.BufferAttribute : attribute;
    let array = flat.array;
    // Part of a bigger buffer, or one that another attribute already sends.
    if (!(array.buffer instanceof ArrayBuffer) || array.byteLength !== array.buffer.byteLength || buffers.has(array.buffer)) {
      array = array.slice();
    }
    buffers.add(array.buffer as ArrayBuffer);
    return { name, array, itemSize: flat.itemSize, normalized: flat.normalized };
  };
  const geometries = new Map<string, PackedGeometry>();
  root.traverse((child) => {
    if (!drawn(child)) return;
    const { geometry } = child;
    if (!geometries.has(geometry.uuid)) {
      geometry.computeBoundingSphere();
      const sphere = geometry.boundingSphere;
      geometries.set(geometry.uuid, {
        uuid: geometry.uuid,
        attributes: Object.entries(geometry.attributes).map(([name, attribute]) => pack(name, attribute)),
        index: geometry.index && pack("index", geometry.index),
        groups: geometry.groups,
        sphere: sphere && { center: sphere.center.toArray(), radius: sphere.radius },
      });
    }
    // The JSON below would spell out every point, so it gets an empty stand-in.
    const empty = new THREE.BufferGeometry();
    empty.uuid = geometry.uuid;
    child.geometry = empty;
  });
  return {
    packed: { scene: root.toJSON(), geometries: [...geometries.values()], bed: root instanceof BedLayout },
    transfer: [...buffers],
  };
}

function attribute({ array, itemSize, normalized }: PackedAttribute): THREE.BufferAttribute {
  return new THREE.BufferAttribute(array, itemSize, normalized);
}

/** Put a model from `packMesh` back together. */
export function unpackMesh({ scene, geometries, bed }: PackedMesh): THREE.Object3D {
  const packed = new Map(geometries.map((g) => [g.uuid, g]));
  let root = new THREE.ObjectLoader().parse(scene as never);
  const filled = new Set<THREE.BufferGeometry>();
  root.traverse((child) => {
    if (!drawn(child) || filled.has(child.geometry)) return;
    filled.add(child.geometry);
    const from = packed.get(child.geometry.uuid);
    if (!from) return;
    for (const item of from.attributes) child.geometry.setAttribute(item.name, attribute(item));
    if (from.index) child.geometry.setIndex(attribute(from.index));
    child.geometry.groups = from.groups;
    if (from.sphere) child.geometry.boundingSphere = new THREE.Sphere(new THREE.Vector3(...from.sphere.center), from.sphere.radius);
  });
  if (bed) {
    const layout = new BedLayout().add(...root.children);
    layout.scale.copy(root.scale);
    layout.userData = root.userData;
    root = layout;
  }
  return root;
}
