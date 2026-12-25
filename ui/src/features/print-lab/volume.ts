export const K2_PLUS_VOLUME_MM = 350;

export interface BoundsMm {
  x: number;
  y: number;
  z: number;
}

export function fitsBuildVolume(size: BoundsMm, volume = K2_PLUS_VOLUME_MM): boolean {
  return size.x <= volume && size.y <= volume && size.z <= volume;
}

export function formatSize(size: BoundsMm): string {
  const n = (v: number) => (Math.round(v * 10) / 10).toString();
  return `${n(size.x)} × ${n(size.y)} × ${n(size.z)} mm`;
}
