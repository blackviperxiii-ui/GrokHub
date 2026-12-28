import { Canvas, useFrame, useThree, type ThreeEvent } from "@react-three/fiber";
import { useEffect, useMemo, useRef } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { Brush, Evaluator, INTERSECTION } from "three-bvh-csg";
import { BedLayout, boundsMm, meshSizeMm } from "./loadMesh";
import { DEFAULT_BUILD_VOLUME, fitsBuildVolume, isOnBed, K2_PLUS_VOLUME_MM, type BoundsMm, type BuildVolume as PrinterVolume } from "./volume";
import { plateInfo, type Vec3 } from "./plateApi";

export interface ModelPose {
  rx: number;
  ry: number;
  rz: number;
  /** Millimetres from the model's initial placement. */
  offset?: Vec3;
  /** Scale along the model's own axes, applied before rotation. */
  scale?: Vec3;
  /** Put a saved copy back on the bed even when its rotation stays the same. */
  dropToBed?: boolean;
}

function Controls() {
  const { camera, gl } = useThree();
  const ref = useRef<OrbitControls | null>(null);
  useEffect(() => {
    const controls = new OrbitControls(camera, gl.domElement);
    controls.enableDamping = true;
    ref.current = controls;
    return () => {
      ref.current = null;
      controls.dispose();
    };
  }, [camera, gl]);
  useFrame(() => {
    ref.current?.update();
  });
  return null;
}

function BuildVolume({ volume }: { volume: PrinterVolume }) {
  return (
    <mesh position={[0, 0, volume.size[2] / 2]}>
      <boxGeometry args={volume.size} />
      <meshBasicMaterial color="#4c8dff" wireframe transparent opacity={0.45} />
    </mesh>
  );
}

/** The model as shown: turned by `pose`, then set down on the middle of the bed,
 * or where its file puts it for a `BedLayout`. `centered` centers it on the
 * origin instead. It shares geometry and materials with `object`, so only
 * `object` needs disposing. */
export function placeModel(object: THREE.Object3D, pose: ModelPose, centered = false, volume: PrinterVolume = DEFAULT_BUILD_VOLUME): THREE.Group {
  const placed = new THREE.Group();
  placed.add(object.clone(true));
  placed.rotation.set(pose.rx, pose.ry, pose.rz);
  if (pose.scale) placed.scale.set(...pose.scale);
  const box = boundsMm(placed);
  placed.position.sub(box.getCenter(new THREE.Vector3()));
  if (!centered) {
    placed.position.z += (box.max.z - box.min.z) / 2;
    if (object instanceof BedLayout) {
      const savedBounds = boundsMm(object);
      const saved = savedBounds.getCenter(new THREE.Vector3());
      placed.position.x += saved.x - volume.min[0] - volume.size[0] / 2;
      placed.position.y += saved.y - volume.min[1] - volume.size[1] / 2;
      // Keep a saved copy's height until it is turned again.
      if (plateInfo(object.userData.plate) && !pose.dropToBed && pose.rx === 0 && pose.ry === 0 && pose.rz === 0) {
        placed.position.z += savedBounds.min.z;
      }
    }
    if (pose.offset) placed.position.add(new THREE.Vector3(...pose.offset));
  }
  placed.updateMatrixWorld(true);
  return placed;
}

interface TrianglePart {
  mesh: THREE.Mesh;
  matrix: THREE.Matrix4;
}

function triangleParts(root: THREE.Object3D): TrianglePart[] {
  root.updateMatrixWorld(true);
  const parts: TrianglePart[] = [];
  root.traverse((child) => {
    if (!(child instanceof THREE.Mesh) || !child.geometry.getAttribute("position")) return;
    if (child instanceof THREE.InstancedMesh) {
      for (let i = 0; i < child.count; i++) {
        const instance = new THREE.Matrix4();
        child.getMatrixAt(i, instance);
        parts.push({ mesh: child, matrix: child.matrixWorld.clone().multiply(instance) });
      }
    } else {
      parts.push({ mesh: child, matrix: child.matrixWorld.clone() });
    }
  });
  return parts;
}

