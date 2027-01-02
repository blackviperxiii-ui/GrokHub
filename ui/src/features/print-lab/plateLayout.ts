import * as THREE from "three";
import { boundsMm } from "./loadMesh";
import type { Vec3 } from "./plateApi";
import { moved, type PlateItem } from "./plateState";
import type { PlacedModel } from "./sliceApi";
import { bedMatrixFromStreamed, type Streamed3mfPlacement } from "./stream3mfPlacement";
import { bedMatrix, placeModel, type ModelPose } from "./ViewportScene";
import type { BuildVolume } from "./volume";

/** Room between arranged models, enough for a brim. */
export const ARRANGE_GAP_MM = 12;
const ROUNDING_MM = 0.01;

/** A model's box on the bed, measured from the middle of the bed. */
export interface Footprint {
  min: Vec3;
  max: Vec3;
}

export type BoundsVerdict = "fits" | "off-bed" | "too-big";

/** Measuring walks every point, so dragging one model doesn't measure the rest again. */
const measured = new WeakMap<THREE.Object3D, { volume: BuildVolume; poses: WeakMap<ModelPose, Footprint> }>();

export function footprint(object: THREE.Object3D, pose: ModelPose, volume: BuildVolume): Footprint {
  let known = measured.get(object);
  if (known?.volume !== volume) {
    known = { volume, poses: new WeakMap() };
    measured.set(object, known);
  }
  const found = known.poses.get(pose);
  if (found) return found;
  const box = boundsMm(placeModel(object, pose, false, volume));
  const next: Footprint = { min: box.min.toArray(), max: box.max.toArray() };
  known.poses.set(pose, next);
  return next;
}

