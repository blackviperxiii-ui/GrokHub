import { Canvas, useThree } from "@react-three/fiber";
import { useEffect, useMemo, useRef } from "react";
import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { Brush, Evaluator, INTERSECTION } from "three-bvh-csg";
import { K2_PLUS_VOLUME_MM } from "./volume";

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
    let frame = 0;
    const tick = () => {
      controls.update();
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => {
      cancelAnimationFrame(frame);
      controls.dispose();
    };
  }, [camera, gl]);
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

function ModelMesh({ object, pose, centered = false }: { object: THREE.Object3D; pose: ModelPose; centered?: boolean }) {
  const clone = useMemo(() => {
    const next = object.clone(true);
    const box = new THREE.Box3().setFromObject(next);
    const center = new THREE.Vector3();
    box.getCenter(center);
    next.position.sub(center);
    if (!centered) next.position.z += (box.max.z - box.min.z) / 2;
    return next;
  }, [object, centered]);
  return <primitive object={clone} rotation={[pose.rx, pose.ry, pose.rz]} />;
}

export function fitBrushVolume(object: THREE.Object3D): number | null {
  const mesh = object instanceof THREE.Mesh ? object : null;
  const geometry = mesh?.geometry;
  if (!geometry) return null;
  try {
    const model = new Brush(geometry.clone());
    model.updateMatrixWorld();
    const volume = new Brush(new THREE.BoxGeometry(K2_PLUS_VOLUME_MM, K2_PLUS_VOLUME_MM, K2_PLUS_VOLUME_MM));
    volume.position.set(0, 0, K2_PLUS_VOLUME_MM / 2);
    volume.updateMatrixWorld();
    const evaluator = new Evaluator();
    evaluator.useGroups = false;
    const hit = evaluator.evaluate(model, volume, INTERSECTION);
    hit.geometry.computeBoundingBox();
    const size = new THREE.Vector3();
    hit.geometry.boundingBox?.getSize(size);
    return size.x * size.y * size.z;
  } catch {
    return null;
  }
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
