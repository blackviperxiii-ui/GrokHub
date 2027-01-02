import type { ModelFormat } from "./decode";
import { extract3mfThumbnail, hasOwnFilaments, isPainted, isPreviewTooLargeError, loadMesh } from "./loadMesh";
import { packMesh, type PackedMesh } from "./meshTransfer";
import { stream3mfPlacement, type Streamed3mfPlacement } from "./stream3mfPlacement";
import type { ModelPose } from "./ViewportScene";
import { XmlParser } from "./xmlDocument";

export type MeshJob =
  | { kind?: "load"; format: ModelFormat; bytes: ArrayBuffer }
  | { kind: "measure-3mf"; bytes: ArrayBuffer; poses: ModelPose[] };

export type MeshReply =
  | { kind: "parsed"; packed: PackedMesh; ownFilaments: boolean; painted: boolean; bytes: ArrayBuffer }
  /** The 3MF preview data exceeded safe limits; carry only a bounded thumbnail. */
  | { kind: "skipped"; thumbnail: string | null; ownFilaments: boolean; bytes: ArrayBuffer }
  /** Bounds measured by streaming XML without building a DOM or render mesh. */
  | { kind: "measured"; placement: Streamed3mfPlacement; bytes: ArrayBuffer }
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

async function handleJob(job: MeshJob): Promise<{ reply: MeshReply; transfer: ArrayBuffer[] }> {
  if (job.kind === "measure-3mf") {
    const placement = stream3mfPlacement(job.bytes, job.poses);
    return { reply: { kind: "measured", placement, bytes: job.bytes }, transfer: [job.bytes] };
  }

  const { format, bytes } = job;
  let model;
  try {
    model = await loadMesh(format, bytes, ARCHIVE_MAX);
  } catch (error) {
    if (format === "3mf" && isPreviewTooLargeError(error)) {
      const thumbnail = error.thumbnail ?? extract3mfThumbnail(bytes);
      const ownFilaments = error.ownFilaments || hasOwnFilaments(bytes);
      return { reply: { kind: "skipped", thumbnail, ownFilaments, bytes }, transfer: [bytes] };
    }
    // The loaders reach for `document` when a model has pictures in it.
    if (error instanceof ReferenceError) return { reply: { kind: "page", bytes }, transfer: [bytes] };
    throw error;
  }
  const made = packMesh(model);
  if (!made) return { reply: { kind: "page", bytes }, transfer: [bytes] };
  const ownFilaments = format === "3mf" && hasOwnFilaments(bytes);
  const painted = format === "3mf" && !ownFilaments && isPainted(bytes, ARCHIVE_MAX);
  return { reply: { kind: "parsed", packed: made.packed, ownFilaments, painted, bytes }, transfer: [...made.transfer, bytes] };
}

self.addEventListener("message", (event: MessageEvent<MeshJob>) => {
  void handleJob(event.data)
    .catch((error: unknown) => ({ reply: failed(error), transfer: [] }))
    .then(({ reply, transfer }) => self.postMessage(reply, { transfer }));
});
