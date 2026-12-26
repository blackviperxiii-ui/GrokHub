import * as THREE from "three";
import { describe, expect, it, vi } from "vitest";
import { BedLayout } from "./loadMesh";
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

/** `size` boxes at bed positions in mm, the way a slicer saves them. */
function layout(size: number, ...at: [x: number, y: number][]): BedLayout {
  const bed = new BedLayout();
  for (const [x, y] of at) {
    const item = new THREE.Group();
    item.position.set(x, y, 0);
    item.add(box(size, size, size));
    bed.add(item);
  }
  return bed;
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

  it("keeps every part of a bed layout where the file puts it", () => {
    const bounds = new THREE.Box3().setFromObject(placeModel(layout(10, [100, 200], [300, 200]), UPRIGHT));
    // The bed is 350 mm wide with its middle at the origin.
    expect(bounds.min.x).toBeCloseTo(95 - 175, 6);
    expect(bounds.max.x).toBeCloseTo(305 - 175, 6);
    expect(bounds.min.y).toBeCloseTo(195 - 175, 6);
    expect(bounds.min.z).toBeCloseTo(0, 6);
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

  it("measures all parts together, and again after a turn", () => {
    const parts = new THREE.Group();
    for (const x of [0, 200, 390]) {
      const part = box(10, 10, 10);
      part.position.set(x, 0, 0);
      parts.add(part);
    }
    expect(checkFit(parts, UPRIGHT)).toEqual({ size: { x: 400, y: 10, z: 10 }, verdict: "too-big" });
    const turned = checkFit(parts, { rx: 0, ry: 0, rz: QUARTER });
    expect(turned.size.y).toBeCloseTo(400, 6);
    expect(turned.verdict).toBe("too-big");
  });

  it("measures a round part saved at an angle by its outline", () => {
    const disc = new THREE.Mesh(new THREE.CylinderGeometry(150, 150, 10, 64));
    disc.rotation.set(0, Math.PI / 4, 0);
    const parts = new THREE.Group();
    parts.add(disc);
    const { size, verdict } = checkFit(parts, UPRIGHT);
    expect(size.x).toBeCloseTo(300, 3);
    expect(verdict).toBe("fits");
  });

  it("never says a layout fits when part of it is off the bed", () => {
    expect(checkFit(layout(20, [100, 100], [300, 100]), UPRIGHT).verdict).toBe("fits");
    // Together they are 330 mm wide, which would fit in the middle of the bed.
    const twoPlates = layout(20, [125, 100], [435, 100]);
    expect(checkFit(twoPlates, UPRIGHT)).toEqual({ size: { x: 330, y: 20, z: 20 }, verdict: "off-bed" });
    expect(checkFit(twoPlates, { rx: QUARTER, ry: 0, rz: 0 }).verdict).toBe("off-bed");
    expect(checkFit(layout(20, [345, 100]), UPRIGHT).verdict).toBe("off-bed");
  });

  it("calls a layout too big only when one of its parts is", () => {
    expect(checkFit(layout(20, [100, 100], [900, 100]), UPRIGHT).verdict).toBe("off-bed");
    expect(checkFit(layout(400, [175, 175]), UPRIGHT).verdict).toBe("too-big");
  });
});
