import type { OpenRouterView } from "../../api";

/** OpenRouter on a fresh install, for tests. */
export const DISCONNECTED: OpenRouterView = {
  connection: "disconnected",
  pause: null,
  offline: false,
  freeOnly: false,
  pick: null,
  roster: [],
  rosterReadMs: 0,
  paid: [],
  paidReady: false,
  freeCloud: true,
  retain: false,
  freeLimit: null,
  freeRemaining: null,
  today: null,
  freeModels: 0,
  freeContext: null,
  savedAnswers: { on: true, kept: 0, savedThisWeek: 0 },
  stale: false,
  dataPolicy: "",
  keysPage: "https://openrouter.ai/settings/keys",
  keychainHelp: "This computer's keychain can't be reached.",
};