function triangle(mesh: THREE.Mesh, matrix: THREE.Matrix4, indices: [number, number, number]): [THREE.Vector3, THREE.Vector3, THREE.Vector3] {
  const position = mesh.geometry.getAttribute("position");
  const point = (i: number) => new THREE.Vector3().fromBufferAttribute(position, i).applyMatrix4(matrix);
  return [point(indices[0]), point(indices[1]), point(indices[2])];
}

function normalOf(points: [THREE.Vector3, THREE.Vector3, THREE.Vector3], matrix: THREE.Matrix4): THREE.Vector3 {
  const [a, b, c] = points;
  const normal = new THREE.Vector3().subVectors(b, a).cross(new THREE.Vector3().subVectors(c, a));
  return matrix.determinant() < 0 ? normal.negate() : normal;
}

function* triangles(root: THREE.Object3D): Generator<{ points: [THREE.Vector3, THREE.Vector3, THREE.Vector3]; normal: THREE.Vector3 }> {
  for (const { mesh, matrix } of triangleParts(root)) {
    const index = mesh.geometry.index;
    const count = index ? index.count : mesh.geometry.getAttribute("position").count;
    for (let i = 0; i + 2 < count; i += 3) {
      const at = (j: number) => index ? index.getX(j) : j;
      const points = triangle(mesh, matrix, [at(i), at(i + 1), at(i + 2)]);
      yield { points, normal: normalOf(points, matrix) };
    }
  }
}

/** The clicked triangle's outward normal, in the current view's coordinates. */
export function clickedFaceNormal(hit: Pick<THREE.Intersection, "object" | "face" | "instanceId">): Vec3 | null {
  const { object, face } = hit;
  if (!(object instanceof THREE.Mesh) || !face) return null;
  object.updateMatrixWorld(true);
  const matrix = object.matrixWorld.clone();
  if (object instanceof THREE.InstancedMesh && hit.instanceId !== undefined) {
    const instance = new THREE.Matrix4();
    object.getMatrixAt(hit.instanceId, instance);
    matrix.multiply(instance);
  }
  const normal = normalOf(triangle(object, matrix, [face.a, face.b, face.c]), matrix);
  if (normal.lengthSq() === 0) return null;
  return normal.normalize().toArray();
}

/** The largest distinct face directions, for choosing a face with the keyboard. */
export function faceDirections(object: THREE.Object3D): { normal: Vec3; area: number }[] {
  const faces = new Map<string, { normal: Vec3; area: number }>();
  for (const { normal } of triangles(object)) {
    const length = normal.length();
    if (length === 0) continue;
    const unit = normal.divideScalar(length);
    const key = unit.toArray().map((v) => (Math.round(v * 1000) / 1000 + 0).toString()).join(",");
    const found = faces.get(key);
    if (found) found.area += length / 2;
    else faces.set(key, { normal: unit.toArray(), area: length / 2 });
  }
  return [...faces.values()].sort((a, b) => b.area - a.area).slice(0, 24);
}

/** Turn the model so the given world-space face normal points down, and put it on the bed. */
export function layOnFace(pose: ModelPose, normal: Vec3): ModelPose {
  const n = new THREE.Vector3(...normal);
  if (n.lengthSq() === 0) return pose;
  const turn = new THREE.Quaternion().setFromUnitVectors(n.normalize(), new THREE.Vector3(0, 0, -1));
  const current = new THREE.Quaternion().setFromEuler(new THREE.Euler(pose.rx, pose.ry, pose.rz));
  const euler = new THREE.Euler().setFromQuaternion(turn.multiply(current), "XYZ");
  return {
    ...pose,
    rx: euler.x,
    ry: euler.y,
    rz: euler.z,
    dropToBed: true,
    ...(pose.offset ? { offset: [pose.offset[0], pose.offset[1], 0] as Vec3 } : {}),
  };
}

/** World normal of a face given in the source model's coordinates. */
export function posedFaceNormal(object: THREE.Object3D, pose: ModelPose, normal: Vec3): Vec3 {
  const placed = placeModel(object, pose);
  return new THREE.Vector3(...normal).applyMatrix3(new THREE.Matrix3().getNormalMatrix(placed.matrixWorld)).normalize().toArray();
}

export { boundsMm, meshSizeMm };

