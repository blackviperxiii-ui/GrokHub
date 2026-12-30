export type ModelFormat = "stl" | "3mf" | "obj" | "glb";

export function asModelFormat(value: string): ModelFormat | null {
  switch (value) {
    case "stl":
    case "3mf":
    case "obj":
    case "glb":
      return value;
    default:
      return null;
  }
}

/** The format of a model file, from its name. */
export function modelFormatOf(name: string): ModelFormat | null {
  return asModelFormat(name.slice(name.lastIndexOf(".") + 1).toLowerCase());
}
