import { useState } from "react";
import { gameRl } from "../api";
import { copyText } from "../features/clipboard/copyText";
import { GameScreen, useGameView } from "./GameScreen";

export function RocketLeague() {
  const { view, err, setErr, retry } = useGameView(gameRl);
  const [copied, setCopied] = useState(false);

  async function copySetting() {
    if (!view) return;
    if (await copyText(view.iniLine)) {
      setCopied(true);
    } else {
      setErr("Couldn't copy.");
    }
  }

  return (
    <GameScreen
      className="rl-screen"
      label="Rocket League"
      view={view}
      err={err}
      note={view?.note}
      onRetry={retry}
    >
      {view && (
        <>
          <p className="game-screen-title">{view.title}</p>
          <p className="card-status">{view.status}</p>
          {view.howTo && (
            <button type="button" onClick={() => void copySetting()}>
              {copied ? "Copied" : "Copy the setting"}
            </button>
          )}
        </>
      )}
    </GameScreen>
  );
}
