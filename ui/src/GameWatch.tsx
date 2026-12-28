import { useCallback, useEffect, useState } from "react";
import { getGameWatch, setGameWatch } from "./api";
import { PRODUCT_NAME } from "./brand";
import { Toggle } from "./Toggle";
import { StatusLine, useNote } from "./ui";

/** The cabin's words for Settings → Behavior → Game watcher. */
export const GAME_WATCH_TITLE = "Game watcher (Counter-Strike 2, Dota 2)";
export const GAME_WATCH_HELP =
  `Follows your match as you play, through Game State Integration, the feed Valve built and supports for this. Turning it on writes one small file into the game's own config folder that tells the game to send its state to ${PRODUCT_NAME}, here on this computer only, while the game runs. Turning it off removes that file. Nothing reads the game's memory or touches the game.`;

/**
 * Game watcher switch. Full row in Settings → Behavior; compact status in the
 * Library companion frame. Same `app.json` `gameWatch` key as the cabin.
 */
export function GameWatch({ compact = false }: { compact?: boolean }) {
  const [on, setOn] = useState<boolean | null>(null);
  const { note, ok, fail, clear } = useNote();
  const [loadFailed, setLoadFailed] = useState(false);
  const [busy, setBusy] = useState(false);

  const load = useCallback(() => {
    getGameWatch().then(
      (view) => {
        setLoadFailed(false);
        setOn(view.on);
        ok(view.note);
      },
      (err) => {
        setLoadFailed(true);
        fail(err);
      },
    );
  }, [ok, fail]);

  useEffect(() => {
    load();
  }, [load]);

  function retry() {
    setLoadFailed(false);
    clear();
    load();
  }

  async function change(next: boolean) {
    setBusy(true);
    try {
      const view = await setGameWatch(next);
      setOn(view.on);
      ok(view.note);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }

  if (compact) {
    return (
      <div className="game-watch-compact" role="group" aria-label="Game watcher">
        {on !== null && (
          <Toggle checked={on} disabled={busy} onChange={(next) => void change(next)}>
            {GAME_WATCH_TITLE}
          </Toggle>
        )}
        {on === null && loadFailed && (
          <button type="button" className="quiet" onClick={retry}>
            Try again
          </button>
        )}
        <StatusLine note={note} className="note" errorRole="alert" />
      </div>
    );
  }

  return (
    <div role="group" aria-label="Game watcher">
      <h2>Game watcher</h2>
      {on !== null && (
        <Toggle checked={on} disabled={busy} onChange={(next) => void change(next)}>
          {GAME_WATCH_TITLE}
        </Toggle>
      )}
      {on === null && loadFailed && (
        <button type="button" className="quiet" onClick={retry}>
          Try again
        </button>
      )}
      <p className="note">{GAME_WATCH_HELP}</p>
      <StatusLine note={note} className="note" errorRole="alert" />
    </div>
  );
}
