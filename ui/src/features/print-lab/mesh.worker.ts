import type { ModelFormat } from "./decode";
import { hasOwnFilaments, isPainted, loadMesh } from "./loadMesh";
import { packMesh, type PackedMesh } from "./meshTransfer";
import { XmlParser } from "./xmlDocument";

export interface MeshJob {
  format: ModelFormat;
  bytes: ArrayBuffer;
}

export type MeshReply =
  | { kind: "parsed"; packed: PackedMesh; ownFilaments: boolean; painted: boolean; bytes: ArrayBuffer }
  /** The model has something only the page can read, such as a picture. */
  | { kind: "page"; bytes: ArrayBuffer }
  | { kind: "failed"; text: string };

/** A worker can unpack more than the page can without stopping it. */
const ARCHIVE_MAX = 384 * 1024 * 1024;

if (typeof DOMParser === "undefined") {
  (globalThis as { DOMParser?: unknown }).DOMParser = XmlParser;
}

function failed(error: unknown): MeshReply {
  return { kind: "failed", text: error instanceof Error ? error.message : String(error) };
}

async function parse({ format, bytes }: MeshJob): Promise<{ reply: MeshReply; transfer: ArrayBuffer[] }> {
  let model;
  try {
    model = await loadMesh(format, bytes, ARCHIVE_MAX);
  } catch (error) {
    // The loaders reach for `document` when a model has pictures in it.
    if (error instanceof ReferenceError) return { reply: { kind: "page", bytes }, transfer: [bytes] };
    throw error;
  }
  const made = packMesh(model);
  if (!made) return { reply: { kind: "page", bytes }, transfer: [bytes] };
  const ownFilaments = format === "3mf" && hasOwnFilaments(bytes);
  const painted = format === "3mf" && !ownFilaments && isPainted(bytes);
  return { reply: { kind: "parsed", packed: made.packed, ownFilaments, painted, bytes }, transfer: [...made.transfer, bytes] };
}

self.addEventListener("message", (event: MessageEvent<MeshJob>) => {
  void parse(event.data)
    .catch((error: unknown) => ({ reply: failed(error), transfer: [] }))
    .then(({ reply, transfer }) => self.postMessage(reply, { transfer }));
});
