// Personal and Settings can be open in different panes of the same window.
// Tell the other pane to reload after a successful write. The notification
// carries no Personal text, identifiers, or file content.
const changes = new EventTarget();
const EVENT = "personal-changed";

export function notifyPersonalChange(): void {
  changes.dispatchEvent(new Event(EVENT));
}

export function subscribePersonalChanges(listener: () => void): () => void {
  changes.addEventListener(EVENT, listener);
  return () => changes.removeEventListener(EVENT, listener);
}

export async function announcePersonalWrite<T>(write: Promise<T>): Promise<T> {
  const result = await write;
  notifyPersonalChange();
  return result;
}
