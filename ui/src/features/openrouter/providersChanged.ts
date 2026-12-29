/** Heard by a chat that waits for an AI to answer it. */
export const PROVIDERS_CHANGED = "nyx:providers-changed";

export function announceProviders() {
  window.dispatchEvent(new Event(PROVIDERS_CHANGED));
}
