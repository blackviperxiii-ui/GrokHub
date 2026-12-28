/** A Pulse post Home asked to open, kept until Pulse shows and focuses it. */
let pending: string | null = null;
const listeners = new Set<() => void>();

export function requestPulsePost(id: string): void {
  pending = id;
  listeners.forEach((listener) => listener());
}

export function pendingPulsePost(): string | null {
  return pending;
}

export function clearPulsePost(id: string): void {
  if (pending === id) pending = null;
}

export function subscribePulsePost(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}