export function bedCenterOffset(object: THREE.Object3D, pose: ModelPose, volume: PrinterVolume = DEFAULT_BUILD_VOLUME): Vec3 {
  return boundsMm(placeModel(object, pose, false, volume)).getCenter(new THREE.Vector3()).toArray();
}

/** Row-vector 3MF transform from the source model, in mm, to the printer bed. */
export function bedMatrix(object: THREE.Object3D, pose: ModelPose, volume: PrinterVolume = DEFAULT_BUILD_VOLUME): number[] {
  const placed = placeModel(object, pose, false, volume);
  const m = placed.matrixWorld.clone().premultiply(
    new THREE.Matrix4().makeTranslation(volume.min[0] + volume.size[0] / 2, volume.min[1] + volume.size[1] / 2, 0),
  );
  const e = m.elements;
  return [e[0], e[1], e[2], e[4], e[5], e[6], e[8], e[9], e[10], e[12], e[13], e[14]];
}

/** Binary STL of the transformed OBJ or GLB, already in bed coordinates. */
export function renderedStl(object: THREE.Object3D, pose: ModelPose, volume: PrinterVolume = DEFAULT_BUILD_VOLUME): string {
  const placed = placeModel(object, pose, false, volume);
  placed.position.x += volume.min[0] + volume.size[0] / 2;
  placed.position.y += volume.min[1] + volume.size[1] / 2;
  let count = 0;
  for (const { mesh } of triangleParts(placed)) {
    count += Math.floor((mesh.geometry.index?.count ?? mesh.geometry.getAttribute("position").count) / 3);
  }
  const length = 84 + count * 50;
  if (length > 32 * 1024 * 1024) throw new Error("The transformed model is over 32 MiB.");
  const bytes = new Uint8Array(length);
  const view = new DataView(bytes.buffer);
  view.setUint32(80, count, true);
  let at = 84;
  for (const { points, normal } of triangles(placed)) {
    if (normal.lengthSq() > 0) normal.normalize();
    for (const v of [normal, ...points]) {
      view.setFloat32(at, v.x, true);
      view.setFloat32(at + 4, v.y, true);
      view.setFloat32(at + 8, v.z, true);
      at += 12;
    }
    at += 2;
  }
  let binary = "";
  for (let i = 0; i < bytes.length; i += 8192) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
  }
  return btoa(binary);
}

function ModelMesh({ object, pose, centered = false, volume, onFace }: {
  object: THREE.Object3D;
  pose: ModelPose;
  centered?: boolean;
  volume: PrinterVolume;
  onFace?: (normal: Vec3) => void;
}) {
  const placed = useMemo(() => placeModel(object, pose, centered, volume), [object, pose, centered, volume]);
  return (
    <primitive
      key={placed.uuid}
      object={placed}
      onClick={(event: ThreeEvent<MouseEvent>) => {
        // Dragging the view to orbit must not choose a face.
        if (!onFace || event.delta > 4) return;
        event.stopPropagation();
        const normal = clickedFaceNormal(event);
        if (normal) onFace(normal);
      }}
    />
  );
}

/** Cutting a denser mesh than this on every turn would freeze the page. */
const MAX_CUT_TRIANGLES = 100_000;

/** Longest side, in mm, of the biggest piece of the placed model that is inside
 * the build volume: 0 when no piece is, null when it can't be worked out. */
export function fitBrushVolume(object: THREE.Object3D, pose: ModelPose, printer: PrinterVolume = DEFAULT_BUILD_VOLUME): number | null {
  const made: THREE.BufferGeometry[] = [];
  const brush = (geometry: THREE.BufferGeometry) => {
    made.push(geometry);
    return new Brush(geometry);
  };
  try {
    const parts: { geometry: THREE.BufferGeometry; at: THREE.Matrix4 }[] = [];
    placeModel(object, pose, false, printer).traverse((child) => {
      if (child instanceof THREE.Mesh) parts.push({ geometry: child.geometry, at: child.matrixWorld });
    });
    const triangles = parts.reduce((sum, { geometry }) => sum + (geometry.index ?? geometry.attributes.position).count / 3, 0);
    if (parts.length === 0 || triangles > MAX_CUT_TRIANGLES) return null;
    const volume = brush(new THREE.BoxGeometry(...printer.size));
    volume.position.set(0, 0, printer.size[2] / 2);
    volume.updateMatrixWorld();
    const evaluator = new Evaluator();
    evaluator.useGroups = false;
    // By default it also wants uv, and throws for a model without it, such as any STL.
    evaluator.attributes = ["position"];
    let longest = 0;
    for (const { geometry, at } of parts) {
      const part = brush(geometry.clone());
      part.geometry.applyMatrix4(at);
      part.updateMatrixWorld();
      const hit = evaluator.evaluate(part, volume, INTERSECTION);
      made.push(hit.geometry);
      const { x, y, z } = meshSizeMm(hit);
      longest = Math.max(longest, x, y, z);
    }
    return longest;
  } catch {
    return null;
  } finally {
    for (const geometry of made) geometry.dispose();
  }
}

