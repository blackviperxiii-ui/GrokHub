import { useEffect, useState } from "react";
import {
  botDesktopFrame,
  getBotDesktop,
  PREVIEW_EVERY_MS,
  setBotDesktop,
  type BotDesktop as Shape,
} from "./botDesktopApi";
import { errorText } from "./errorText";
import { PRODUCT_NAME } from "./brand";
import { startPoll } from "./features/poll/startPoll";
import { Toggle } from "./Toggle";

export const BOT_DESKTOP_NOTE =
  "The desktop tools work on a hidden screen of their own, so your cursor, keys and windows stay yours. Apps the agent opens run there.";

/** Settings → General → Bot Desktop. Hidden where it can't run. */
export function BotDesktop() {
  const [shown, setShown] = useState<Shape | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [loadError, setLoadError] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let current = true;
    getBotDesktop().then(
      (next) => { if (current) setShown(next); },
      () => { if (current) setLoadError(true); },
    );
    return () => { current = false; };
  }, [attempt]);

  const running = Boolean(shown?.on && shown.display);
  const frame = usePreview(running);

  if (loadError) {
    return (
      <div className="settings-group" role="group" aria-label="Bot Desktop">
        <h2>Bot Desktop</h2>
        <p className="note warn" role="alert">Couldn't read Bot Desktop settings.</p>
        <button type="button" onClick={() => {
          setLoadError(false);
          setAttempt((n) => n + 1);
        }}>Try again</button>
      </div>
    );
  }

  if (!shown?.supported) return null;

  async function flip(on: boolean) {
    setBusy(true);
    setError(null);
    try {
      setShown(await setBotDesktop(on));
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  const problem = error ?? shown.problem;
  return (
    <div className="settings-group" role="group" aria-label="Bot Desktop">
      <h2>Bot Desktop</h2>
      <Toggle checked={shown.on} disabled={busy} onChange={(on) => void flip(on)}>
        Let {PRODUCT_NAME} work on its own screen
      </Toggle>
      <p className="note">{BOT_DESKTOP_NOTE}</p>
      {running && (
        <p className="note" title={shown.display ? `Display ${shown.display}` : undefined}>
          {PRODUCT_NAME}'s desktop is running.
        </p>
      )}
      {running && frame && (
        <img className="bot-desktop-preview" src={frame} alt="What the Bot Desktop shows now" />
      )}
      {problem && <p className="note warn">{problem}</p>}
    </div>
  );
}

/** A new frame every [`PREVIEW_EVERY_MS`] while `running` and the window is shown. */
function usePreview(running: boolean): string | null {
  const [frame, setFrame] = useState<string | null>(null);
  useEffect(() => {
    if (!running) return;
    let live = true;
    const grab = () => {
      botDesktopFrame().then(
        (next) => {
          if (live) setFrame(next);
        },
        () => {},
      );
    };
    grab();
    const stop = startPoll(grab, { intervalMs: PREVIEW_EVERY_MS });
    return () => {
      live = false;
      stop();
    };
  }, [running]);
  // A stopped screen shows no old frame.
  return running ? frame : null;
}
