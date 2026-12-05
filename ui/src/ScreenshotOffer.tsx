// Screenshot offer (the cabin's screenshot_offer_ui): with Settings → Behavior
// → Screenshot explain on, a screenshot saved in the last two minutes feeds
// "Explain this?" into the shared QuickChips strip. A tap attaches it and
// fills an empty composer; nothing is sent until the person sends.
import { useEffect, useState } from "react";
import type { StageOutcome } from "./api";
import { QuickChips, type StripChip } from "./Chips";
import {
  dismissScreenshotOffer,
  explainScreenshotOffer,
  getScreenshotOffer,
  OFFER_ENDED,
  SHOT_GONE,
  type ScreenshotOfferChip,
} from "./screenshotOfferApi";
import { inShell } from "./transport";

/** How often the folders are looked at while Chat is open (the cabin's tick). */
export const SHOT_POLL_MS = 30_000;

export type ShotStrip = {
  chips: StripChip[];
  busy: boolean;
  note: string | null;
  onTap: (id: string) => void;
};

/** Offer state for merging into Chat's QuickChips strip (Order 0.0897). */
export function useScreenshotOffer({
  conversationId,
  active,
  remote,
  busy,
  onAttached,
}: {
  conversationId: string;
  active: boolean;
  remote: boolean;
  busy: boolean;
  onAttached: (outcome: StageOutcome, prompt: string) => void;
}): ShotStrip {
  const [offer, setOffer] = useState<ScreenshotOfferChip | null>(null);
  const [working, setWorking] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const watching = active && !remote && inShell();

  useEffect(() => {
    if (!watching) return;
    let gone = false;
    function look() {
      if (document.hidden) return;
      getScreenshotOffer().then(
        (view) => {
          if (gone) return;
          setOffer(view.offer);
          if (!view.offer) setNote(null);
        },
        () => {},
      );
    }
    look();
    const timer = window.setInterval(look, SHOT_POLL_MS);
    window.addEventListener("focus", look);
    document.addEventListener("visibilitychange", look);
    return () => {
      gone = true;
      window.clearInterval(timer);
      window.removeEventListener("focus", look);
      document.removeEventListener("visibilitychange", look);
    };
  }, [watching]);

  const shown = watching ? offer : null;

  async function explain(current: ScreenshotOfferChip) {
    setWorking(true);
    setNote(null);
    try {
      const outcome = await explainScreenshotOffer(conversationId);
      onAttached(outcome, current.prompt);
      if (outcome.staged) setOffer(null);
      else setNote(outcome.error);
    } catch (err) {
      const why = String(err);
      setNote(why);
      if (why === SHOT_GONE || why === OFFER_ENDED) setOffer(null);
    } finally {
      setWorking(false);
    }
  }

  function notNow() {
    setOffer(null);
    setNote(null);
    void dismissScreenshotOffer().catch(() => {});
  }

  if (!shown) {
    return { chips: [], busy: false, note: null, onTap: () => {} };
  }

  const chips: StripChip[] = [
    {
      id: "shot:explain",
      label: working ? "Attaching…" : shown.label,
      title: shown.name,
      primary: true,
      hideable: false,
    },
    {
      id: "shot:dismiss",
      label: shown.dismiss,
      quiet: true,
      hideable: false,
    },
  ];

  return {
    chips,
    busy: busy || working,
    note,
    onTap: (id) => {
      if (id === "shot:explain") void explain(shown);
      else notNow();
    },
  };
}

/** Standalone strip for tests and non-Chat hosts. */
export function ScreenshotOffer({
  conversationId,
  active,
  remote,
  busy,
  onAttached,
}: {
  conversationId: string;
  active: boolean;
  remote: boolean;
  busy: boolean;
  onAttached: (outcome: StageOutcome, prompt: string) => void;
}) {
  const shot = useScreenshotOffer({ conversationId, active, remote, busy, onAttached });
  if (shot.chips.length === 0 && !shot.note) return null;
  return (
    <>
      <QuickChips chips={shot.chips} label="New screenshot" busy={shot.busy} keys={false} onTap={(c) => shot.onTap(c.id)} />
      {shot.note && (
        <p className="note warn" role="status">
          {shot.note}
        </p>
      )}
    </>
  );
}
