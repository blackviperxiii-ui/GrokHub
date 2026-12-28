import { errorText } from "./errorText";
import { useEffect, useRef, useState } from "react";
import {
  confirmAdult,
  getPersonalities,
  setExplicitPersonalities,
  setQuipHeat,
  type Heat,
  type PersonalityPage,
} from "./api";
import { Toggle } from "./Toggle";
import { NyxCard } from "./NyxCard";
import { useNyxTiles } from "./nyx";
import { COMPANION_NAME, PRODUCT_NAME } from "./brand";
import { OPEN_EVENT } from "./onboardApi";

export const PERSONALITY_NOTE =
  `${COMPANION_NAME} is the single voice for every chat. Her core stays consistent, and how she responds can evolve with you. Personality changes tone, not safety, approvals, or facts.`;
export const ADULTS_ONLY = "Adults-only";
export const ADULTS_ONLY_HINT =
  "Allows mature humor at the Heat level you pick. Off keeps the jokes clean; Nyx remains the same personality.";
export const AGE_CHECK = `Adults-only is for people 18 or older. Confirm once and ${PRODUCT_NAME} remembers it.`;
export const AGE_CHANGES =
  "What changes: Nyx can use mature humor at the Heat level you pick. Safety boundaries and approvals stay the same.";
export const AGE_YES = "I'm 18 or older";
export const AGE_NO = "Not now";
export const RUN_GET_TO_KNOW = "Run Get to know you";
export const HEAT = "Heat";
export const HEAT_HINT =
  'How crude the jokes get. You can also say "roast me harder" or "ease off" in a chat.';

const HEAT_DIAL: { value: Heat; label: string }[] = [
  { value: "cheeky", label: "Cheeky" },
  { value: "spicy", label: "Spicy" },
  { value: "filthy", label: "Filthy" },
];

export function Personality({
  onOpenSoul,
  onOpenGrowth,
  getToKnowYou = false,
}: {
  onOpenSoul?: () => void;
  onOpenGrowth?: () => void;
  /** Whether this window can open Get to know you; web and phone can't. */
  getToKnowYou?: boolean;
} = {}) {
  const [page, setPage] = useState<PersonalityPage | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const active = useRef(false);
  const [ageCheck, setAgeCheck] = useState(false);

  useEffect(() => {
    let live = true;
    Promise.resolve().then(getPersonalities).then(
      (next) => { if (live) setPage(next); },
      (err) => { if (live) setLoadError(errorText(err)); },
    );
    return () => { live = false; };
  }, [attempt]);

  async function run(work: () => Promise<PersonalityPage>, done: string) {
    if (active.current) return;
    active.current = true;
    setBusy(true);
    setNote(null);
    try {
      const next = await work();
      setPage(next);
      setAgeCheck(next.ageCheck);
      if (!next.ageCheck) setNote(done);
    } catch (err) {
      setNote(errorText(err));
    } finally {
      active.current = false;
      setBusy(false);
    }
  }

  const nyx = page?.presets.find((p) => p.id === "nyx");
  const tiles = useNyxTiles(nyx ? ["nyx"] : null, false);

  return (
    <div className="personality" role="group" aria-label="Personality">
      <div className="settings-cards">
        <section className="card persona-overview" aria-label={COMPANION_NAME}>
          {tiles.nyx && <NyxCard className="persona-thumb" url={tiles.nyx.url} path={tiles.nyx.path} />}
          <div className="persona-about">
            <h3>{COMPANION_NAME}</h3>
            <p className="note">{PERSONALITY_NOTE}</p>
            {nyx && <p className="card-detail-line plain">{nyx.description}</p>}
            <div className="card-buttons">
              {onOpenSoul && <button type="button" className="quiet personality-link" onClick={onOpenSoul}>How Nyx responds</button>}
              {onOpenGrowth && <button type="button" className="quiet personality-link" onClick={onOpenGrowth}>What Nyx Learned &amp; Growth</button>}
              {getToKnowYou && (
                <button type="button" className="quiet personality-link" onClick={() => window.dispatchEvent(new Event(OPEN_EVENT))}>
                  {RUN_GET_TO_KNOW}
                </button>
              )}
            </div>
          </div>
        </section>

        {page === null && (loadError ? (
          <div role="alert">
            <p className="note">Couldn't read personality settings: {loadError}</p>
            <button type="button" className="quiet" onClick={() => { setLoadError(null); setAttempt((n) => n + 1); }}>Try again</button>
          </div>
        ) : <p className="empty">Loading personality settings…</p>)}

        {page && (
          <div className="settings-group">
            <h2>Tone</h2>
            <Toggle checked={page.explicit} disabled={busy} onChange={(on) =>
              void run(() => setExplicitPersonalities(on), on ? "Adults-only on." : "Adults-only off.")
            }>
              {ADULTS_ONLY}
            </Toggle>
            <p className="note">{ADULTS_ONLY_HINT}</p>
          {ageCheck && (
            <div className="card age-check" role="group" aria-label="Age check">
              <p className="note">{AGE_CHECK}</p>
              <p className="note">{AGE_CHANGES}</p>
              <div className="card-buttons">
                <button type="button" disabled={busy} onClick={() => void run(confirmAdult, "Adults-only on.")}>{AGE_YES}</button>
                <button type="button" className="quiet" disabled={busy} onClick={() => setAgeCheck(false)}>{AGE_NO}</button>
              </div>
            </div>
          )}
          {page?.explicit && (
            <fieldset className="channel heat">
              <legend>{HEAT}</legend>
              {HEAT_DIAL.map((stop) => (
                <label key={stop.value}>
                  <input
                    type="radio"
                    name="quip-heat"
                    checked={page.heat === stop.value || (page.heat === "clean" && stop.value === "cheeky")}
                    disabled={busy}
                    onChange={() => void run(() => setQuipHeat(stop.value), `Heat: ${stop.label}`)}
                  />
                  {stop.label}
                </label>
              ))}
              <p className="note">{HEAT_HINT}</p>
            </fieldset>
          )}
          </div>
        )}
      </div>
      {note && <p className="note" role="status">{note}</p>}
    </div>
  );
}
