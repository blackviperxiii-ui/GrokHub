import { Canvas, useFrame, useThree } from "@react-three/fiber";
import { useEffect, useMemo, useRef } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { Brush, Evaluator, INTERSECTION } from "three-bvh-csg";
import { meshSizeMm } from "./loadMesh";
import { fitsBuildVolume, K2_PLUS_VOLUME_MM, type BoundsMm } from "./volume";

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

/** The model as shown: turned by `pose`, then centered and set down on the bed,
 * or centered on the origin when `centered`. It shares geometry and materials
 * with `object`, so only `object` needs disposing. */
export function placeModel(object: THREE.Object3D, pose: ModelPose, centered = false): THREE.Group {
  const placed = new THREE.Group();
  placed.add(object.clone(true));
  placed.rotation.set(pose.rx, pose.ry, pose.rz);
  const box = new THREE.Box3().setFromObject(placed);
  placed.position.sub(box.getCenter(new THREE.Vector3()));
  if (!centered) placed.position.z += (box.max.z - box.min.z) / 2;
  placed.updateMatrixWorld(true);
  return placed;
}

function ModelMesh({ object, pose, centered = false }: { object: THREE.Object3D; pose: ModelPose; centered?: boolean }) {
  const placed = useMemo(() => placeModel(object, pose, centered), [object, pose, centered]);
  return <primitive key={placed.uuid} object={placed} />;
}

/** Size of the part of the placed model that is inside the build volume, or
 * null when it can't be worked out. */
export function fitBrushVolume(object: THREE.Object3D, pose: ModelPose): number | null {
  const [mesh] = placeModel(object, pose).children;
  if (!(mesh instanceof THREE.Mesh)) return null;
  const model = new Brush(mesh.geometry.clone().applyMatrix4(mesh.matrixWorld));
  const volume = new Brush(new THREE.BoxGeometry(K2_PLUS_VOLUME_MM, K2_PLUS_VOLUME_MM, K2_PLUS_VOLUME_MM));
  let hit: Brush | null = null;
  try {
    volume.position.set(0, 0, K2_PLUS_VOLUME_MM / 2);
    model.updateMatrixWorld();
    volume.updateMatrixWorld();
    const evaluator = new Evaluator();
    evaluator.useGroups = false;
    // By default it also wants uv, and throws for a model without it, such as any STL.
    evaluator.attributes = ["position"];
    hit = evaluator.evaluate(model, volume, INTERSECTION);
    const size = meshSizeMm(hit);
    return size.x * size.y * size.z;
  } catch {
    return null;
  } finally {
    model.geometry.dispose();
    volume.geometry.dispose();
    hit?.geometry.dispose();
  }
}

export type FitVerdict = "fits" | "too-big" | "outside";

/** Size and build-volume verdict for the model as it stands on the bed. */
export function checkFit(object: THREE.Object3D, pose: ModelPose): { size: BoundsMm; verdict: FitVerdict } {
  const size = meshSizeMm(placeModel(object, pose));
  // A placed model that is small enough is inside the volume, so only a bigger one needs the overlap.
  if (fitsBuildVolume(size)) return { size, verdict: "fits" };
  const overlap = fitBrushVolume(object, pose);
  return { size, verdict: overlap !== null && overlap <= 0 ? "outside" : "too-big" };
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
