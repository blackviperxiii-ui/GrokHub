import { useState } from "react";
import {
  gameGw2,
  gameGw2Refresh,
  gameGw2RemoveKey,
  gameGw2SaveKey,
} from "../api";
import { ConfirmRow } from "../ui";
import { GameScreen, useGameView } from "./GameScreen";

export function Gw2() {
  const { view, busy, err, retry, run } = useGameView(gameGw2);
  const [draft, setDraft] = useState("");
  const [confirmRemove, setConfirmRemove] = useState(false);

  function saveKey() {
    void run(async () => {
      const v = await gameGw2SaveKey(draft);
      setDraft("");
      return v;
    });
  }

  function removeKey() {
    void run(async () => {
      const v = await gameGw2RemoveKey();
      setConfirmRemove(false);
      return v;
    });
  }

  return (
    <GameScreen
      className="gw2-screen"
      label="Guild Wars 2"
      view={view}
      err={err}
      note={view?.note}
      onRetry={retry}
    >
      {view && (
        <>
          <p className="card-status">{view.status}</p>
          {view.hasKey ? (
            confirmRemove ? (
              <ConfirmRow
                question="Remove saved Guild Wars 2 API key?"
                action="Remove key"
                busy={busy}
                onConfirm={removeKey}
                onCancel={() => setConfirmRemove(false)}
              />
            ) : (
              <div className="game-screen-actions">
                <button type="button" disabled={busy} onClick={() => void run(() => gameGw2Refresh())}>
                  {busy ? "Refreshing..." : "Refresh Guild Wars 2"}
                </button>
                <button type="button" disabled={busy} onClick={() => setConfirmRemove(true)}>
                  Remove key
                </button>
              </div>
            )
          ) : (
            <>
              <label className="game-screen-field">
                <span>Guild Wars 2 API key</span>
                <input
                  type="password"
                  autoComplete="off"
                  value={draft}
                  onChange={(e) => setDraft(e.target.value)}
                  aria-label="Guild Wars 2 API key"
                />
              </label>
              <p className="card-status">{view.keyHint}</p>
              <button type="button" disabled={busy || !draft.trim()} onClick={saveKey}>
                Save key
              </button>
            </>
          )}
        </>
      )}
    </GameScreen>
  );
}
