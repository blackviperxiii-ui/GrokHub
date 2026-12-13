import { useState } from "react";
import {
  gameDestiny,
  gameDestinyRefresh,
  gameDestinyRemove,
  gameDestinySaveKey,
  gameDestinySaveName,
} from "../api";
import { ConfirmRow } from "../ui";
import { GameScreen, useGameView } from "./GameScreen";

export function Destiny() {
  const { view, busy, err, retry, run } = useGameView(gameDestiny);
  const [keyDraft, setKeyDraft] = useState("");
  const [nameDraft, setNameDraft] = useState("");
  const [confirmRemove, setConfirmRemove] = useState(false);

  function saveKey() {
    void run(async () => {
      const v = await gameDestinySaveKey(keyDraft);
      setKeyDraft("");
      return v;
    });
  }

  function removeAll() {
    void run(async () => {
      const v = await gameDestinyRemove();
      setConfirmRemove(false);
      return v;
    });
  }

  const ready = Boolean(view?.hasKey && view?.hasName);

  return (
    <GameScreen
      className="destiny-screen"
      label="Destiny 2"
      view={view}
      err={err}
      note={view?.note}
      onRetry={retry}
    >
      {view && (
        <>
          <p className="card-status">{view.status}</p>
          {ready ? (
            confirmRemove ? (
              <ConfirmRow
                question="Remove Bungie.net API key and Bungie Name?"
                action="Remove key and name"
                busy={busy}
                onConfirm={removeAll}
                onCancel={() => setConfirmRemove(false)}
              />
            ) : (
              <div className="game-screen-actions">
                <button type="button" disabled={busy} onClick={() => void run(() => gameDestinyRefresh())}>
                  {busy ? "Refreshing..." : "Refresh Destiny 2"}
                </button>
                <button type="button" disabled={busy} onClick={() => setConfirmRemove(true)}>
                  Remove key and name
                </button>
              </div>
            )
          ) : (
            <>
              <p className="card-status">{view.howTo}</p>
              {!view.hasKey && (
                <>
                  <label className="game-screen-field">
                    <span>Bungie.net API key</span>
                    <input
                      type="password"
                      autoComplete="off"
                      value={keyDraft}
                      onChange={(e) => setKeyDraft(e.target.value)}
                      aria-label="Bungie.net API key"
                    />
                  </label>
                  <p className="card-status">{view.keyHint}</p>
                  <button type="button" disabled={busy || !keyDraft.trim()} onClick={saveKey}>
                    Save key
                  </button>
                </>
              )}
              {!view.hasName && (
                <>
                  <label className="game-screen-field">
                    <span>Bungie Name</span>
                    <input
                      type="text"
                      autoComplete="off"
                      value={nameDraft}
                      onChange={(e) => setNameDraft(e.target.value)}
                      aria-label="Bungie Name"
                    />
                  </label>
                  <p className="card-status">{view.nameHint}</p>
                  <button
                    type="button"
                    disabled={busy || !nameDraft.trim()}
                    onClick={() => void run(() => gameDestinySaveName(nameDraft))}
                  >
                    Save name
                  </button>
                </>
              )}
            </>
          )}
        </>
      )}
    </GameScreen>
  );
}
