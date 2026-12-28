import type { WorkerRequest } from "@chestnutlabs/gcode-parser";
import { createAnalysisWorkerHandler } from "./gcodeWorker";

const handle = createAnalysisWorkerHandler((message, transfer) => {
  self.postMessage(message, { transfer: transfer ?? [] });
});

self.addEventListener("message", (event: MessageEvent<WorkerRequest>) => handle(event.data));
