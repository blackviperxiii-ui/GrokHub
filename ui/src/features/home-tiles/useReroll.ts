import type { Dispatch, RefObject, SetStateAction } from "react";
import { getHomeSlot, type HomeTile } from "../../api";
import { errorText } from "../../errorText";

export function useReroll(
  rerolls: RefObject<number>,
  rerolling: RefObject<boolean>,
  genRef: RefObject<number>,
  conversationId: string | undefined,
  setSlotTiles: Dispatch<SetStateAction<Record<string, HomeTile>>>,
  setNow: Dispatch<SetStateAction<number>>,
  say: (text: string) => void,
) {
  return () => {
    if (rerolling.current) return;
    rerolling.current = true;
    const n = ++rerolls.current;
    const gen = genRef.current;
    void getHomeSlot("what_to_play", conversationId, true)
      .then(
        (tile) => {
          if (n !== rerolls.current) return;
          setSlotTiles((prev) => ({ ...prev, what_to_play: tile }));
          setNow(Date.now());
        },
        (err) => {
          if (gen === genRef.current) say(errorText(err, "Couldn't pick another game."));
        },
      )
      .finally(() => {
        rerolling.current = false;
      });
  };
}
