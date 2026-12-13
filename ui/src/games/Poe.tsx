import { gamePoe } from "../api";
import { GameScreen, useGameView } from "./GameScreen";

export function Poe({ appId }: { appId: number }) {
  const { view, err, retry } = useGameView(() => gamePoe(appId), [appId]);

  return (
    <GameScreen
      className="poe-screen"
      label={view?.title ?? "Path of Exile"}
      view={view}
      err={err}
      note={view?.note}
      onRetry={retry}
    >
      {view && (
        <>
          <p className="game-screen-title">{view.title}</p>
          {view.status && <p className="card-status">{view.status}</p>}
          {view.empty && <p className="card-status">{view.empty}</p>}
        </>
      )}
    </GameScreen>
  );
}
