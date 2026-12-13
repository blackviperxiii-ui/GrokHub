import { useState } from "react";
import {
  gameOsrs,
  gameOsrsForget,
  gameOsrsRefresh,
  gameOsrsSave,
} from "../api";
import { ConfirmRow } from "../ui";
import { GameScreen, useGameView } from "./GameScreen";

export function Osrs() {
  const [name, setName] = useState("");
  const [kind, setKind] = useState("Normal");
  const [confirmForget, setConfirmForget] = useState(false);
  const { view, busy, err, retry, run } = useGameView(gameOsrs, [], (v) => setKind(v.kind));

  function forgetPlayer() {
    void run(async () => {
      const v = await gameOsrsForget();
      setConfirmForget(false);
      return v;
    });
  }

  return (
    <GameScreen
      className="osrs-screen"
      label="Old School RuneScape"
      view={view}
      err={err}
      note={view?.note}
      onRetry={retry}
    >
      {view && (
        <>
          <p className="card-status">{view.status}</p>
          {view.gains && <p className="card-status">{view.gains}</p>}
          {view.hasPlayer ? (
            confirmForget ? (
              <ConfirmRow
                question="Forget this Old School RuneScape player?"
                action="Forget player"
                busy={busy}
                onConfirm={forgetPlayer}
                onCancel={() => setConfirmForget(false)}
              />
            ) : (
              <div className="game-screen-actions">
                <button type="button" disabled={busy} onClick={() => void run(() => gameOsrsRefresh())}>
                  {busy ? "Refreshing..." : "Refresh hiscores"}
                </button>
                <button type="button" disabled={busy} onClick={() => setConfirmForget(true)}>
                  Forget player
                </button>
              </div>
            )
          ) : (
            <>
              <label className="game-screen-field">
                <span>Old School RuneScape name</span>
                <input
                  type="text"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  aria-label="Old School RuneScape name"
                />
              </label>
              <p className="card-status">{view.nameHint}</p>
              <label className="game-screen-field">
                <span>Account type</span>
                <select
                  aria-label="Account type"
                  value={kind}
                  onChange={(e) => setKind(e.target.value)}
                >
                  {view.kinds.map((k) => (
                    <option key={k} value={k}>
                      {k}
                    </option>
                  ))}
                </select>
              </label>
              <button
                type="button"
                disabled={busy || !name.trim()}
                onClick={() => void run(() => gameOsrsSave(name, kind))}
              >
                Save name
              </button>
            </>
          )}
        </>
      )}
    </GameScreen>
  );
}
