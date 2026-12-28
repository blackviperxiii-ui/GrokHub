import { useEffect, useState } from "react";
import { libraryCover, type HomeTile, type SlotSize } from "../../api";
import "./home-tiles.css";

type Game = Extract<HomeTile, { kind: "upNext" }>["games"][number];

function UpNextGame({ game }: { game: Game }) {
  const [cover, setCover] = useState<{ appId: number; url: string | null } | null>(null);
  useEffect(() => {
    let live = true;
    Promise.resolve()
      .then(() => libraryCover(game.appId, "tall"))
      .then(
        (url) => {
          if (live) setCover({ appId: game.appId, url });
        },
        () => {
          if (live) setCover({ appId: game.appId, url: null });
        },
      );
    return () => {
      live = false;
    };
  }, [game.appId]);
  const url = cover?.appId === game.appId ? cover.url : null;
  return (
    <span className="home-up-next-game">
      {url ? (
        <img className="home-up-next-cover" src={url} alt="" />
      ) : (
        <span className="home-up-next-cover home-up-next-placeholder" aria-hidden="true">
          {game.name.slice(0, 1).toUpperCase()}
        </span>
      )}
      <span className="home-up-next-text">
        <span className="home-strong">{game.name}</span>
        {game.detail && <span className="home-muted">{game.detail}</span>}
      </span>
    </span>
  );
}

export function UpNextGames({ games, size }: { games: Game[]; size: SlotSize }) {
  const limit = size === "small" ? 2 : size === "medium" ? 4 : 8;
  return (
    <span className="home-rows">
      {games.slice(0, limit).map((g) => (
        <UpNextGame key={g.appId} game={g} />
      ))}
    </span>
  );
}
