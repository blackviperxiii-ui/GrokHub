import * as THREE from "three";

export interface GapBounds {
  min: { x: number; y: number; z: number };
  max: { x: number; y: number; z: number };
}

export interface GapView {
  camera: THREE.Camera | null;
  bounds: GapBounds;
  width: number;
  height: number;
}

/** Printer XY, with Y flipped and the same 8 px padding as the flat preview. */
export function projectFlat(
  point: { x: number; y: number },
  bounds: GapBounds,
  width: number,
  height: number,
): { x: number; y: number } {
  const pad = 8;
  const availW = Math.max(1, width - 2 * pad);
  const availH = Math.max(1, height - 2 * pad);
  const spanX = bounds.max.x - bounds.min.x;
  const spanY = bounds.max.y - bounds.min.y;
  const scale = spanX <= 0 && spanY <= 0
    ? 1
    : Math.min(spanX > 0 ? availW / spanX : Infinity, spanY > 0 ? availH / spanY : Infinity);
  const drawnW = spanX * scale;
  const drawnH = spanY * scale;
  const offsetX = pad + (availW - drawnW) / 2;
  const offsetY = pad + (availH - drawnH) / 2;
  return {
    x: offsetX + (point.x - bounds.min.x) * scale,
    y: offsetY + (drawnH - (point.y - bounds.min.y) * scale),
  };
}

/** Project a printer-space point through the preview camera into canvas pixels. */
export function projectGapPoint(
  point: { x: number; y: number; z: number },
  view: GapView,
): { x: number; y: number } | null {
  if (view.width <= 0 || view.height <= 0) return null;
  if (!view.camera) return projectFlat(point, view.bounds, view.width, view.height);
  const camera = view.camera;
  camera.updateMatrixWorld(true);
  // The toolpath scene is Z-up mapped to Y-up: printer (x, y, z) → (x, z, -y).
  const projected = new THREE.Vector3(point.x, point.z, -point.y).project(camera);
  if (!Number.isFinite(projected.x) || !Number.isFinite(projected.y)) return null;
  return {
    x: (projected.x * 0.5 + 0.5) * view.width,
    y: (-projected.y * 0.5 + 0.5) * view.height,
  };
}

function isPreviewCamera(value: unknown): value is THREE.Camera {
  return (
    typeof value === "object" &&
    value !== null &&
    "updateMatrixWorld" in value &&
    typeof value.updateMatrixWorld === "function" &&
    "projectionMatrix" in value &&
    "matrixWorldInverse" in value
  );
}

/** The live 3D camera, when the preview renderer has one. */
export function previewCamera(renderer: unknown): THREE.Camera | null {
  if (typeof renderer !== "object" || renderer === null || !("camera" in renderer)) return null;
  // The preview bundles its own Three.js, so `instanceof` against this copy fails.
  return isPreviewCamera(renderer.camera) ? renderer.camera : null;
}
