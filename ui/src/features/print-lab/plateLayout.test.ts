import * as THREE from "three";
import { describe, expect, it } from "vitest";
import { arrange, beside, boundsWarning, checkBounds, footprint, layoutOf, overlaps, sizeOf } from "./plateLayout";
import { MAX_PLATE_MODELS, moved, needsLayout, plateReducer, RESTING, scaled, startPlate, turned } from "./plateState";
import { layOnFace } from "./ViewportScene";
import type { BuildVolume } from "./volume";

const BED: BuildVolume = { machine: "Test 0.4 nozzle", model: "Test", min: [0, 0], size: [200, 100, 80] };
const box = () => new THREE.Mesh(new THREE.BoxGeometry(20, 10, 5));
const round = (values: number[]) => values.map((v) => Math.round(v * 1000) / 1000 + 0);

describe("plate transforms", () => {
  it("moves, turns and scales a model on the bed", () => {
    const model = box();
    expect(footprint(model, RESTING, BED)).toEqual({ min: [-10, -5, 0], max: [10, 5, 5] });
    const pose = scaled(turned(moved(RESTING, 30, -10), "rz", 90), 2);
    const placed = footprint(model, pose, BED);
    expect(round(placed.min)).toEqual([20, -30, 0]);
    expect(round(placed.max)).toEqual([40, 10, 10]);
  });

  it("lays a side face on the bed", () => {
    const placed = footprint(box(), layOnFace(RESTING, [1, 0, 0]), BED);
    expect(round(sizeOf(placed))).toEqual([5, 10, 20]);
    expect(round(placed.min)[2]).toBe(0);
    const across = footprint(box(), layOnFace(RESTING, [1, 0, 0], true), BED);
    expect(round(sizeOf(across))).toEqual([10, 5, 20]);
  });

  it("hands the slicer a bed matrix and the chosen filament", () => {
    const objects = new Map([["a.stl", box()]]);
    const plate = plateReducer(startPlate("a.stl"), { type: "filament", id: 1, filament: 2 });
    const [only] = layoutOf(plate.items, objects, BED) ?? [];
    expect(only?.filament).toBe(2);
    expect(round(only?.matrix ?? [])).toEqual([1, 0, 0, 0, 1, 0, 0, 0, 1, 100, 50, 2.5]);
    expect(layoutOf(startPlate("b.stl").items, objects, BED)).toBeNull();
  });
});

describe("plate bounds", () => {
  it("tells a model off the bed from one too big for it", () => {
    const model = box();
    expect(checkBounds(footprint(model, moved(RESTING, 90, 0), BED), BED)).toBe("fits");
    expect(checkBounds(footprint(model, moved(RESTING, 91, 0), BED), BED)).toBe("off-bed");
    expect(checkBounds(footprint(model, scaled(RESTING, 11), BED), BED)).toBe("too-big");
    expect(boundsWarning("a.stl", "off-bed", BED)).toBe("a.stl hangs off the 200 × 100 × 80 mm build volume. Move it back or auto-arrange.");
    expect(boundsWarning("a.stl", "fits", BED)).toBeNull();
  });

  it("arranges models in rows around the middle without overlap", () => {
    const model = new THREE.Mesh(new THREE.BoxGeometry(80, 30, 10));
    const entries = [1, 2, 3].map((id) => ({ id, pose: RESTING, box: footprint(model, RESTING, BED) }));
    const poses = arrange(entries, BED, 10);
    const placed = [1, 2, 3].map((id) => footprint(model, poses.get(id) ?? RESTING, BED));
    expect(placed.map((p) => round(p.min))).toEqual([[-85, 5, 0], [5, 5, 0], [-40, -35, 0]]);
    expect(placed.every((p) => checkBounds(p, BED) === "fits")).toBe(true);
    expect(overlaps(placed[0], placed[1])).toBe(false);
  });

  it("finds a free place beside a model, or none on a full bed", () => {
    const model = box();
    const here = footprint(model, RESTING, BED);
    const next = beside(RESTING, here, [here], BED, 10);
    expect(next?.offset).toEqual([0, 20, 0]);
    const full = { min: [-100, -50, 0], max: [100, 50, 5] } satisfies typeof here;
    expect(beside(RESTING, here, [full], BED, 10)).toBeNull();
  });
});

describe("plate state", () => {
  it("duplicates, deletes and keeps a selection", () => {
    let plate = startPlate("a.stl");
    expect(needsLayout(plate)).toBe(false);
    plate = plateReducer(plate, { type: "filament", id: 1, filament: 3 });
    plate = plateReducer(plate, { type: "duplicate", id: 1, pose: moved(RESTING, 30, 0) });
    expect(plate.items.map((i) => [i.id, i.model, i.filament])).toEqual([[1, "a.stl", 3], [2, "a.stl", 3]]);
    expect(plate.selected).toBe(2);
    expect(needsLayout(plate)).toBe(true);
    expect(plateReducer(plate, { type: "clear-filaments" }).items.map((i) => i.filament)).toEqual([null, null]);
    plate = plateReducer(plate, { type: "filament-removed", filament: 2 });
    expect(plate.items[0].filament).toBe(2);
    plate = plateReducer(plate, { type: "filament-removed", filament: 2 });
    expect(plate.items[0].filament).toBeNull();
    plate = plateReducer(plate, { type: "remove", id: 2 });
    expect(plate.selected).toBe(1);
    plate = plateReducer(plate, { type: "remove", id: 1 });
    expect(plate).toEqual({ items: [], selected: null, nextId: 3 });
  });

  it("stops adding at the plate's limit", () => {
    let plate = startPlate("a.stl");
    for (let i = 0; i < MAX_PLATE_MODELS + 5; i++) plate = plateReducer(plate, { type: "add", model: "a.stl" });
    expect(plate.items).toHaveLength(64);
  });
});
