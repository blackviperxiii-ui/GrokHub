export const K2_PLUS_VOLUME_MM = 350;

export interface BoundsMm {
  x: number;
  y: number;
  z: number;
}

export interface BuildVolume {
  machine: string;
  model: string;
  min: [number, number];
  size: [number, number, number];
}

export const DEFAULT_BUILD_VOLUME: BuildVolume = {
  machine: "Creality K2 Plus 0.4 nozzle",
  model: "K2 Plus",
  min: [0, 0],
  size: [K2_PLUS_VOLUME_MM, K2_PLUS_VOLUME_MM, K2_PLUS_VOLUME_MM],
};

/** Turning a model by 90° leaves rounding error in its size, so a model that is
 * exactly as big as the volume needs this much slack. */
const ROUNDING_MM = 0.001;

export function fitsBuildVolume(size: BoundsMm, volume = K2_PLUS_VOLUME_MM): boolean {
  return Math.max(size.x, size.y, size.z) <= volume + ROUNDING_MM;
}

/** Whether a model stays on the bed. Its bounds are measured from the middle of the bed. */
export function isOnBed(min: { x: number; y: number }, max: { x: number; y: number }, bed = K2_PLUS_VOLUME_MM): boolean {
  return Math.max(-min.x, max.x, -min.y, max.y) <= bed / 2 + ROUNDING_MM;
}

export function formatSize(size: BoundsMm): string {
  const n = (v: number) => (Math.round(v * 10) / 10).toString();
  return `${n(size.x)} × ${n(size.y)} × ${n(size.z)} mm`;
}
