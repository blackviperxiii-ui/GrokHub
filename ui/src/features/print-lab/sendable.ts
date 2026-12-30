import type { ModelFile } from "./api";

/** A sliced file, which is the only kind a printer takes. A plain .3mf is a
 * project that still has to be sliced. */
export function isSendable(name: string): boolean {
  const lower = name.toLowerCase();
  return lower.endsWith(".gcode.3mf") || lower.endsWith(".gcode");
}

/** The sliced files in the library, newest first. */
export function readyToPrint(files: ModelFile[]): string[] {
  return files
    .filter((file) => isSendable(file.name))
    .sort((a, b) => (b.modified ?? 0) - (a.modified ?? 0) || a.name.localeCompare(b.name))
    .map((file) => file.name);
}
