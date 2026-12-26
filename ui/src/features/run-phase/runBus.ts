import type { ChatEnvelope } from "../../api";

type RunListener = (envelope: ChatEnvelope) => void;

const listeners = new Set<RunListener>();

/** Chat already owns the one chat-event subscription. The phase pill listens here. */
export function publishRunEvent(envelope: ChatEnvelope): void {
  for (const listener of listeners) listener(envelope);
}

export function onRunEvent(listener: RunListener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
