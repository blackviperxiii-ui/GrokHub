import { highlightWithShiki } from "./shikiCore";
import type { CodeTok } from "../../md";

export type ShikiWorkerRequest = {
  id: number;
  lang: string;
  code: string;
};

export type ShikiWorkerResponse =
  | { id: number; ok: true; lines: [CodeTok, string][][] }
  | { id: number; ok: false };

type WorkerScope = {
  onmessage: ((event: MessageEvent<ShikiWorkerRequest>) => void) | null;
  postMessage: (message: ShikiWorkerResponse) => void;
};

const worker = self as unknown as WorkerScope;

worker.onmessage = (event: MessageEvent<ShikiWorkerRequest>) => {
  const { id, lang, code } = event.data;
  void highlightWithShiki(lang, code).then((lines) => {
    const response: ShikiWorkerResponse =
      lines === null ? { id, ok: false } : { id, ok: true, lines };
    worker.postMessage(response);
  });
};
