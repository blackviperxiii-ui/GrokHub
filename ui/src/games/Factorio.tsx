import { gameFactorio, gameFactorioMod } from "../api";
import { GameScreen, useGameView } from "./GameScreen";

export function Factorio() {
  const { view, busy, err, retry, run } = useGameView(gameFactorio);

  function act(install: boolean) {
    if (!view?.userDir) return;
    const dir = view.userDir;
    void run(() => gameFactorioMod(dir, install));
  }

  return (
    <GameScreen
      className="factorio-screen"
      label="Factorio"
      view={view}
      err={err}
      note={view?.note}
      onRetry={retry}
    >
      {view && (
        <>
          {view.empty && <p className="card-status">{view.empty}</p>}
          {view.status && <p className="card-status">{view.status}</p>}
          {view.warning && <p className="card-status">{view.warning}</p>}
          {view.action && view.actionKind && (
            <button
              type="button"
              disabled={busy}
              onClick={() => act(view.actionKind === "install")}
            >
              {view.action}
            </button>
          )}
        </>
      )}
    </GameScreen>
  );
}
