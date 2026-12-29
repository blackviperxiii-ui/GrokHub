import { call } from "../../transport";

/** Today's free OpenRouter requests, as the app counts them for every window
 * (src-tauri/src/openrouter_account.rs). OpenRouter sets both limits. */
export interface FreeRequests {
  used: number;
  limit: number;
  /** OpenRouter itself has said both numbers today. */
  known: boolean;
  /** Kept for the person's own messages. */
  reserve: number;
  /** Unix ms: 00:00 UTC, when the day starts over. */
  resetAt: number;
  minuteUsed: number;
  perMinute: number;
  /** Unix ms: OpenRouter asked everyone to wait until then (0 = no). */
  pausedUntil: number;
  pause: "rateLimited" | "dailyCap" | "noCredit" | null;
}

/** Requests still to be had today. Never below zero, should OpenRouter count
 * more than its own limit. */
export function freeLeft({ used, limit }: Pick<FreeRequests, "used" | "limit">): number {
  return Math.max(limit - used, 0);
}

/** Null unless a free OpenRouter model answers this chat. */
export async function freeRequests(conversationId: string): Promise<FreeRequests | null> {
  const today = await call<FreeRequests | null>("free_requests", { conversationId });
  return typeof today?.used === "number" ? today : null;
}

/** This computer's own model could take a message now. */
export async function localModelReady(): Promise<boolean> {
  return (await call<boolean>("local_model_ready")) === true;
}
