import { afterEach, expect, it, vi } from "vitest";
import { openModel } from "./openModel";

/** The jobs handed to a worker, each answered by the test. */
const jobs: { size: number; answer: () => void }[] = [];

class TestWorker {
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onerror: unknown = null;
  terminate() {}
  postMessage(job: { bytes: ArrayBuffer }) {
    jobs.push({
      size: job.bytes.byteLength,
      answer: () => this.onmessage?.({ data: { kind: "failed", text: "done" } }),
    });
  }
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

afterEach(() => vi.unstubAllGlobals());

it("lets go of a model cancelled while two others are being read", async () => {
  vi.stubGlobal("Worker", TestWorker);
  const read = (size: number, signal?: AbortSignal) =>
    openModel("stl", new ArrayBuffer(size), signal).then(() => "opened", (err: Error) => err.message);
  const first = read(1);
  const second = read(2);
  const closed = new AbortController();
  let cancelled = "";
  void read(3, closed.signal).then((text) => { cancelled = text; });
  const fourth = read(4);
  await settle();
  expect(jobs.map((job) => job.size)).toEqual([1, 2]);

  closed.abort(new Error("closed"));
  await settle();
  expect(cancelled).toBe("closed");

  // The place it held in the queue goes to the next model.
  jobs[0].answer();
  await settle();
  expect(jobs.map((job) => job.size)).toEqual([1, 2, 4]);
  jobs[1].answer();
  jobs[2].answer();
  expect(await Promise.all([first, second, fourth])).toEqual(["done", "done", "done"]);
});

it("turns a worker skipped reply into PreviewTooLargeError with thumbnail and source", async () => {
  vi.resetModules();
  const { openModel: freshOpenModel } = await import("./openModel");
  class SkipWorker {
    onmessage: ((event: { data: unknown }) => void) | null = null;
    onerror: unknown = null;
    terminate() {}
    postMessage(job: { bytes: ArrayBuffer }) {
      queueMicrotask(() => {
        this.onmessage?.({
          data: {
            kind: "skipped",
            thumbnail: "data:image/png;base64,iVBORw0KGgo=",
            ownFilaments: true,
            bytes: job.bytes,
          },
        });
      });
    }
  }
  vi.stubGlobal("Worker", SkipWorker);
  const input = new ArrayBuffer(12);
  await expect(freshOpenModel("3mf", input)).rejects.toMatchObject({
    code: "PREVIEW_TOO_LARGE",
    thumbnail: "data:image/png;base64,iVBORw0KGgo=",
    ownFilaments: true,
    source: input,
  });
});

it("extracts embedded thumbnail on the no-worker page path when a 3MF exceeds the cap", async () => {
  vi.resetModules();
  const { openModel: freshOpenModel } = await import("./openModel");
  const { zipSync } = await import("three/examples/jsm/libs/fflate.module.js");
  vi.stubGlobal("Worker", undefined);
  const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]);
  const archive = zipSync({
    "3D/model.model": new Uint8Array([1, 2, 3]),
    "Metadata/plate_1.png": png,
    "Metadata/model_settings.config": new TextEncoder().encode("<config/>"),
  }).buffer as ArrayBuffer;
  const view = new DataView(archive);
  const decoder = new TextDecoder();
  for (let off = 0; off < archive.byteLength - 46; off++) {
    if (view.getUint32(off, true) === 0x02014b50) {
      const nameLen = view.getUint16(off + 28, true);
      if (decoder.decode(new Uint8Array(archive, off + 46, nameLen)) === "3D/model.model") {
        view.setUint32(off + 24, 129 * 1024 * 1024, true);
        break;
      }
    }
  }
  await expect(freshOpenModel("3mf", archive)).rejects.toMatchObject({
    code: "PREVIEW_TOO_LARGE",
    ownFilaments: true,
    source: archive,
  });
  try {
    await freshOpenModel("3mf", archive);
  } catch (err) {
    expect((err as { thumbnail: string | null }).thumbnail).toMatch(/^data:image\/png;base64,/);
  }
});
