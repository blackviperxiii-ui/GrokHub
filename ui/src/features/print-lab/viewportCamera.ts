import * as THREE from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";

/** Vertical field of view, in degrees. */
export const VIEW_FOV = 40;

/** Where the camera stands, in radians. Azimuth 0 looks from the front of the
 * bed and grows to the right. Polar 0 looks straight down, and π/2 is level. */
const VIEWS = {
  iso: { azimuth: Math.PI / 6, polar: Math.PI / 3 },
  top: { azimuth: 0, polar: 0.001 },
  front: { azimuth: 0, polar: Math.PI / 2 },
  side: { azimuth: Math.PI / 2, polar: Math.PI / 2 },
} as const;

export type ViewName = keyof typeof VIEWS;

export interface CameraScene {
  /** World bounds of the model as placed. */
  model: THREE.Box3;
  /** Size of the build volume in mm, or null for a model shown on its own. */
  plate: readonly [number, number, number] | null;
}

/** Room left around the framed box. */
const MARGIN = 1.08;

/** A fitted view is fitted again when an edit changes the model's size by more than this. */
const REFIT_RATIO = 2;

/** What a fitted view shows: the model with enough bed around it to judge its
 * place and size. The whole bed would leave a small part as a speck. */
function framedBox({ model, plate }: CameraScene): THREE.Box3 {
  const box = model.clone();
  if (!plate) return box;
  const center = model.getCenter(new THREE.Vector3());
  const size = model.getSize(new THREE.Vector3());
  const around = Math.max(size.x, size.y, size.z) * 1.5;
  const x = Math.max(Math.min(plate[0] / 4, around), size.x * 0.6);
  const y = Math.max(Math.min(plate[1] / 4, around), size.y * 0.6);
  return box
    .expandByPoint(new THREE.Vector3(center.x - x, center.y - y, 0))
    .expandByPoint(new THREE.Vector3(center.x + x, center.y + y, 0));
}

function corners({ min, max }: THREE.Box3): THREE.Vector3[] {
  return [min.x, max.x].flatMap((x) => [min.y, max.y].flatMap((y) => [min.z, max.z].map((z) => new THREE.Vector3(x, y, z))));
}

/** The nearest camera position in `view` that aims at the model's middle and
 * keeps the framed box on screen at this aspect ratio. */
export function frameView(scene: CameraScene, view: ViewName, aspect: number): { position: THREE.Vector3; target: THREE.Vector3 } {
  const { azimuth, polar } = VIEWS[view];
  const target = scene.model.getCenter(new THREE.Vector3());
  const back = new THREE.Vector3(Math.sin(polar) * Math.sin(azimuth), -Math.sin(polar) * Math.cos(azimuth), Math.cos(polar));
  const right = new THREE.Vector3(Math.cos(azimuth), Math.sin(azimuth), 0);
  const up = back.clone().cross(right);
  const tanV = Math.tan(THREE.MathUtils.degToRad(VIEW_FOV / 2));
  const tanH = tanV * aspect;
  let distance = 0;
  for (const corner of corners(framedBox(scene))) {
    corner.sub(target);
    const across = Math.max(Math.abs(corner.dot(right)) / tanH, Math.abs(corner.dot(up)) / tanV);
    distance = Math.max(distance, corner.dot(back) + across * MARGIN);
  }
  return { position: back.multiplyScalar(distance).add(target), target };
}

/** Turntable camera for a Z-up bed. OrbitControls reads its orbit axis from
 * `camera.up` once, when it is made, so that is set first. */
export class CameraRig {
  readonly controls: OrbitControls;
  private scene: CameraScene | null = null;
  /** The fitted view on screen, or null once the user has moved the camera. */
  private view: ViewName | null = "iso";
  /** The model's radius when the view was last fitted. */
  private fittedRadius: number | null = null;
  private readonly camera: THREE.PerspectiveCamera;

  /** `moved` runs each time the camera has moved. */
  constructor(camera: THREE.PerspectiveCamera, element: HTMLElement, moved?: () => void) {
    this.camera = camera;
    camera.up.set(0, 0, 1);
    this.controls = new OrbitControls(camera, element);
    this.controls.enableDamping = true;
    this.controls.dampingFactor = 0.1;
    // Shift+left-drag also pans, which OrbitControls does on its own.
    this.controls.mouseButtons = { LEFT: THREE.MOUSE.ROTATE, MIDDLE: THREE.MOUSE.PAN, RIGHT: THREE.MOUSE.PAN };
    this.controls.addEventListener("start", () => {
      this.view = null;
    });
    if (moved) this.controls.addEventListener("change", moved);
  }

  /** Set how far the camera may go. The camera itself stays put, so an edit to
   * the model shows as the model moving. Only a much bigger or smaller model
   * is fitted again. */
  setScene(scene: CameraScene): void {
    this.scene = scene;
    const all = scene.model.clone();
    if (scene.plate) {
      const [x, y, z] = scene.plate;
      all.union(new THREE.Box3(new THREE.Vector3(-x / 2, -y / 2, 0), new THREE.Vector3(x / 2, y / 2, z)));
    }
    const reach = all.getBoundingSphere(new THREE.Sphere());
    const { radius } = scene.model.getBoundingSphere(new THREE.Sphere());
    const { controls, camera } = this;
    controls.minDistance = radius / 4;
    controls.maxDistance = reach.radius * 6;
    // With a bed, never look up through it from below.
    controls.maxPolarAngle = scene.plate ? Math.PI / 2 : Math.PI;
    // Panning can't lose the scene.
    controls.cursor.copy(reach.center);
    controls.maxTargetRadius = reach.radius;
    camera.near = radius / 50;
    camera.far = reach.radius * 10;
    camera.updateProjectionMatrix();
    if (this.view && this.fittedRadius !== null) {
      const ratio = radius / this.fittedRadius;
      if (ratio > REFIT_RATIO || ratio < 1 / REFIT_RATIO) this.show(this.view);
    }
  }

  /** Match the canvas. A fitted view is fitted again, and a view the user chose is kept. */
  resize(width: number, height: number): void {
    if (width <= 0 || height <= 0) return;
    this.camera.aspect = width / height;
    this.camera.updateProjectionMatrix();
    if (this.view) this.show(this.view);
  }

  show(view: ViewName): void {
    if (!this.scene) return;
    const { position, target } = frameView(this.scene, view, this.camera.aspect);
    // An update without damping drops what is left of the last drag.
    this.controls.enableDamping = false;
    this.controls.update();
    this.camera.position.copy(position);
    this.controls.target.copy(target);
    this.controls.update();
    this.controls.enableDamping = true;
    this.view = view;
    this.fittedRadius = this.scene.model.getBoundingSphere(new THREE.Sphere()).radius;
  }

  /** Move one frame. */
  update(): void {
    this.controls.update();
    if (!this.scene?.plate) return;
    // Panning can't sink the view under the bed, or under a model that is below it.
    const { target } = this.controls;
    const sunk = Math.min(0, (this.scene.model.min.z + this.scene.model.max.z) / 2) - target.z;
    if (sunk > 0) {
      this.camera.position.z += sunk;
      target.z += sunk;
    }
  }

  dispose(): void {
    this.controls.dispose();
  }
}
