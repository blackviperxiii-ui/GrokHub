import type { CodeTok } from "../../md";
import type { ShikiWorkerRequest, ShikiWorkerResponse } from "./shikiHighlight.worker";

type HighlightFn = (lang: string, code: string) => Promise<[CodeTok, string][][] | null>;

let worker: Worker | null = null;
let workerFailed = false;
let nextId = 1;
const pending = new Map<
  number,
  { resolve: (v: [CodeTok, string][][] | null) => void }
>();

/** Test override. Null restores the default worker/main path. */
let testOverride: HighlightFn | null = null;

export function setShikiHighlightForTests(fn: HighlightFn | null): void {
  testOverride = fn;
}

function handleWorkerMessage(event: MessageEvent<ShikiWorkerResponse>): void {
  const data = event.data;
  const entry = pending.get(data.id);
  if (!entry) return;
  pending.delete(data.id);
  entry.resolve(data.ok ? data.lines : null);
}

function getWorker(): Worker | null {
  if (workerFailed) return null;
  if (worker) return worker;
  if (typeof Worker === "undefined") {
    workerFailed = true;
    return null;
  }
  try {
    worker = new Worker(new URL("./shikiHighlight.worker.ts", import.meta.url), {
      type: "module",
    });
    worker.onmessage = handleWorkerMessage;
    worker.onerror = () => {
      workerFailed = true;
      for (const [, entry] of pending) entry.resolve(null);
      pending.clear();
      try {
        worker?.terminate();
      } catch {
        // ignore
      }
      worker = null;
    };
    return worker;
  } catch {
    workerFailed = true;
    return null;
  }
}

async function highlightOnMain(lang: string, code: string): Promise<[CodeTok, string][][] | null> {
  // Lazy so the main chunk does not pay for shiki/core when the worker works.
  const { highlightWithShiki } = await import("./shikiCore");
  return highlightWithShiki(lang, code);
}

function highlightOnWorker(lang: string, code: string): Promise<[CodeTok, string][][] | null> {
  const w = getWorker();
  if (!w) return highlightOnMain(lang, code);
  const id = nextId++;
  return new Promise((resolve) => {
    pending.set(id, { resolve });
    const msg: ShikiWorkerRequest = { id, lang, code };
    try {
      w.postMessage(msg);
    } catch {
      pending.delete(id);
      resolve(null);
    }
  });
}

/** Prefer the worker; fall back to a lazy main-thread Shiki load, then to
 * null (caller keeps `codeTokens`). Never throws. */
export async function highlightCodeBlock(
  lang: string,
  code: string,
): Promise<[CodeTok, string][][] | null> {
  if (testOverride) {
    try {
      return await testOverride(lang, code);
    } catch {
      return null;
    }
  }
  try {
    return await highlightOnWorker(lang, code);
  } catch {
    return null;
  }
}
