import { errorText } from "./errorText";
import { useEffect, useRef, useState } from "react";
import {
  forgetPcRhythm,
  getPcHelpers,
  setPcAutoSleep,
  setPcHelper,
  type PcHelperKey,
  type PcHelpers as Shape,
} from "./api";
import { PcFiles } from "./PcFiles";
import { Toggle } from "./Toggle";
import { ConfirmRow } from "./ui";

export const FOCUS_NOTE =
  "When you come back, the first suggestion fits the app you left (Blender, a slicer, a game, an editor). Reads only that app's process name, once, never window titles or contents. Off by default.";
export const WIND_NOTE =
  "Sleep the PC after it sits idle the time you pick. Never during a game, a fullscreen app, a render, a download or an agent task.";
export const WIND_BLIND_NOTE =
  "This PC doesn't say whether a game, a fullscreen app or GPU work is running, so it won't sleep on its own.";
export const RHYTHM_NOTE =
  "Counts the minutes you're at this window, by weekday and hour, on this computer. Low-priority nudges wait for an hour you're usually around.";
export const GAMES_NOTE = "Adds each game's last-played time from your Steam library. Off by default.";

/** Settings → Your PC → PC helpers: the wellbeing and focus switches the
 * cabin has, saved in the same files so both apps agree. */
export function PcHelpers() {
  const [page, setPage] = useState<Shape | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [confirmForget, setConfirmForget] = useState(false);

  useEffect(() => {
    getPcHelpers().then(setPage, (err) => setNote(errorText(err)));
  }, []);

  async function save(job: () => Promise<Shape>) {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      setPage(await job());
      setConfirmForget(false);
      setNote("Saved.");
    } catch (err) {
      setNote(errorText(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  const retry = () => {
    setNote(null);
    void getPcHelpers().then(setPage, (err) => setNote(errorText(err)));
  };

  if (!page) {
    return (
      <div className="behavior" role="group" aria-label="PC helpers">
        <p className="note">{note ?? "Loading…"}</p>
        {note && (
          <div className="card-buttons">
            <button type="button" className="quiet" onClick={retry}>
              Try again
            </button>
          </div>
        )}
      </div>
    );
  }
  const flip = (key: PcHelperKey, on: boolean) => void save(() => setPcHelper(key, on));

  return (
    <div className="pc-helpers" role="group" aria-label="PC helpers">
      <div className="settings-cards">
        <div className="settings-group">
          <h2>Focus</h2>
          <Toggle checked={page.focusHelp} disabled={busy} onChange={(on) => flip("focusHelp", on)}>
            Help with the app I was just in
          </Toggle>
          <p className="note">{FOCUS_NOTE}</p>
        </div>
        <div className="settings-group">
          <h2>Idle sleep</h2>
          <Toggle checked={page.windDown} disabled={busy} onChange={(on) => flip("windDown", on)}>
            Sleep when idle
          </Toggle>
          <p className="note">{WIND_NOTE}</p>
          {page.windDown && (
            <>
              <div className="chip-group" role="group" aria-label="Sleep after">
                {page.sleepChoices.map((c) => (
                  <button
                    key={c.minutes}
                    type="button"
                    className="chip"
                    aria-pressed={page.autoSleepMin === c.minutes}
                    disabled={busy}
                    onClick={() => void save(() => setPcAutoSleep(c.minutes))}
                  >
                    {c.label}
                  </button>
                ))}
              </div>
              {page.sleepBlind && <p className="note">{WIND_BLIND_NOTE}</p>}
            </>
          )}
        </div>
        <div className="settings-group">
          <h2>Daily rhythm</h2>
          <Toggle checked={page.rhythm} disabled={busy} onChange={(on) => flip("rhythm", on)}>
            Learn my daily rhythm
          </Toggle>
          <p className="note">{RHYTHM_NOTE}</p>
          {page.rhythm && (
            <>
              <Toggle checked={page.rhythmGames} disabled={busy} onChange={(on) => flip("rhythmGames", on)}>
                Count when I last played
              </Toggle>
              <p className="note">{GAMES_NOTE}</p>
              <p className="note">{page.rhythmSummary}</p>
              {page.rhythmMinutes > 0 && (
                <>
                  <button type="button" disabled={busy} onClick={() => setConfirmForget(true)}>
                    Forget my rhythm
                  </button>
                  {confirmForget && (
                    <ConfirmRow
                      question="Forget your learned rhythm?"
                      action="Forget"
                      busy={busy}
                      onConfirm={() => void save(() => forgetPcRhythm())}
                      onCancel={() => setConfirmForget(false)}
                    />
                  )}
                </>
              )}
            </>
          )}
        </div>
      </div>
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
      <PcFiles />
    </div>
  );
}
