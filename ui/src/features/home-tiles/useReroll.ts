import type { Dispatch, RefObject, SetStateAction } from "react";
import { getHomeSlot, type HomeTile } from "../../api";
import { errorText } from "../../errorText";

export function useReroll(
  rerolls: RefObject<number>,
  rerolling: RefObject<number | null>,
  genRef: RefObject<number>,
  conversationId: string | undefined,
  storeTile: (tile: HomeTile) => void,
  setNow: Dispatch<SetStateAction<number>>,
  say: (text: string) => void,
) {
  return () => {
    const gen = genRef.current;
    if (rerolling.current === gen) return;
    rerolling.current = gen;
    const n = ++rerolls.current;
    void getHomeSlot("what_to_play", conversationId, true)
      .then(
        (tile) => {
          if (n !== rerolls.current || gen !== genRef.current) return;
          storeTile(tile);
          setNow(Date.now());
        },
        (err) => {
          if (gen === genRef.current) say(errorText(err, "Couldn't pick another game."));
        },
      )
      .finally(() => {
        if (n === rerolls.current) rerolling.current = null;
      });
  };
}
