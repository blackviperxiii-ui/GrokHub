import { useEffect, useState } from "react";
import {
  getPulseAuto,
  setProactiveReminders,
  setPulseAutoFix,
  setPulseAutoPause,
  type PulseAuto as View,
} from "./api";
import { errorText } from "./errorText";
import { Toggle } from "./Toggle";
import { StatusLine, useNote } from "./ui";
import "./features/workboard/Workboard.css";

export const AUTO_FIXES_HELP =
  "A switched-on kind of fix skips its tap. Each one only reads; anything that changes your computer still asks on its card.";
export const WATCHERS_TITLE = "Watchers";
export const REMINDERS_TITLE = "Reminder notifications";
export const DONE_FOR_YOU_TITLE = "Done for you";
export const REMINDERS_HELP =
  "One notice when a Pulse card is due within the hour. At most two a day, shared with proactive conversations, never during a game or quiet hours.";

/**
 * Settings → Pulse: fixes that run on their own, watchers, reminder
 * notifications and Done for you. Every switch starts off. Same `app.json`
 * keys as the cabin (`autoFixes`, `nudgeWatchers`, `proactiveReminders`),
 * plus `pauseFailingAutomations`.
 */
export function PulseAuto() {
  const [view, setView] = useState<View | null>(null);
  const { note, fail, clear } = useNote();
  const [busy, setBusy] = useState(false);

  const [loadError, setLoadError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let current = true;
    getPulseAuto().then(
      (next) => { if (current) setView(next); },
      (err) => { if (current) setLoadError(errorText(err)); },
    );
    return () => { current = false; };
  }, [attempt]);

  async function save(change: () => Promise<View>) {
    setBusy(true);
    clear();
    try {
      setView(await change());
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  if (!view) {
    return (
      <div className="pulse-auto" role="group" aria-label="Fixes and reminders">
        {loadError ? (
          <>
            <p className="note warn" role="alert">Couldn't read Pulse settings. {loadError}</p>
            <button type="button" onClick={() => {
              setLoadError(null);
              setAttempt((n) => n + 1);
            }}>Try again</button>
          </>
        ) : <p className="note" role="status">Loading Pulse settings…</p>}
      </div>
    );
  }

  const watchers = view.watchers;

  return (
    <div className="pulse-auto" role="group" aria-label="Fixes and reminders">
      <div className="settings-cards">
        {(view.fixes.length > 0 || !watchers) && (
          <div className="pulse-auto-group">
            <div className="wb-section-head">
              <h2>Fixes that run on their own</h2>
            </div>
            <p className="note">{AUTO_FIXES_HELP}</p>
            {view.fixes.map((fix) => (
              <div key={fix.id} className="pulse-auto-item">
                <Toggle
                  checked={fix.on}
                  disabled={busy}
                  onChange={(next) => void save(() => setPulseAutoFix(fix.id, next))}
                >
                  {fix.label}
                </Toggle>
                <p className="note">{fix.note}</p>
              </div>
            ))}
          </div>
        )}
        {watchers && (
          <div className="pulse-auto-group">
            <div className="wb-section-head">
              <h2>{WATCHERS_TITLE}</h2>
            </div>
            <div className="pulse-auto-item">
              <Toggle
                checked={watchers.on}
                disabled={busy}
                onChange={(next) => void save(() => setPulseAutoFix(watchers.id, next))}
              >
                {watchers.label}
              </Toggle>
              <p className="note">{watchers.note}</p>
            </div>
          </div>
        )}
        <div className="pulse-auto-group">
          <div className="wb-section-head">
            <h2>{REMINDERS_TITLE}</h2>
          </div>
          <div className="pulse-auto-item">
            <Toggle
              checked={view.reminders}
              disabled={busy}
              onChange={(next) => void save(() => setProactiveReminders(next))}
            >
              {REMINDERS_TITLE}
            </Toggle>
            <p className="note">{REMINDERS_HELP}</p>
          </div>
        </div>
        <div className="pulse-auto-group">
          <div className="wb-section-head">
            <h2>{DONE_FOR_YOU_TITLE}</h2>
          </div>
          <div className="pulse-auto-item">
            <Toggle
              checked={view.pause.on}
              disabled={busy}
              onChange={(next) => void save(() => setPulseAutoPause(next))}
            >
              {view.pause.label}
            </Toggle>
            <p className="note">{view.pause.note}</p>
            {view.pause.on && view.pause.held && (
              <p className="note" role="status">
                {view.pause.held}
              </p>
            )}
          </div>
        </div>
      </div>
      <StatusLine note={note} />
    </div>
  );
}
