import type { OpenRouterFreeModel, OpenRouterView } from "../../api";
import { DISCONNECTED } from "../openrouter/fixtures";

function model(id: string, name: string, over: Partial<OpenRouterFreeModel> = {}): OpenRouterFreeModel {
  return { id, name, tools: true, vision: false, trains: false, retains: true, place: null, note: null, ...over };
}

/** A connected account on "Free — automatic" that keeps training models out, for tests. */
export const FREE_VIEW: OpenRouterView = {
  ...DISCONNECTED,
  connection: "connected",
  freeOnly: true,
  freeLimit: 50,
  freeRemaining: 47,
  freeModels: 5,
  retain: true,
  rosterReadMs: Date.UTC(2026, 11, 29, 12),
  paidReady: true,
  roster: [
    model("z-ai/glm-5.3:free", "GLM 5.3", { place: 1 }),
    model("recursive/flint-v1.1:free", "Flint v1.1", { place: 2 }),
    model("google/gemma-4-31b-it:free", "Gemma 4 31B", { place: 3, vision: true }),
    model("google/gemma-4-26b-a4b-it:free", "Gemma 4 26B", { place: 4, vision: true }),
    model("openrouter/free", "Free Models Router", { place: 5, vision: true, trains: null, retains: null }),
    model("liquid/lfm-3-1.7b:free", "LFM 3 1.7B", { tools: false }),
    model("particle-ai/particle-1:free", "Particle 1", { trains: true, note: "accountPrivacy" }),
  ],
  paid: [
    { id: "vendor/reasoner", priceIn: 0.5, priceOut: 2.5 },
    { id: "vendor/tiny", priceIn: 0.02, priceOut: 0.08 },
  ],
};
