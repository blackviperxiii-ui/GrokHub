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