export type FitVerdict = "fits" | "off-bed" | "too-big" | "outside";

/** Size and build-volume verdict for the whole model as it stands on the bed. */
export function checkFit(object: THREE.Object3D, pose: ModelPose, printer: PrinterVolume = DEFAULT_BUILD_VOLUME): { size: BoundsMm; verdict: FitVerdict } {
  const placed = placeModel(object, pose, false, printer);
  const size = meshSizeMm(placed);
  const { min, max } = boundsMm(placed);
  const [x, y, z] = printer.size;
  const cube = x === K2_PLUS_VOLUME_MM && y === x && z === x;
  const eps = 0.001;
  const fits = (s: BoundsMm) => cube ? fitsBuildVolume(s) : s.x <= x + eps && s.y <= y + eps && s.z <= z + eps;
  const onBed = cube ? isOnBed(min, max) : min.x >= -x / 2 - eps && max.x <= x / 2 + eps && min.y >= -y / 2 - eps && max.y <= y / 2 + eps;
  if (fits(size) && onBed && min.z >= -eps && max.z <= z + eps) return { size, verdict: "fits" };
  // Build items can be moved one by one, so a layout is too big only when one of them is.
  if (object instanceof BedLayout && placed.children[0].children.every((item) => fits(meshSizeMm(item)))) {
    return { size, verdict: "off-bed" };
  }
  const outside = max.x < -x / 2 || min.x > x / 2 || max.y < -y / 2 || min.y > y / 2 || max.z < 0 || min.z > z;
  if (outside) return { size, verdict: "outside" };
  if (fits(size)) return { size, verdict: "off-bed" };
  return { size, verdict: fitBrushVolume(object, pose, printer) === 0 ? "outside" : "too-big" };
}

export function ViewportScene({ object, pose, artifact = false, volume = DEFAULT_BUILD_VOLUME, onFace }: {
  object: THREE.Object3D;
  pose: ModelPose;
  artifact?: boolean;
  volume?: PrinterVolume;
  onFace?: (normal: Vec3) => void;
}) {
  const radius = useMemo(() => Math.max(0.01, new THREE.Box3().setFromObject(object).getBoundingSphere(new THREE.Sphere()).radius), [object]);
  const distance = artifact ? radius * 3.4 : 420;
  const [x, y] = volume.size;
  return (
    <Canvas
      camera={{ position: [distance, -distance, distance * 0.67], fov: 40, near: artifact ? radius / 100 : 1, far: artifact ? radius * 100 : 4000 }}
      style={{ width: "100%", height: artifact ? 240 : "var(--print-lab-scene-height, 420px)", background: "#121417", cursor: onFace ? "crosshair" : undefined }}
    >
      <ambientLight intensity={0.7} />
      <directionalLight position={[200, -120, 300]} intensity={0.9} />
      {!artifact && <><gridHelper key={`${x}:${y}`} args={[K2_PLUS_VOLUME_MM, 14, "#3a414c", "#2a3038"]} scale={[x / K2_PLUS_VOLUME_MM, 1, y / K2_PLUS_VOLUME_MM]} rotation={[Math.PI / 2, 0, 0]} /><BuildVolume volume={volume} /></>}
      <ModelMesh object={object} pose={pose} centered={artifact} volume={volume} onFace={onFace} />
      <Controls />
    </Canvas>
  );
}
