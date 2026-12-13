import { gameEso, gameEsoAddon } from "../api";
import { GameScreen, useGameView } from "./GameScreen";

export function Eso() {
  const { view, busy, err, retry, run } = useGameView(gameEso);

  return (
    <GameScreen
      className="eso-screen"
      label="The Elder Scrolls Online"
      view={view}
      err={err}
      note={view?.note}
      onRetry={retry}
    >
      {view && (
        <>
          {view.empty && <p className="card-status">{view.empty}</p>}
          {view.servers.map((s) => (
            <div key={s.dir} className="game-screen-row">
              <p className="card-status">{s.status}</p>
              {s.action && s.actionKind && (
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => void run(() => gameEsoAddon(s.dir, s.actionKind === "install"))}
                >
                  {s.action}
                </button>
              )}
            </div>
          ))}
          {view.character && <p className="card-status">{view.character}</p>}
        </>
      )}
    </GameScreen>
  );
}