export function sizeOf({ min, max }: Footprint): Vec3 {
  return [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
}

export function checkBounds(box: Footprint, volume: BuildVolume): BoundsVerdict {
  const [x, y, z] = volume.size;
  const size = sizeOf(box);
  if (size.some((s, i) => s > volume.size[i] + ROUNDING_MM)) return "too-big";
  const low: Vec3 = [-x / 2, -y / 2, 0];
  const high: Vec3 = [x / 2, y / 2, z];
  const inside = low.every((l, i) => box.min[i] >= l - ROUNDING_MM && box.max[i] <= high[i] + ROUNDING_MM);
  return inside ? "fits" : "off-bed";
}

export function boundsWarning(model: string, verdict: BoundsVerdict, volume: BuildVolume): string | null {
  const [x, y, z] = volume.size.map((v) => Math.round(v * 10) / 10);
  switch (verdict) {
    case "fits":
      return null;
    case "off-bed":
      return `${model} hangs off the ${x} × ${y} × ${z} mm build volume. Move it back or auto-arrange.`;
    case "too-big":
      return `${model} is bigger than the ${x} × ${y} × ${z} mm build volume. Scale it down or turn it.`;
    default: {
      const never: never = verdict;
      return never;
    }
  }
}

function centerOn(pose: ModelPose, box: Footprint, x: number, y: number): ModelPose {
  const next = moved(pose, x - (box.min[0] + box.max[0]) / 2, y - (box.min[1] + box.max[1]) / 2);
  const [ox, oy] = next.offset ?? [0, 0, 0];
  return { ...next, offset: [ox, oy, 0], dropToBed: true };
}

/** Pack models in rows from the middle of the bed outward, deepest first. */
export function arrange(entries: { id: number; pose: ModelPose; box: Footprint }[], volume: BuildVolume, gap = ARRANGE_GAP_MM): Map<number, ModelPose> {
  const width = volume.size[0];
  const order = [...entries].sort((a, b) => sizeOf(b.box)[1] - sizeOf(a.box)[1] || a.id - b.id);
  const rows: { items: typeof order; width: number; depth: number }[] = [];
  for (const entry of order) {
    const [w, d] = sizeOf(entry.box);
    const row = rows.at(-1);
    if (row && row.width + gap + w <= width) {
      row.items.push(entry);
      row.width += gap + w;
      row.depth = Math.max(row.depth, d);
    } else {
      rows.push({ items: [entry], width: w, depth: d });
    }
  }
  const depth = rows.reduce((sum, row) => sum + row.depth, 0) + gap * Math.max(0, rows.length - 1);
  const poses = new Map<number, ModelPose>();
  let top = depth / 2;
  for (const row of rows) {
    let left = -row.width / 2;
    for (const entry of row.items) {
      const [w] = sizeOf(entry.box);
      poses.set(entry.id, centerOn(entry.pose, entry.box, left + w / 2, top - row.depth / 2));
      left += w + gap;
    }
    top -= row.depth + gap;
  }
  return poses;
}

export function overlaps(a: Footprint, b: Footprint, gap = 0): boolean {
  return [0, 1].every((i) => a.min[i] < b.max[i] + gap && b.min[i] < a.max[i] + gap);
}

/** The nearest free place beside `box`, or null when the bed is full. */
export function beside(pose: ModelPose, box: Footprint, others: Footprint[], volume: BuildVolume, gap = ARRANGE_GAP_MM): ModelPose | null {
  const [w, d] = sizeOf(box);
  const cx = (box.min[0] + box.max[0]) / 2;
  const cy = (box.min[1] + box.max[1]) / 2;
  const spots: [number, number][] = [];
  const reach = Math.min(12, Math.ceil(Math.max(volume.size[0] / (w + gap), volume.size[1] / (d + gap))));
  for (let i = -reach; i <= reach; i++) {
    for (let j = -reach; j <= reach; j++) {
      if (i !== 0 || j !== 0) spots.push([i * (w + gap), j * (d + gap)]);
    }
  }
  spots.sort((a, b) => Math.hypot(...a) - Math.hypot(...b) || b[0] - a[0] || b[1] - a[1]);
  for (const [dx, dy] of spots) {
    const spot: Footprint = {
      min: [cx + dx - w / 2, cy + dy - d / 2, 0],
      max: [cx + dx + w / 2, cy + dy + d / 2, box.max[2] - box.min[2]],
    };
    if (checkBounds(spot, volume) === "fits" && !others.some((o) => overlaps(spot, o, gap / 2))) {
      return centerOn(pose, box, cx + dx, cy + dy);
    }
  }
  return null;
}

/** Whether two models share bed space. Edges that only touch don't count. */
export function collides(a: Footprint, b: Footprint): boolean {
  return overlaps(a, b, -ROUNDING_MM);
}

/** `beside`, and when its grid finds nothing, the nearest free place next to
 * another model or the edge of the bed. */
export function clearSpot(pose: ModelPose, box: Footprint, others: Footprint[], volume: BuildVolume): ModelPose | null {
  const near = beside(pose, box, others, volume);
  if (near) return near;
  const [w, d, h] = sizeOf(box);
  const cx = (box.min[0] + box.max[0]) / 2;
  const cy = (box.min[1] + box.max[1]) / 2;
  const gap = ARRANGE_GAP_MM / 2;
  const along = (axis: 0 | 1, size: number, here: number) => {
    const reach = (volume.size[axis] - size) / 2;
    return [here, reach, -reach, ...others.flatMap((o) => [o.max[axis] + gap + size / 2, o.min[axis] - gap - size / 2])];
  };
  const ys = along(1, d, cy);
  const spots = along(0, w, cx).flatMap((x) => ys.map((y): [number, number] => [x, y]));
  spots.sort((a, b) => Math.hypot(a[0] - cx, a[1] - cy) - Math.hypot(b[0] - cx, b[1] - cy) || b[0] - a[0] || b[1] - a[1]);
  for (const [x, y] of spots) {
    const spot: Footprint = { min: [x - w / 2, y - d / 2, 0], max: [x + w / 2, y + d / 2, h] };
    if (checkBounds(spot, volume) === "fits" && !others.some((o) => overlaps(spot, o, gap - ROUNDING_MM))) {
      return centerOn(pose, box, x, y);
    }
  }
  return null;
}

/** What the slicer needs to put each model where the plate shows it. */
export function layoutOf(
  items: PlateItem[],
  objects: ReadonlyMap<string, THREE.Object3D>,
  volume: BuildVolume,
  streamed?: ReadonlyMap<string, Streamed3mfPlacement>,
): PlacedModel[] | null {
  const layout: PlacedModel[] = [];
  for (const item of items) {
    const object = objects.get(item.model);
    let matrix: number[] | null = null;
    if (object) {
      matrix = bedMatrix(object, item.pose, volume);
    } else {
      const placement = streamed?.get(item.model);
      if (placement) matrix = bedMatrixFromStreamed(placement, item.pose, volume);
    }
    if (!matrix) return null;
    layout.push({
      model: item.model,
      matrix,
      ...(item.filament === null ? {} : { filament: item.filament }),
    });
  }
  return layout;
}
