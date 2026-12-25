export function decodeBase64(data: string): ArrayBuffer {
  const binary = atob(data);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
  return bytes.buffer;
}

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
