import { call, currentWindow, inShell } from "../../transport";
import { asModelFormat } from "../print-lab/decode";
import { decodeBase64 } from "./base64";
import type { RenderedModel } from "./render";

interface Job {
  kind: "render" | "tag";
  hash: string;
  format: string;
  bytesBase64?: string;
}

const IDLE_MS = 5000;
const BETWEEN_MS = 250;

async function render(format: NonNullable<ReturnType<typeof asModelFormat>>, bytes: ArrayBuffer): Promise<RenderedModel> {
  const module = await import("./render");
  return module.renderModel(format, bytes);
}

/** Process one indexed model. Returns true when there may be more work now. */
export async function processNextModel(renderJob = render): Promise<boolean> {
  const job = await call<Job | null>("pulse_models_next");
  if (!job) return false;
  const id = { hash: job.hash, format: job.format };
  switch (job.kind) {
    case "render": {
      const format = asModelFormat(job.format);
      if (!format || job.bytesBase64 === undefined) {
        await call("pulse_models_render_failed", {
          ...id,
          error: "The model format cannot be rendered.",
          permanent: true,
        });
        return true;
      }
      let result: RenderedModel;
      try {
        result = await renderJob(format, decodeBase64(job.bytesBase64));
      } catch (error) {
        const { UnreadableModel, PreviewUnavailable } = await import("./render");
        await call("pulse_models_render_failed", {
          ...id,
          error: error instanceof Error ? error.message : String(error),
          permanent: error instanceof UnreadableModel,
        });
        return !(error instanceof PreviewUnavailable);
      }
      try {
        await call("pulse_models_save_render", {
          ...id,
          contactSheet: result.contactSheet,
          thumbnail: result.thumbnail,
          geometry: result.geometry,
        });
      } catch (error) {
        await call("pulse_models_render_failed", {
          ...id,
          error: error instanceof Error ? error.message : String(error),
          permanent: false,
        });
        return false;
      }
      return true;
    }
    case "tag":
      return await call<boolean>("pulse_models_tag", id);
    default: {
      const exhaustive: never = job.kind;
      throw new Error(`Unknown model job: ${String(exhaustive)}`);
    }
  }
}

/** Start the background renderer in the desktop app's main window. */
export function startPulseModels(): () => void {
  if (!inShell()) return () => {};
  let stopped = false;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const run = async () => {
    let more = false;
    try {
      more = await processNextModel();
    } catch {
      // The next poll retries; previews must not interrupt the app.
    }
    if (!stopped) timer = setTimeout(() => void run(), more ? BETWEEN_MS : IDLE_MS);
  };

  void currentWindow()
    .then((window) => {
      if (!stopped && window.label === "main") {
        timer = setTimeout(() => void run(), 1500);
      }
    })
    .catch(() => {});

  return () => {
    stopped = true;
    if (timer !== undefined) clearTimeout(timer);
  };
}
