import { call, inShell, subscribe } from "../../transport";

export interface CreativePicture {
  conversationId: string;
  picture: string;
  caption: string;
  atMs: number;
}

export interface CreativeView {
  enabled: boolean;
  cloud: boolean;
  snoozedUntil: number;
  dailyCapCents: number;
  monthlyCapCents: number;
  spentTodayCents: number;
  spentMonthCents: number;
  cloudImageCents: number;
  latest: CreativePicture | null;
}

export type CreativeAction = "enable" | "mute" | "snooze" | "resume" | "cloud_on" | "cloud_off";

export const CREATIVE_CHANGED = "creative-moments-changed";
const CREATIVE_EVENT = "creative-moments";

export async function loadCreative(): Promise<CreativeView | null> {
  const view = await call<CreativeView | null>("creative_moments");
  return view && typeof view.enabled === "boolean" ? view : null;
}

function changed(view: CreativeView): CreativeView {
  window.dispatchEvent(new CustomEvent<CreativeView>(CREATIVE_CHANGED, { detail: view }));
  return view;
}

export async function actCreative(action: CreativeAction): Promise<CreativeView> {
  return changed(await call<CreativeView>("creative_moments_action", { action }));
}

export async function saveCreativeCaps(dailyCents: number, monthlyCents: number): Promise<CreativeView> {
  return changed(await call<CreativeView>("creative_moments_caps", { dailyCents, monthlyCents }));
}

export function onCreativePicture(handler: (picture: CreativePicture) => void): () => void {
  if (!inShell()) return () => {};
  let live = true;
  let stop: (() => void) | undefined;
  void subscribe<CreativePicture>(CREATIVE_EVENT, (picture) => {
    if (live && picture && typeof picture.conversationId === "string" && typeof picture.picture === "string") {
      handler(picture);
    }
  }).then(
    (unlisten) => {
      if (live) stop = unlisten;
      else unlisten();
    },
    () => {},
  );
  return () => {
    live = false;
    stop?.();
  };
}
