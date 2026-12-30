import { call } from "../../transport";

/** Whether to ask about free cloud models: `now` comes once per person, and
 * `later` means OpenRouter isn't connected yet. */
export type FreeCloudAsk = "later" | "now" | "never";

export function askFreeCloud(): Promise<FreeCloudAsk> {
  return call<FreeCloudAsk>("ask_free_cloud");
}
