/** Local frecency store for Home shortcuts and the Ctrl+K command palette.
 * Scores combine usage frequency, recency bonuses, and 7-day half-life decay. */

export const SHORTCUT_FRECENCY_KEY = "shortcut_frecency";
export const SHORTCUT_FRECENCY_EVENT = "grokhub:shortcut-frecency";
export const FRECENCY_HALF_LIFE_MS = 7 * 24 * 60 * 60 * 1000;

const HOUR_MS = 60 * 60 * 1000;
const DAY_MS = 24 * HOUR_MS;
const PIN_WEIGHT = 1_000_000;

export type ShortcutKind =
  | "action"
  | "thread"
  | "model"
  | "objective"
  | "view"
  | "command"
  | "settings";

export interface FrecencyEntry {
  id: string;
  label?: string;
  kind?: ShortcutKind;
  count: number;
  lastUsedMs: number;
  pinned: boolean;
}

export interface FrecencyStore {
  version: 1;
  entries: Record<string, FrecencyEntry>;
}

export function emptyFrecencyStore(): FrecencyStore {
  return { version: 1, entries: {} };
}

function isValidEntry(value: unknown): value is FrecencyEntry {
  if (!value || typeof value !== "object") return false;
  const v = value as Record<string, unknown>;
  return (
    typeof v.id === "string" &&
    v.id.length > 0 &&
    typeof v.count === "number" &&
    Number.isFinite(v.count) &&
    v.count >= 0 &&
    typeof v.lastUsedMs === "number" &&
    Number.isFinite(v.lastUsedMs) &&
    typeof v.pinned === "boolean"
  );
}

export function loadFrecencyStore(): FrecencyStore {
  try {
    if (typeof window === "undefined") return emptyFrecencyStore();
    const raw = window.localStorage.getItem(SHORTCUT_FRECENCY_KEY);
    if (!raw) return emptyFrecencyStore();
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object") return emptyFrecencyStore();
    const doc = parsed as Record<string, unknown>;
    if (doc.version !== 1 || !doc.entries || typeof doc.entries !== "object") {
      return emptyFrecencyStore();
    }
    const entries: Record<string, FrecencyEntry> = {};
    for (const [key, entry] of Object.entries(doc.entries as Record<string, unknown>)) {
      if (isValidEntry(entry)) {
        entries[key] = { ...entry, id: key };
      }
    }
    return { version: 1, entries };
  } catch {
    return emptyFrecencyStore();
  }
}

export function saveFrecencyStore(store: FrecencyStore): void {
  try {
    if (typeof window === "undefined") return;
    window.localStorage.setItem(SHORTCUT_FRECENCY_KEY, JSON.stringify(store));
    window.dispatchEvent(new CustomEvent<FrecencyStore>(SHORTCUT_FRECENCY_EVENT, { detail: store }));
  } catch {
    // Ignore storage quota or sandbox errors.
  }
}

export function hasFrecencyData(store: FrecencyStore | undefined): boolean {
  if (!store) return false;
  for (const entry of Object.values(store.entries)) {
    if (entry.pinned || entry.count > 0) return true;
  }
  return false;
}

/** Pure frecency score: frequency + recency bonus with 7-day half-life time decay. */
export function frecencyScore(
  entry: FrecencyEntry | undefined,
  nowMs: number = Date.now(),
): number {
  if (!entry || entry.count <= 0) return 0;
  const ageMs = Math.max(0, nowMs - entry.lastUsedMs);
  const decay = Math.pow(0.5, ageMs / FRECENCY_HALF_LIFE_MS);
  const recencyBonus = ageMs < HOUR_MS ? 2 : ageMs < DAY_MS ? 1 : 0;
  return (entry.count + recencyBonus) * decay;
}

/** Combined weight for ranking: pinned items always float ahead of unpinned items. */
export function frecencyWeight(
  store: FrecencyStore | undefined,
  id: string,
  nowMs: number = Date.now(),
): number {
  const entry = store?.entries[id];
  if (!entry) return 0;
  return (entry.pinned ? PIN_WEIGHT : 0) + frecencyScore(entry, nowMs);
}

export function recordFrecencyUse(
  id: string,
  meta?: { label?: string; kind?: ShortcutKind },
  nowMs: number = Date.now(),
): FrecencyStore {
  const current = loadFrecencyStore();
  const prev = current.entries[id];
  const nextEntry: FrecencyEntry = {
    id,
    label: meta?.label ?? prev?.label,
    kind: meta?.kind ?? prev?.kind,
    count: (prev?.count ?? 0) + 1,
    lastUsedMs: nowMs,
    pinned: prev?.pinned ?? false,
  };
  const next: FrecencyStore = {
    version: 1,
    entries: { ...current.entries, [id]: nextEntry },
  };
  saveFrecencyStore(next);
  return next;
}

export function toggleFrecencyPin(
  id: string,
  meta?: { label?: string; kind?: ShortcutKind },
  nowMs: number = Date.now(),
): FrecencyStore {
  const current = loadFrecencyStore();
  const prev = current.entries[id];
  const pinned = !(prev?.pinned ?? false);
  const entries = { ...current.entries };
  if (!pinned && (prev?.count ?? 0) === 0) {
    delete entries[id];
  } else {
    entries[id] = {
      id,
      label: meta?.label ?? prev?.label,
      kind: meta?.kind ?? prev?.kind,
      count: prev?.count ?? 0,
      lastUsedMs: prev?.lastUsedMs ?? nowMs,
      pinned,
    };
  }
  const next: FrecencyStore = { version: 1, entries };
  saveFrecencyStore(next);
  return next;
}

export function resetFrecencyRanking(): FrecencyStore {
  const empty = emptyFrecencyStore();
  try {
    if (typeof window !== "undefined") {
      window.localStorage.removeItem(SHORTCUT_FRECENCY_KEY);
      window.dispatchEvent(
        new CustomEvent<FrecencyStore>(SHORTCUT_FRECENCY_EVENT, { detail: empty }),
      );
    }
  } catch {
    // Ignore storage errors.
  }
  return empty;
}

/** Stable sort placing pinned items first, then used items by descending
 * frecency score, then untouched items in their original order. */
export function rankByFrecency<T>(
  items: readonly T[],
  getId: (item: T) => string,
  store: FrecencyStore | undefined,
  nowMs: number = Date.now(),
): T[] {
  if (!hasFrecencyData(store)) return [...items];
  return items
    .map((item, idx) => {
      const entry = store?.entries[getId(item)];
      const pinned = entry?.pinned ? 1 : 0;
      const score = frecencyScore(entry, nowMs);
      return { item, idx, pinned, score };
    })
    .sort((a, b) => {
      if (a.pinned !== b.pinned) return b.pinned - a.pinned;
      if (a.score !== b.score) return b.score - a.score;
      return a.idx - b.idx;
    })
    .map((x) => x.item);
}
