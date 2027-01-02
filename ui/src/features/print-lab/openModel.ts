import type { Object3D } from "three";
import type { ModelFormat } from "./decode";
import { extract3mfThumbnail, hasOwnFilaments, isPainted, isPreviewTooLargeError, loadMesh, PreviewTooLargeError } from "./loadMesh";
import type { MeshJob, MeshReply } from "./mesh.worker";
import { unpackMesh } from "./meshTransfer";

export interface OpenedModel {
  /** The caller owns it and hands it to `disposeMesh`. */
  object: Object3D;
  /** The file's bytes. The ones passed in went to the worker and back. */
  source: ArrayBuffer;
  /** Whether a 3MF says which filament each of its parts uses. */
  ownFilaments: boolean;
  /** Whether faces of a 3MF are painted, when it has no filaments of its own. */
  painted: boolean;
}

/** Parsing takes many times a file's size in memory, so few run at once. */
const MAX_WORKERS = 2;
/** One idle worker waits this long, ready for the next model. */
const IDLE_MS = 30_000;

let running = 0;
let idle: { worker: Worker; timer: ReturnType<typeof setTimeout> } | null = null;
const waiting: (() => void)[] = [];

function takeWorker(): Worker {
  if (idle) {
    const { worker, timer } = idle;
    clearTimeout(timer);
    idle = null;
    return worker;
  }
  return new Worker(new URL("./mesh.worker.ts", import.meta.url), { type: "module" });
}

function keepWorker(worker: Worker): void {
  if (idle) {
    worker.terminate();
    return;
  }
  const timer = setTimeout(() => {
    idle = null;
    worker.terminate();
  }, IDLE_MS);
  idle = { worker, timer };
}

/** Wait for a worker to finish. An aborted wait ends at once, so a model nobody
 * wants any more doesn't keep its bytes in the queue. */
function workerFreed(signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    const freed = () => {
      signal?.removeEventListener("abort", abort);
      resolve();
    };
    const abort = () => {
      const at = waiting.indexOf(freed);
      if (at >= 0) waiting.splice(at, 1);
      reject(signal?.reason as Error);
    };
    signal?.addEventListener("abort", abort, { once: true });
    waiting.push(freed);
  });
}

async function inWorker(job: MeshJob, signal?: AbortSignal): Promise<MeshReply> {
  signal?.throwIfAborted();
  while (running >= MAX_WORKERS) await workerFreed(signal);
  running += 1;
  try {
    signal?.throwIfAborted();
    const worker = takeWorker();
    return await new Promise<MeshReply>((resolve, reject) => {
      const settle = (done: () => void, reusable: boolean) => {
        signal?.removeEventListener("abort", abort);
        worker.onmessage = null;
        worker.onerror = null;
        if (reusable) keepWorker(worker);
        else worker.terminate();
        done();
      };
      const abort = () => settle(() => reject(signal?.reason as Error), false);
      signal?.addEventListener("abort", abort);
      worker.onmessage = (event: MessageEvent<MeshReply>) => settle(() => resolve(event.data), true);
      worker.onerror = (event) => settle(() => reject(new Error(event.message || "The model reader stopped working.")), false);
      worker.postMessage(job, [job.bytes]);
    });
  } finally {
    running -= 1;
    waiting.shift()?.();
  }
}

/** Parse a model away from the page, so a big file never freezes it. `bytes` is
 * handed over and can't be read afterwards; use `source` from the result. An
 * aborted `signal` stops the work. */
export async function openModel(format: ModelFormat, bytes: ArrayBuffer, signal?: AbortSignal): Promise<OpenedModel> {
  let source = bytes;
  if (typeof Worker !== "undefined") {
    const reply = await inWorker({ format, bytes }, signal);
    switch (reply.kind) {
      case "parsed":
        return { object: unpackMesh(reply.packed), source: reply.bytes, ownFilaments: reply.ownFilaments, painted: reply.painted };
      case "skipped":
        throw new PreviewTooLargeError({
          thumbnail: reply.thumbnail,
          ownFilaments: reply.ownFilaments,
          source: reply.bytes,
        });
      case "failed":
        throw new Error(reply.text);
      case "measured":
        throw new Error("Unexpected worker reply.");
      case "page":
        source = reply.bytes;
        break;
      default: {
        const exhaustive: never = reply;
        throw new Error(`Unknown reply: ${String(exhaustive)}`);
      }
    }
  }
  let object: Object3D;
  try {
    object = await loadMesh(format, source);
  } catch (error) {
    if (format === "3mf" && isPreviewTooLargeError(error)) {
      const thumbnail = error.thumbnail ?? extract3mfThumbnail(source);
      const ownFilaments = error.ownFilaments || hasOwnFilaments(source);
      throw new PreviewTooLargeError({ thumbnail, ownFilaments, source });
    }
    throw error;
  }
  const ownFilaments = format === "3mf" && hasOwnFilaments(source);
  return { object, source, ownFilaments, painted: format === "3mf" && !ownFilaments && isPainted(source) };
}
