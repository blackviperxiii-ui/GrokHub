import { gameWow, gameWowAddon } from "../api";
import { GameScreen, useGameView } from "./GameScreen";

export function Wow() {
  const { view, busy, err, retry, run } = useGameView(gameWow);

  return (
    <GameScreen
      className="wow-screen"
      label="World of Warcraft"
      view={view}
      err={err}
      note={view?.note}
      onRetry={retry}
    >
      {view && (
        <>
          <h3>{view.title}</h3>
          {view.running && <p className="game-screen-running">RUNNING</p>}
          <p className="card-status">{view.caption}</p>
          {view.logging && <p className="card-status">{view.logging}</p>}
          {view.watcherNote && <p className="card-status">{view.watcherNote}</p>}
          {view.flavors.map((f) => (
            <div key={`${f.install}:${f.flavor}`} className="game-screen-row">
              <p className="card-status">
                {f.label} · {f.addonLine}
              </p>
              {f.action && (
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => void run(() => gameWowAddon(f.install, f.flavor, "remove"))}
                >
                  {f.action}
                </button>
              )}
              {f.characters.map((c) => (
                <p key={c} className="card-status">
                  {c}
                </p>
              ))}
              {f.events.map((e) => (
                <p key={e} className="card-status">
                  {e}
                </p>
              ))}
              {f.emptySaved && <p className="card-status">{f.emptySaved}</p>}
            </div>
          ))}
        </>
      )}
    </GameScreen>
  );
}
