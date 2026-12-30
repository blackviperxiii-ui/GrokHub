import { Canvas, useThree, type ThreeEvent } from "@react-three/fiber";
import { useEffect, useMemo, useRef, type ReactNode } from "react";
import * as THREE from "three";
import type { Vec3 } from "./plateApi";
import type { Footprint } from "./plateLayout";
import { BandMaterial, type PaintedZone } from "./bandMaterial";
import { CameraRig, VIEW_FOV, type CameraScene, type ViewName } from "./viewportCamera";
import { FaceHighlight, BuildVolume, clickedFaceNormal, Controls, placeModel, PRESETS, type ModelPose } from "./ViewportScene";
import { K2_PLUS_VOLUME_MM, type BuildVolume as PrinterVolume } from "./volume";

export interface SceneItem {
  id: number;
  object: THREE.Object3D;
  pose: ModelPose;
  box: Footprint;
  color: string;
  outside: boolean;
  /** Colors by height over `color`, from the bed up. */
  zones?: PaintedZone[];
  highlight?: Vec3;
}

function PlateModel({ item, volume, selected, onSelect, onFace, onGrab }: {
  item: SceneItem;
  volume: PrinterVolume;
  selected: boolean;
  onSelect: (id: number) => void;
  onFace?: (id: number, normal: Vec3) => void;
  onGrab?: (id: number, event: ThreeEvent<PointerEvent>) => void;
}) {
  const { object, pose, color, outside, box, zones } = item;
  const invalidate = useThree((state) => state.invalidate);
  const material = useMemo(() => new BandMaterial(), []);
  useEffect(() => () => material.dispose(), [material]);
  useEffect(() => {
    material.color.set(outside ? "#e5534b" : color);
    material.paint(outside ? [] : zones ?? []);
    // The glow would tint the filament colors. The outline shows the selection too.
    material.emissive.set(selected && !zones?.length ? "#1d2a44" : "#000000");
    invalidate();
  }, [material, color, outside, zones, selected, invalidate]);
  const placed = useMemo(() => {
    const group = placeModel(object, pose, false, volume);
    group.traverse((child) => {
      if (child instanceof THREE.Mesh) child.material = material;
    });
    return group;
  }, [object, pose, volume, material]);
  const outline = useMemo(() => {
    const bounds = new THREE.Box3(new THREE.Vector3(...box.min), new THREE.Vector3(...box.max));
    return new THREE.Box3Helper(bounds, new THREE.Color(outside ? "#e5534b" : "#e7e9ea"));
  }, [box, outside]);
  useEffect(() => () => outline.dispose(), [outline]);
  return (
    <>
      <primitive
        key={placed.uuid}
        object={placed}
        onClick={(event: ThreeEvent<MouseEvent>) => {
          if (event.delta > 4) return;
          event.stopPropagation();
          onSelect(item.id);
          if (!onFace) return;
          const normal = clickedFaceNormal(event);
          if (normal) onFace(item.id, normal);
        }}
        onPointerDown={(event: ThreeEvent<PointerEvent>) => {
          if (!onGrab || event.button !== 0) return;
          event.stopPropagation();
          onGrab(item.id, event);
        }}
      />
      {item.highlight && <FaceHighlight placed={placed} direction={item.highlight} />}
      {(selected || outside) && <primitive object={outline} raycast={() => null} />}
    </>
  );
}

