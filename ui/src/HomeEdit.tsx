import type { HomePick, HomeTile } from "./api";
import {
  PICK_BIG,
  safePlaceWithNote,
  safeSwapSlots,
  SLOTS,
} from "./features/home-tiles/layoutOps";
import { TilesHub } from "./features/home-tiles/TilesHub";

export { PICK_BIG, SLOTS };

/** Compatibility wrapper for slot placement (delegates to safe swap when modules are known). */
export function place(
  pick: HomePick,
  key: string,
  id: string,
  modules?: Parameters<typeof safePlaceWithNote>[3],
): HomePick {
  if (modules) {
    const safe = safePlaceWithNote(pick, key, id, modules);
    if (safe) return safe.pick;
  }
  const medium = [0, 1].map((i) => pick.medium[i] ?? "");
  const small = [0, 1, 2, 3].map((i) => pick.small[i] ?? null);
  if (id) {
    medium.forEach((m, i) => m === id && (medium[i] = ""));
    small.forEach((m, i) => m === id && (small[i] = null));
  }
  let large = pick.large === id && key !== "large" ? "" : pick.large;
  const [kind, i] = key.split("-");
  if (key === "large") large = id;
  else if (kind === "medium") medium[Number(i)] = id;
  else small[Number(i)] = id || null;
  return { preset: "custom", large, medium, small };
}

/** Swap two slots when both modules fit their new sizes. The Big tile always keeps a module. */
export const swapSlots = safeSwapSlots;

/** Edit Home entry point — renders the redesigned Tiles Hub. */
export function HomeEdit({
  onDone,
  liveTiles,
}: {
  onDone: (saved: boolean) => void;
  liveTiles?: Record<string, HomeTile>;
}) {
  return <TilesHub onDone={onDone} liveTiles={liveTiles} />;
}
