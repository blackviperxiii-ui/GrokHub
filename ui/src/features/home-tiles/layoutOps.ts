import type { HomeCatalog, HomePick, SlotSize } from "../../api";

/** The Big tile's empty choice label, kept for compatibility. */
export const PICK_BIG = "Pick a big tile";

/** The seven slots, in the order Home draws them. */
export const SLOTS: { key: string; label: string; size: SlotSize }[] = [
  { key: "large", label: "Big tile", size: "large" },
  { key: "medium-0", label: "Middle tile 1", size: "medium" },
  { key: "medium-1", label: "Middle tile 2", size: "medium" },
  { key: "small-0", label: "Small tile 1", size: "small" },
  { key: "small-1", label: "Small tile 2", size: "small" },
  { key: "small-2", label: "Small tile 3", size: "small" },
  { key: "small-3", label: "Small tile 4", size: "small" },
];

export const SIZE_LABELS: Record<SlotSize, string> = {
  small: "1×1",
  medium: "2×1",
  large: "2×2",
};

export function clonePick(pick: HomePick): HomePick {
  return {
    preset: pick.preset,
    large: pick.large,
    medium: [0, 1].map((i) => pick.medium[i] ?? ""),
    small: [0, 1, 2, 3].map((i) => pick.small[i] ?? null),
  };
}

export function readSlot(pick: HomePick, key: string): string {
  if (key === "large") return pick.large;
  const [kind, i] = key.split("-");
  return (kind === "medium" ? pick.medium[Number(i)] : pick.small[Number(i)]) ?? "";
}

function writeSlot(next: HomePick, key: string, id: string): void {
  const [kind, i] = key.split("-");
  if (key === "large") next.large = id;
  else if (kind === "medium") next.medium[Number(i)] = id;
  else next.small[Number(i)] = id || null;
}

export function findModuleSlot(
  pick: HomePick,
  moduleId: string,
): { key: string; label: string; size: SlotSize } | null {
  for (const slot of SLOTS) {
    if (readSlot(pick, slot.key) === moduleId) return slot;
  }
  return null;
}

export function samePick(a: HomePick | null, b: HomePick | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  if (a.preset !== b.preset || a.large !== b.large) return false;
  for (let i = 0; i < 2; i += 1) {
    if ((a.medium[i] ?? "") !== (b.medium[i] ?? "")) return false;
  }
  for (let i = 0; i < 4; i += 1) {
    if ((a.small[i] ?? null) !== (b.small[i] ?? null)) return false;
  }
  return true;
}

export function placedCount(pick: HomePick): number {
  return SLOTS.filter((slot) => Boolean(readSlot(pick, slot.key))).length;
}

function supports(modules: HomeCatalog["modules"], id: string, size: SlotSize): boolean {
  return modules.some((m) => m.id === id && m.sizes.includes(size));
}

function moduleName(modules: HomeCatalog["modules"], id: string): string {
  return modules.find((m) => m.id === id)?.name ?? id;
}

/** Choose a valid `large`-capable module so the Big slot never goes empty. */
export function fallbackLargeModule(
  pick: HomePick,
  excludeId: string,
  modules: HomeCatalog["modules"],
): string | null {
  const placedIds = new Set(SLOTS.map((s) => readSlot(pick, s.key)).filter(Boolean));
  const preferred = ["objectives", "pc_loadout", "clips", "pulse"];
  for (const id of preferred) {
    if (id !== excludeId && supports(modules, id, "large") && !placedIds.has(id)) {
      return id;
    }
  }
  const unplaced = modules.find(
    (m) => m.id !== excludeId && m.sizes.includes("large") && !placedIds.has(m.id),
  );
  if (unplaced) return unplaced.id;
  const anyOther = modules.find((m) => m.id !== excludeId && m.sizes.includes("large"));
  return anyOther?.id ?? null;
}

/** Swap two slots when both modules fit their new sizes. The Big tile always keeps a module. */
export function safeSwapSlots(
  pick: HomePick,
  from: string,
  to: string,
  modules: HomeCatalog["modules"],
): HomePick | null {
  const a = SLOTS.find((s) => s.key === from);
  const b = SLOTS.find((s) => s.key === to);
  if (!a || !b || from === to) return null;
  const moving = readSlot(pick, from);
  const other = readSlot(pick, to);
  if (!moving) return null;
  if (!supports(modules, moving, b.size)) return null;
  if (other ? !supports(modules, other, a.size) : a.size === "large") return null;

  const next = clonePick(pick);
  next.preset = "custom";
  writeSlot(next, from, other);
  writeSlot(next, to, moving);
  return next;
}

export interface LayoutChange {
  pick: HomePick;
  note: string | null;
}

/** Safely place a module in `targetKey`. Never silently empties an old slot and
 * never leaves the Big slot empty when moving its module away. */
