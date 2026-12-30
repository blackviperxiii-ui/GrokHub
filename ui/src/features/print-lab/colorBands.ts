import type { SettingValue } from "./sessionApi";
import { isSoft } from "./slotMapping";

export interface ColorBand {
  z: number;
  filament: number;
}

/** A stretch of height that prints with one filament. */
export interface ColorZone {
  from: number;
  /** Null for the last one, which goes on to the top. */
  to: number | null;
  /** From 1. */
  filament: number;
}

const NONE: ColorBand[] = [];

export function bandsOf(value: SettingValue | null | undefined): ColorBand[] {
  return Array.isArray(value) ? value : NONE;
}

/** What prints from the bed up to `height`, below the first change with `base`.
 * Heights over the top of the model change nothing, so they are left out. */
export function zonesOf(bands: ColorBand[], height: number, base = 1): ColorZone[] {
  const zones: ColorZone[] = [{ from: 0, to: null, filament: base }];
  for (const { z, filament } of bands) {
    if (z >= height) break;
    const last = zones[zones.length - 1];
    if (last.filament === filament) continue;
    last.to = z;
    zones.push({ from: z, to: null, filament });
  }
  return zones;
}

/** The change to offer after the ones there are: 5 mm up, on the next filament. */
export function nextBand(bands: ColorBand[], filaments: number): ColorBand {
  const last = bands[bands.length - 1];
  return { z: (last?.z ?? 0) + 5, filament: ((last?.filament ?? 1) % Math.max(filaments, 1)) + 1 };
}

function plain(material: string): string {
  return material.toUpperCase().replace(/[\s+]+/g, "");
}

const CFS_SLOT = /^[A-Z][1-4]$/;

/** How many slots to count with: one for each filament, and up to the last
 * CFS slot with something in it. */
export function slotCount(filaments: number, loaded: Readonly<Record<string, string>>): number {
  const places = Object.keys(loaded).filter((name) => CFS_SLOT.test(name))
    .map((name) => (name.charCodeAt(0) - 65) * 4 + Number(name[1]));
  return Math.max(filaments, ...places);
}

/** A slot for each filament of a banded print whose slots nobody chose: loaded
 * ones of its material first, each used once, so no two bands share a color by
 * accident. Null leaves the filament to the next free slot. */
export function bandSlots(materials: string[], loaded: Readonly<Record<string, string>>): (string | null)[] {
  const free = Object.keys(loaded).filter((name) => CFS_SLOT.test(name)).sort();
  return materials.map((material) => {
    if (isSoft(material)) return null;
    const at = free.findIndex((name) => plain(loaded[name]) === plain(material));
    return at < 0 ? null : free.splice(at, 1)[0];
  });
}
