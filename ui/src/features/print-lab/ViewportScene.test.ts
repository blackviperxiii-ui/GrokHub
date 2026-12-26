import * as THREE from "three";
import { describe, expect, it, vi } from "vitest";
import { checkFit, fitBrushVolume, placeModel } from "./ViewportScene";

const UPRIGHT = { rx: 0, ry: 0, rz: 0 };
const QUARTER = Math.PI / 2;

function box(x: number, y: number, z: number): THREE.Mesh {
  return new THREE.Mesh(new THREE.BoxGeometry(x, y, z));
}

/** What CAD programs export when the part was drawn away from the origin. */
function offOrigin(x: number, y: number, z: number): THREE.Mesh {
  const mesh = box(x, y, z);
  mesh.geometry.translate(1000, -2000, 500);
  return mesh;
}

describe("placeModel", () => {
  it("sets an off-origin model down on the middle of the bed, whichever way it is turned", () => {
    for (const pose of [UPRIGHT, { rx: QUARTER, ry: 0, rz: 0 }, { rx: 0, ry: QUARTER, rz: QUARTER }]) {
      const bounds = new THREE.Box3().setFromObject(placeModel(offOrigin(10, 20, 30), pose));
      expect(bounds.min.z).toBeCloseTo(0, 6);
      expect(bounds.min.x + bounds.max.x).toBeCloseTo(0, 6);
      expect(bounds.min.y + bounds.max.y).toBeCloseTo(0, 6);
    }
  });
});

describe("build-volume fit", () => {
  it("finds an off-origin model inside the volume", () => {
    expect(fitBrushVolume(offOrigin(20, 20, 20), UPRIGHT)).toBeCloseTo(20, 3);
    expect(checkFit(offOrigin(20, 20, 20), UPRIGHT).verdict).toBe("fits");
  });

  it("works for a model without texture coordinates, which is every STL", () => {
    const mesh = box(400, 20, 20);
    mesh.geometry.deleteAttribute("uv");
    expect(fitBrushVolume(mesh, UPRIGHT)).toBeCloseTo(350, 3);
    expect(checkFit(mesh, UPRIGHT).verdict).toBe("too-big");
  });

  it("frees what it made for the check and leaves the model alone", () => {
    const mesh = box(400, 20, 20);
    const free = vi.spyOn(THREE.BufferGeometry.prototype, "dispose");
    try {
      fitBrushVolume(mesh, UPRIGHT);
      // The copy of the model and the build volume. The CSG result may come
      // from the second Three.js copy that three-bvh-csg loads, so its dispose
      // is not always visible on this prototype. The original mesh stays.
      expect(new Set(free.mock.contexts).size).toBeGreaterThanOrEqual(2);
      expect(free.mock.contexts).not.toContain(mesh.geometry);
    } finally {
      free.mockRestore();
    }
  });

  it("keeps a model exactly as big as the volume fitting after a turn", () => {
    expect(checkFit(box(350, 350, 350), { rx: QUARTER, ry: 3 * QUARTER, rz: 5 * QUARTER }).verdict).toBe("fits");
  });

  it("measures the model the way it is turned", () => {
    const { size } = checkFit(box(10, 20, 30), { rx: QUARTER, ry: 0, rz: 0 });
    expect(size.x).toBeCloseTo(10, 6);
    expect(size.y).toBeCloseTo(30, 6);
    expect(size.z).toBeCloseTo(20, 6);
  });
});
