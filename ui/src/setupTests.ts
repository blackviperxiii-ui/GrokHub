import "@testing-library/jest-dom/vitest";
import { configure } from "@testing-library/react";
// vmThreads contexts don't carry Node's web streams; the web transport reads
// its event stream through one. (Imported by name: the UI has no Node types.)
if (typeof globalThis.ReadableStream === "undefined") {
  const streams = "node:stream/web";
  const { ReadableStream } = (await import(/* @vite-ignore */ streams)) as { ReadableStream: unknown };
  Object.assign(globalThis, { ReadableStream });
}
// jsdom draws nothing on a canvas and logs a warning for each try; the orb
// (Orb.tsx) checks for a missing context and simply doesn't paint.
HTMLCanvasElement.prototype.getContext = (() => null) as typeof HTMLCanvasElement.prototype.getContext;
// The Windows CI job runs these tests beside the sidecar's cargo build, where
// a first render can pass findBy's 1 s default (Code.test.tsx, beta 8dcaebd8:
// 1.26 s). UI_TEST_SLOW gives findBy and waitFor 5 s there; the checks are
// the same.
const env = (globalThis as { process?: { env?: Record<string, string | undefined> } }).process?.env;
if (env?.UI_TEST_SLOW) configure({ asyncUtilTimeout: 5000 });
