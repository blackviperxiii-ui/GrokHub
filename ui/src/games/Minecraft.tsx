import { gameMinecraft } from "../api";
import { GameScreen, useGameView } from "./GameScreen";

export function Minecraft() {
  const { view, err, retry } = useGameView(gameMinecraft);

  return (
    <GameScreen
      className="minecraft-screen"
      label="Minecraft: Java Edition"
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
