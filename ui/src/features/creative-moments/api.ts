import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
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
  /** Yes or No was picked, so the app doesn't ask again. */
  answered: boolean;
  cloudImageCents: number;
}

export type CreativeAction = "enable" | "mute" | "cloud_on" | "cloud_off";

const CREATIVE_CHANGED = "creative-moments-changed";
const CREATIVE_EVENT = "creative-moments";

async function loadCreative(): Promise<CreativeView | null> {
  const view = await call<CreativeView | null>("creative_moments");
  return view && typeof view.enabled === "boolean" ? view : null;
}

/** The saved choices, shared by the Yes/No notification and Settings: a change
 * in one shows in the other. `view` is null until read, and stays null where
 * Creative Moments isn't offered. */
export function useCreativeMoments() {
  const [view, setView] = useState<CreativeView | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const acting = useRef(false);

  useEffect(() => {
    if (!inShell()) return;
    // A change that lands while the first read is out is newer than that read.
    let waiting = true;
    function sync(event: Event) {
      waiting = false;
      setView((event as CustomEvent<CreativeView>).detail);
    }
    window.addEventListener(CREATIVE_CHANGED, sync);
    loadCreative().then(
      (next) => {
        if (waiting) setView(next);
      },
      () => {
        // Phones and older desktop builds do not offer Creative Moments.
      },
    );
    return () => {
      waiting = false;
      window.removeEventListener(CREATIVE_CHANGED, sync);
    };
  }, []);

  const act = useCallback(async (action: CreativeAction) => {
    if (acting.current) return;
    acting.current = true;
    setBusy(true);
    setError(null);
    try {
      const next = await call<CreativeView>("creative_moments_action", { action });
      window.dispatchEvent(new CustomEvent<CreativeView>(CREATIVE_CHANGED, { detail: next }));
    } catch (err) {
      setError(errorText(err));
    } finally {
      acting.current = false;
      setBusy(false);
    }
  }, []);

  return { view, busy, error, act };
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