/** Every model on the plate, on the Z-up bed. */
export function PlateScene({ items, volume, selected, onSelect, onFace, onDrag, decorative, children }: {
  items: SceneItem[];
  volume: PrinterVolume;
  selected: number | null;
  onSelect: (id: number) => void;
  onFace?: (id: number, normal: Vec3) => void;
  onDrag?: (id: number, dx: number, dy: number) => void;
  /** Tools that float over the plate, beside the camera views. */
  decorative?: boolean;
  children?: ReactNode;
}) {
  const rig = useRef<CameraRig>(null);
  const endDrag = useRef<(() => void) | null>(null);
  const stage = useRef<HTMLDivElement>(null);
  const [x, y, z] = volume.size;
  const scene = useMemo<CameraScene>(() => {
    const model = new THREE.Box3();
    for (const { box } of items) {
      model.expandByPoint(new THREE.Vector3(...box.min)).expandByPoint(new THREE.Vector3(...box.max));
    }
    if (model.isEmpty()) model.set(new THREE.Vector3(-x / 4, -y / 4, 0), new THREE.Vector3(x / 4, y / 4, z / 4));
    return { model, plate: volume.size };
  }, [items, volume, x, y, z]);
  useEffect(() => () => endDrag.current?.(), []);
  // On a page that scrolls, the wheel scrolls it past the plate. Elsewhere it zooms.
  useEffect(() => {
    const element = stage.current;
    if (!element) return;
    const wheel = (event: WheelEvent) => {
      const page = element.closest(".page-shell");
      const scrolls = page !== null && page.scrollHeight > page.clientHeight + 1;
      if (scrolls && !event.ctrlKey && !event.metaKey) event.stopPropagation();
    };
    element.addEventListener("wheel", wheel, { capture: true });
    return () => element.removeEventListener("wheel", wheel, { capture: true });
  }, []);

  function grab(id: number, event: ThreeEvent<PointerEvent>) {
    const controls = rig.current?.controls;
    if (!onDrag || !controls) return;
    onSelect(id);
    endDrag.current?.();
    const element = controls.domElement;
    if (!(element instanceof HTMLElement)) return;
    const plane = new THREE.Plane(new THREE.Vector3(0, 0, 1), -event.point.z);
    const camera = event.camera;
    const ray = new THREE.Raycaster();
    let last = event.point.clone();
    controls.enabled = false;
    const move = (e: PointerEvent) => {
      const rect = element.getBoundingClientRect();
      ray.setFromCamera(new THREE.Vector2(((e.clientX - rect.left) / rect.width) * 2 - 1, -((e.clientY - rect.top) / rect.height) * 2 + 1), camera);
      const at = ray.ray.intersectPlane(plane, new THREE.Vector3());
      if (!at) return;
      onDrag(id, at.x - last.x, at.y - last.y);
      last = at;
    };
    const stop = () => {
      controls.enabled = true;
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", stop);
      window.removeEventListener("pointercancel", stop);
      endDrag.current = null;
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", stop);
    window.addEventListener("pointercancel", stop);
    endDrag.current = stop;
  }

  const show = (view: ViewName) => rig.current?.show(view);
  return (
    <div ref={stage} className="print-lab-stage slice-plate-stage">
      <Canvas
        className="print-lab-stage-canvas"
        frameloop="demand"
        camera={{ up: [0, 0, 1], fov: VIEW_FOV }}
        dpr={[1, 2]}
        style={{ cursor: onFace ? "crosshair" : undefined }}
        onMouseDown={(event) => {
          if (event.button === 1) event.preventDefault();
        }}
      >
        <ambientLight intensity={0.7} />
        <directionalLight position={[200, -120, 300]} intensity={0.9} />
        <gridHelper key={`${x}:${y}`} args={[K2_PLUS_VOLUME_MM, 14, "#5b6675", "#3d4653"]} scale={[x / K2_PLUS_VOLUME_MM, 1, y / K2_PLUS_VOLUME_MM]} rotation={[Math.PI / 2, 0, 0]} />
        <BuildVolume volume={volume} />
        {items.map((item) => (
          <PlateModel key={item.id} item={item} volume={volume} selected={item.id === selected}
            onSelect={onSelect} onFace={onFace} onGrab={onDrag ? grab : undefined} />
        ))}
        <Controls scene={scene} rigRef={rig} />
      </Canvas>
      <div className="slice-plate-tools">
        {children}
        <div className="float-group" role="group" aria-label="Plate camera view">
          {PRESETS.map(({ view, label, title }) => (
            <button key={view} type="button" title={title} onClick={() => show(view)}>{label}</button>
          ))}
        </div>
      </div>
      <p className="print-lab-stage-hint">
        {decorative ? "Click a face to keep it up" : onFace ? "Click a face to lay it on the bed" : onDrag ? "Drag a model to move it • Drag the bed to orbit" : "Click a model to select it • Drag to orbit"} • Scroll or Ctrl + scroll to zoom
      </p>
    </div>
  );
}
