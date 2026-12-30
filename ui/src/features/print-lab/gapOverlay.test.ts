import * as THREE from "three";
import { describe, expect, it } from "vitest";
import { previewCamera, projectGapPoint, type GapBounds } from "./gapOverlay";

const BOUNDS: GapBounds = { min: { x: 0, y: 0, z: 0 }, max: { x: 40, y: 20, z: 1 } };
const VIEW = { width: 400, height: 200 };

function framed(kind: "top" | "iso"): THREE.Camera {
  const camera = new THREE.PerspectiveCamera(50, VIEW.width / VIEW.height, 0.1, 1000);
  // Scene coordinates: printer (x, y, z) → (x, z, -y). Model centre is about (20, 0, -10).
  if (kind === "top") camera.position.set(20, 80, -10);
  else camera.position.set(70, 50, 40);
  camera.lookAt(20, 0, -10);
  camera.updateMatrixWorld(true);
  camera.updateProjectionMatrix();
  return camera;
}

describe("gap overlay projection", () => {
  it("moves a first-layer mark when the preview switches from isometric to top", () => {
    const point = { x: 8, y: 4, z: 0.2 };
    const top = projectGapPoint(point, { camera: framed("top"), bounds: BOUNDS, ...VIEW });
    const iso = projectGapPoint(point, { camera: framed("iso"), bounds: BOUNDS, ...VIEW });
    expect(top).not.toBeNull();
    expect(iso).not.toBeNull();
    expect(Math.hypot(top!.x - iso!.x, top!.y - iso!.y)).toBeGreaterThan(8);
  });

  it("keeps a top-view mark inside the framed canvas instead of stretching the mesh bounds", () => {
    const left = projectGapPoint({ x: 0, y: 10, z: 0.2 }, { camera: framed("top"), bounds: BOUNDS, ...VIEW });
    expect(left).not.toBeNull();
    expect(left!.x).toBeGreaterThan(8);
    expect(left!.x).toBeLessThan(VIEW.width - 8);
  });

  it("uses the flat 2D fit, with padding, when the preview has no 3D camera", () => {
    const left = projectGapPoint({ x: 0, y: 20, z: 0.2 }, { camera: null, bounds: BOUNDS, width: 400, height: 200 });
    // 40×20 mm fitted into 400×200 with 8 px padding is limited by height:
    // scale 9.2, drawn width 368, so the left edge sits at x = 16.
    expect(left).toEqual({ x: 16, y: 8 });
  });

  it("reads a camera from the preview renderer even when it is not this copy of Three.js", () => {
    const camera = framed("top");
    const foreign = {
      updateMatrixWorld: camera.updateMatrixWorld.bind(camera),
      projectionMatrix: camera.projectionMatrix,
      matrixWorldInverse: camera.matrixWorldInverse,
    };
    expect(previewCamera({ camera: foreign })).toBe(foreign);
    expect(previewCamera({ camera: { position: [0, 0, 0] } })).toBeNull();
  });
});
