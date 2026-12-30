import type { OpenRouterView } from "../../api";
import { PRODUCT_NAME } from "../../brand";

export const CONNECT = "Connect OpenRouter";
export const CONNECT_NOTE = `Use free AI models with a free OpenRouter account. Signing in lets ${PRODUCT_NAME} send your chats and relevant memory to OpenRouter. You can disconnect any time.`;
export const WAIT = "Waiting for OpenRouter. Finish signing in in your browser within 10 minutes. You can keep using the app meanwhile.";
export const REOPEN = "No OpenRouter tab, or closed it? Open this link:";
export const BY_HAND = "Your browser didn't open. Open this link to sign in:";
export const USE_CODE = "Use a code instead";
export const CODE_STEPS = "Sign in on OpenRouter's page. It shows a code. Copy it and paste it here within 10 minutes.";
export const USE_KEY = "Use an API key";
export const KEY_NOTE = "The key is checked with OpenRouter, then kept only in this computer's keychain.";
export const LOADING_MODELS = "Connected. Loading the free models…";
export const MODELS_LATE = `Connected. The free models haven't loaded yet. ${PRODUCT_NAME} keeps trying.`;
export const FREE = "Free — automatic";
export const FREE_AND_PAID = "Free and paid — automatic";
export const PAID_NOTE = "Paid models use the credit in your OpenRouter account.";
export const RATE_LIMITED = "OpenRouter is busy and asked for a short pause. Your key still works, and free models come back on their own.";
export const NO_CREDIT = "OpenRouter says this account owes credit, so its free models are paused too. Your key still works. Add credit, then choose Check now.";
export const RECONNECT_NEEDED = "OpenRouter no longer takes the saved key. Reconnect to keep using its models.";
export const NOT_ALLOWED = "A key is saved, but OpenRouter is off.";
export const TURN_ON = "Turn on OpenRouter";
export const OFFLINE = "Offline only is on, so nothing is sent to OpenRouter. Turn it off to connect or use its models.";
export const DISCONNECTED = "OpenRouter is disconnected and its key is gone from this computer.";
export const KEYS_LINK = "Delete the key on OpenRouter too";
export const CREDITS_PAGE = "https://openrouter.ai/settings/credits";

export const FREE_CLOUD = "Use free cloud models to save cost";
export const FREE_CLOUD_NOTE = "Auto tries this computer first, then a free model that can do the task, then a paid one.";
export const FREE_CLOUD_OFF_LINE = "Works once OpenRouter is connected.";

/** Which of OpenRouter's providers may see chats, by the saved data policy. */
export function policyLine({ dataPolicy: policy, retain, roster }: OpenRouterView): string {
  if (policy === "zdr") return "Chats go only to providers that keep nothing.";
  if (policy === "allow") return "Chats may go to providers that keep or train on them.";
  if (!retain) return "Chats go only to providers that don't keep them for training.";
  // The switch opens the door to these only when the OpenRouter account does too.
  return roster.some((m) => m.place !== null && m.trains)
    ? "Free models may keep chats. The ones marked Provider may train on prompts may learn from them, because your OpenRouter account allows it."
    : "Free models may keep chats, but don't train on them.";
}

/** OpenRouter's free day ends at midnight UTC; this is when that is here. */
export function dayEndsAt(now: Date): string {
  const end = new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate() + 1));
  return end.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}

export function dailyCapLine(limit: number | null, now: Date): string {
  const used = limit === null ? "Today's free requests are used up." : `Today's ${limit} free requests are used up.`;
  return `${used} They come back at ${dayEndsAt(now)}. Your key still works.`;
}

export function readyLine(count: number, remaining: number | null, limit: number | null): string {
  const models = `${count} free ${count === 1 ? "model is" : "models are"} ready.`;
  if (remaining === null) return models;
  const left = limit === null ? `${remaining}` : `${remaining} of ${limit}`;
  return `${models} ${left} free ${left === "1" ? "request" : "requests"} left today.`;
}
