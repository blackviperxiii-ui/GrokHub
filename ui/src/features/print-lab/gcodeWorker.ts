import { openGcode3mf } from "@chestnutlabs/gcode-containers";
import { createWorkerHandler, irTransferList, type WorkerRequest, type WorkerResponse } from "@chestnutlabs/gcode-parser";
import { createBatteriesHandlerOptions } from "@chestnutlabs/gcode-parser/in-thread";
import { analyzeGcode, type GcodeAnalysis } from "./gcodeAnalysis";

export async function readGcode(file: Blob, plate: number): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  if (bytes[0] !== 0x50 || bytes[1] !== 0x4b) return new TextDecoder().decode(bytes);
  const container = await openGcode3mf(bytes);
  const reader = container.openPlate(plate).getReader();
  const decoder = new TextDecoder();
  const chunks: string[] = [];
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (value) chunks.push(decoder.decode(value, { stream: true }));
    }
    chunks.push(decoder.decode());
  } finally {
    reader.releaseLock?.();
  }
  return chunks.join("");
}

export function createAnalysisWorkerHandler(
  post: (message: WorkerResponse, transfer?: ArrayBuffer[]) => void,
): (message: WorkerRequest) => void {
  const requests = new Map<number, { file: Blob; plate: number; cancelled: boolean }>();

  const handle = createWorkerHandler((message, transfer) => {
    const request = requests.get(message.id);
    if (message.type !== "done" || !request) {
      if (message.type === "error" || message.type === "cancelled") requests.delete(message.id);
      post(message, transfer);
      return;
    }
    void (async () => {
      try {
        const text = await readGcode(request.file, message.metadata?.plates?.parsed ?? request.plate);
        if (request.cancelled) {
          post({ v: message.v, type: "cancelled", id: message.id });
          return;
        }
        const analysis = analyzeGcode(text, message.ir, message.metadata);
        if (message.ir.segments.count === 0 || analysis.layers.length === 0) {
          throw new Error("This file contains no printable toolpath.");
        }
        const first = analysis.channels.flow;
        message.ir.segments.modal = { ...message.ir.segments.modal, toolPower: first };
        message.ir.header.capabilities.toolPower = "known";
        const buffers = new Set(transfer ?? irTransferList(message.ir));
        for (const channel of Object.values(analysis.channels)) {
          if (channel.buffer instanceof ArrayBuffer) buffers.add(channel.buffer);
        }
        const enriched: typeof message & { analysis: GcodeAnalysis } = { ...message, analysis };
        post(enriched, [...buffers]);
      } catch (error) {
        post({
          v: message.v,
          type: "error",
          id: message.id,
          error: {
            code: "E_PREVIEW_ANALYSIS",
            message: error instanceof Error ? error.message : String(error),
          },
        });
      } finally {
        requests.delete(message.id);
      }
    })();
  }, createBatteriesHandlerOptions());

  return (message) => {
    if (message.type === "parse") {
      const input = message.input;
      if (input instanceof Blob) {
        requests.set(message.id, { file: input, plate: message.opts?.plate ?? 0, cancelled: false });
      }
    } else {
      const request = requests.get(message.id);
      if (request) request.cancelled = true;
    }
    handle(message);
  };
}
