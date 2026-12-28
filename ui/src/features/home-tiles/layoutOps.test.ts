import { describe, expect, it } from "vitest";
import type { HomeCatalog, HomePick, SlotSize } from "../../api";
import {
  findModuleSlot,
  safeAddAtSize,
  safePlaceWithNote,
  safeRemoveModule,
  safeSwapSlots,
  samePick,
} from "./layoutOps";

const mod = (id: string, name: string, sizes: SlotSize[]) => ({
  id,
  name,
  category: "System & Performance",
  sizes,
  purpose: `${name} purpose`,
});

const MODULES: HomeCatalog["modules"] = [
  mod("objectives", "Objectives", ["large", "medium", "small"]),
  mod("pc_loadout", "PC Rig", ["large", "medium", "small"]),
  mod("clips", "Clips", ["large", "medium"]),
  mod("pulse", "Pulse", ["medium", "small"]),
  mod("speeds", "Speeds", ["large", "medium", "small"]),
  mod("frame_rate", "Frame Rate", ["medium", "small"]),
  mod("storage", "Storage", ["medium", "small"]),
  mod("game_mode", "Game Mode", ["medium", "small"]),
];

const PICK: HomePick = {
  preset: "command_center",
  large: "objectives",
  medium: ["pc_loadout", "pulse"],
  small: ["speeds", "frame_rate", "storage", "game_mode"],
};

describe("layoutOps", () => {
  it("swaps two compatible slots without emptying either slot", () => {
    const swapped = safeSwapSlots(PICK, "large", "medium-0", MODULES);
    expect(swapped).not.toBeNull();
    expect(swapped!.large).toBe("pc_loadout");
    expect(swapped!.medium[0]).toBe("objectives");
    expect(swapped!.preset).toBe("custom");
  });

  it("refuses incompatible swaps that would leave Big empty or violate sizes", () => {
    expect(safeSwapSlots(PICK, "large", "medium-1", MODULES)).toBeNull();
    expect(safeSwapSlots(PICK, "large", "small-1", MODULES)).toBeNull();
  });

  it("never silently empties an old slot when placing a placed module elsewhere", () => {
    const res = safePlaceWithNote(PICK, "medium-0", "objectives", MODULES);
    expect(res).not.toBeNull();
    expect(res!.pick.large).toBe("pc_loadout");
    expect(res!.pick.medium[0]).toBe("objectives");

    // Moving Big to a slot whose occupant can't be Big backfills Big automatically.
    const moved = safePlaceWithNote(PICK, "medium-1", "objectives", MODULES);
    expect(moved).not.toBeNull();
    expect(moved!.pick.medium[1]).toBe("objectives");
    expect(moved!.pick.large).toBeTruthy();
    expect(moved!.pick.large).not.toBe("objectives");

    // Moving a non-Big tile onto an incompatible occupied slot refuses instead of emptying old slot.
    expect(safePlaceWithNote(PICK, "large", "pulse", MODULES)).toBeNull();
    expect(safePlaceWithNote(PICK, "medium-0", "speeds", MODULES)?.pick.small[0]).toBe("pc_loadout");
  });

  it("handles 1-click add/resize and remove without ever emptying Big", () => {
    const added = safeAddAtSize(PICK, "clips", "large", MODULES);
    expect(added).not.toBeNull();
    expect(added!.pick.large).toBe("clips");

    const resized = safeAddAtSize(PICK, "pc_loadout", "small", MODULES);
    expect(resized).not.toBeNull();
    expect(findModuleSlot(resized!.pick, "pc_loadout")?.size).toBe("small");
    expect(resized!.pick.medium[0]).toBeTruthy();

    const removedSmall = safeRemoveModule(PICK, "storage", MODULES);
    expect(removedSmall).not.toBeNull();
    expect(removedSmall!.pick.small[2]).toBeNull();

    const removedBig = safeRemoveModule(PICK, "objectives", MODULES);
    expect(removedBig).not.toBeNull();
    expect(removedBig!.pick.large).toBeTruthy();
    expect(removedBig!.pick.large).not.toBe("objectives");
    expect(removedBig!.note).toMatch(/Big stays filled/);
  });

  it("compares picks accurately for dirty detection", () => {
    expect(samePick(PICK, { ...PICK, medium: [...PICK.medium], small: [...PICK.small] })).toBe(true);
    expect(samePick(PICK, { ...PICK, preset: "custom" })).toBe(false);
    expect(samePick(PICK, null)).toBe(false);
  });
});