export function safePlaceWithNote(
  pick: HomePick,
  targetKey: string,
  id: string,
  modules: HomeCatalog["modules"],
): LayoutChange | null {
  const target = SLOTS.find((s) => s.key === targetKey);
  if (!target) return null;

  if (!id) {
    if (target.size === "large") return null;
    const next = clonePick(pick);
    next.preset = "custom";
    writeSlot(next, targetKey, "");
    return { pick: next, note: null };
  }

  if (!supports(modules, id, target.size)) return null;

  const source = findModuleSlot(pick, id);
  if (source && source.key === targetKey) {
    return { pick, note: null };
  }

  if (source) {
    // Prefer a direct swap so the old slot stays occupied.
    const swapped = safeSwapSlots(pick, source.key, targetKey, modules);
    if (swapped) {
      const displaced = readSlot(pick, targetKey);
      return {
        pick: swapped,
        note: displaced
          ? `Swapped ${moduleName(modules, id)} and ${moduleName(modules, displaced)}.`
          : `Moved ${moduleName(modules, id)} to ${target.label}.`,
      };
    }

    const next = clonePick(pick);
    next.preset = "custom";
    const displaced = readSlot(pick, targetKey);
    writeSlot(next, targetKey, id);

    // Moving the Big tile away must immediately backfill Big so Save stays enabled.
    if (source.size === "large") {
      const fallback = fallbackLargeModule(next, id, modules);
      if (!fallback) return null;
      const fallbackSlot = findModuleSlot(next, fallback);
      if (fallbackSlot) writeSlot(next, fallbackSlot.key, "");
      writeSlot(next, "large", fallback);
      return {
        pick: next,
        note:
          displaced && displaced !== fallback
            ? `Moved ${moduleName(modules, id)} to ${target.label}, replacing ${moduleName(modules, displaced)}, and kept Big tile filled with ${moduleName(modules, fallback)}.`
            : `Moved ${moduleName(modules, id)} to ${target.label} and kept Big tile filled with ${moduleName(modules, fallback)}.`,
      };
    }

    // Displaced tile doesn't fit source slot; refuse instead of silently emptying source.
    if (displaced) {
      return null;
    }

    // Target was empty; moving from source into target is explicit.
    writeSlot(next, source.key, "");
    return {
      pick: next,
      note: `Moved ${moduleName(modules, id)} to ${target.label}.`,
    };
  }

  const next = clonePick(pick);
  next.preset = "custom";
  const displaced = readSlot(pick, targetKey);
  writeSlot(next, targetKey, id);
  return {
    pick: next,
    note: displaced
      ? `Added ${moduleName(modules, id)} to ${target.label}, replacing ${moduleName(modules, displaced)}.`
      : `Added ${moduleName(modules, id)} to ${target.label}.`,
  };
}

/** Add or resize a module to `size` in one click. Never leaves Big empty. */
export function safeAddAtSize(
  pick: HomePick,
  moduleId: string,
  size: SlotSize,
  modules: HomeCatalog["modules"],
): LayoutChange | null {
  if (!supports(modules, moduleId, size)) return null;
  const current = findModuleSlot(pick, moduleId);
  if (current && current.size === size) {
    return { pick, note: null };
  }

  const candidates = SLOTS.filter((s) => s.size === size);
  const empty = candidates.find((s) => !readSlot(pick, s.key));
  if (empty) {
    return safePlaceWithNote(pick, empty.key, moduleId, modules);
  }

  // Prefer a slot whose occupant can safely swap back into `current`.
  if (current) {
    const swappable = candidates.find((s) => {
      const occ = readSlot(pick, s.key);
      return occ && supports(modules, occ, current.size);
    });
    if (swappable) {
      return safePlaceWithNote(pick, swappable.key, moduleId, modules);
    }
  }

  const fallbackTarget = candidates[candidates.length - 1];
  if (!fallbackTarget) return null;
  return safePlaceWithNote(pick, fallbackTarget.key, moduleId, modules);
}

/** Remove a placed module in one click. Removing Big auto-replaces it so Big stays filled. */
export function safeRemoveModule(
  pick: HomePick,
  moduleId: string,
  modules: HomeCatalog["modules"],
): LayoutChange | null {
  const current = findModuleSlot(pick, moduleId);
  if (!current) return { pick, note: null };

  const next = clonePick(pick);
  next.preset = "custom";

  if (current.size === "large") {
    const fallback = fallbackLargeModule(pick, moduleId, modules);
    if (!fallback) return null;
    const fallbackSlot = findModuleSlot(next, fallback);
    if (fallbackSlot) writeSlot(next, fallbackSlot.key, "");
    writeSlot(next, "large", fallback);
    return {
      pick: next,
      note: `Removed ${moduleName(modules, moduleId)} from Big tile and replaced it with ${moduleName(modules, fallback)} so Big stays filled.`,
    };
  }

  writeSlot(next, current.key, "");
  return {
    pick: next,
    note: `Removed ${moduleName(modules, moduleId)} from ${current.label}.`,
  };
}
