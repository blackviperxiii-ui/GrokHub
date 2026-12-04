import type { LocalAiView } from "../../api";

/** What the signed-out chat knows about this computer's own model.
 * `checking`: not read yet. `unavailable`: this device has no Local AI to
 * read (a phone, the web app). `ready`: a model is set up and switched on, so
 * chat answers with no account. `offer`: none is set up yet; `model` and
 * `size` name the one the hardware picker preselected. */
export type LocalOffer =
  | { kind: "checking" }
  | { kind: "unavailable" }
  | { kind: "ready" }
  | { kind: "offer"; model: string | null; size: string | null };

export function localOffer(view: LocalAiView | null | undefined): LocalOffer {
  if (view === undefined) return { kind: "checking" };
  if (view === null) return { kind: "unavailable" };
  // Paused, Throttled and Ramping up still have a model on disk.
  if (view.localUse.on && view.status.state !== "Not set up") return { kind: "ready" };
  const pick =
    view.picker.models.find((m) => m.preselected) ??
    view.picker.models.find((m) => m.bucket === "fast" || m.bucket === "ok");
  return { kind: "offer", model: pick?.name ?? null, size: pick?.size ?? null };
}
