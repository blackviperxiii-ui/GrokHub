import { Canvas, useFrame, useThree } from "@react-three/fiber";
import { useEffect, useMemo, useRef } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { Brush, Evaluator, INTERSECTION } from "three-bvh-csg";
import { BedLayout, meshSizeMm } from "./loadMesh";
import { fitsBuildVolume, isOnBed, K2_PLUS_VOLUME_MM, type BoundsMm } from "./volume";

export interface ModelPose {
  rx: number;
  ry: number;
  rz: number;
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

function BuildVolume() {
  const half = K2_PLUS_VOLUME_MM / 2;
  return (
    <mesh position={[0, 0, half]}>
      <boxGeometry args={[K2_PLUS_VOLUME_MM, K2_PLUS_VOLUME_MM, K2_PLUS_VOLUME_MM]} />
      <meshBasicMaterial color="#4c8dff" wireframe transparent opacity={0.45} />
    </mesh>
  );
}

/** The model as shown: turned by `pose`, then set down on the middle of the bed,
 * or where its file puts it for a `BedLayout`. `centered` centers it on the
 * origin instead. It shares geometry and materials with `object`, so only
 * `object` needs disposing. */
export function placeModel(object: THREE.Object3D, pose: ModelPose, centered = false): THREE.Group {
  const placed = new THREE.Group();
  placed.add(object.clone(true));
  placed.rotation.set(pose.rx, pose.ry, pose.rz);
  const box = new THREE.Box3().setFromObject(placed);
  placed.position.sub(box.getCenter(new THREE.Vector3()));
  if (!centered) {
    placed.position.z += (box.max.z - box.min.z) / 2;
    if (object instanceof BedLayout) {
      const saved = new THREE.Box3().setFromObject(object).getCenter(new THREE.Vector3());
      placed.position.x += saved.x - K2_PLUS_VOLUME_MM / 2;
      placed.position.y += saved.y - K2_PLUS_VOLUME_MM / 2;
    }
  }
  placed.updateMatrixWorld(true);
  return placed;
}

function ModelMesh({ object, pose, centered = false }: { object: THREE.Object3D; pose: ModelPose; centered?: boolean }) {
  const placed = useMemo(() => placeModel(object, pose, centered), [object, pose, centered]);
  return <primitive key={placed.uuid} object={placed} />;
}

/** Cutting a denser mesh than this on every turn would freeze the page. */
const MAX_CUT_TRIANGLES = 100_000;

/** Longest side, in mm, of the biggest piece of the placed model that is inside
 * the build volume: 0 when no piece is, null when it can't be worked out. */
export function fitBrushVolume(object: THREE.Object3D, pose: ModelPose): number | null {
  const made: THREE.BufferGeometry[] = [];
  const brush = (geometry: THREE.BufferGeometry) => {
    made.push(geometry);
    return new Brush(geometry);
  };
  try {
    const parts: { geometry: THREE.BufferGeometry; at: THREE.Matrix4 }[] = [];
    placeModel(object, pose).traverse((child) => {
      if (child instanceof THREE.Mesh) parts.push({ geometry: child.geometry, at: child.matrixWorld });
    });
    const triangles = parts.reduce((sum, { geometry }) => sum + (geometry.index ?? geometry.attributes.position).count / 3, 0);
    if (parts.length === 0 || triangles > MAX_CUT_TRIANGLES) return null;
    const volume = brush(new THREE.BoxGeometry(K2_PLUS_VOLUME_MM, K2_PLUS_VOLUME_MM, K2_PLUS_VOLUME_MM));
    volume.position.set(0, 0, K2_PLUS_VOLUME_MM / 2);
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
export function checkFit(object: THREE.Object3D, pose: ModelPose): { size: BoundsMm; verdict: FitVerdict } {
  const placed = placeModel(object, pose);
  const size = meshSizeMm(placed);
  const { min, max } = new THREE.Box3().setFromObject(placed);
  if (fitsBuildVolume(size) && isOnBed(min, max)) return { size, verdict: "fits" };
  // Build items can be moved one by one, so a layout is too big only when one of them is.
  if (object instanceof BedLayout && placed.children[0].children.every((item) => fitsBuildVolume(meshSizeMm(item)))) {
    return { size, verdict: "off-bed" };
  }
  return { size, verdict: fitBrushVolume(object, pose) === 0 ? "outside" : "too-big" };
}

export function ViewportScene({ object, pose, artifact = false }: { object: THREE.Object3D; pose: ModelPose; artifact?: boolean }) {
  const radius = useMemo(() => Math.max(0.01, new THREE.Box3().setFromObject(object).getBoundingSphere(new THREE.Sphere()).radius), [object]);
  const distance = artifact ? radius * 3.4 : 420;
  return (
    <Canvas
      camera={{ position: [distance, -distance, distance * 0.67], fov: 40, near: artifact ? radius / 100 : 1, far: artifact ? radius * 100 : 4000 }}
      style={{ width: "100%", height: artifact ? 240 : 420, background: "#121417" }}
    >
      <ambientLight intensity={0.7} />
      <directionalLight position={[200, -120, 300]} intensity={0.9} />
      {!artifact && <><gridHelper args={[K2_PLUS_VOLUME_MM, 14, "#3a414c", "#2a3038"]} rotation={[Math.PI / 2, 0, 0]} /><BuildVolume /></>}
      <ModelMesh object={object} pose={pose} centered={artifact} />
      <Controls />
    </Canvas>
  );
}
