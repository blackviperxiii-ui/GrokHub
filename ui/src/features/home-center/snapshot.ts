import type { HomePage, HomeTile } from "../../api";
import type { HomeCenterSnapshot } from "./api";

export const HOME_CENTER_SNAPSHOT_VERSION = 1;
export const HOME_CENTER_SNAPSHOT_KEY = "grokhub.home_center_snapshot.v1";
export const HOME_PAGE_SNAPSHOT_KEY = "grokhub.home_page_snapshot.v1";

interface CachedHomePageEnvelope {
  version: number;
  scope: string;
  updatedAtMs: number;
  page: HomePage;
  slotTiles: Record<string, HomeTile>;
}

function safeStorage(): Storage | null {
  try {
    return typeof window !== "undefined" ? window.localStorage : null;
  } catch {
    return null;
  }
}

function pageScope(conversationId: string | undefined): string {
  return `local:${conversationId ?? ""}`;
}

export function readCachedHomeCenter(): HomeCenterSnapshot | null {
  const store = safeStorage();
  if (!store) return null;
  try {
    const raw = store.getItem(HOME_CENTER_SNAPSHOT_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<HomeCenterSnapshot> | null;
    if (
      !parsed ||
      parsed.version !== HOME_CENTER_SNAPSHOT_VERSION ||
      typeof parsed.updatedAtMs !== "number" ||
      !parsed.payload ||
      typeof parsed.payload !== "object"
    ) {
      return null;
    }
    return {
      version: parsed.version,
      updatedAtMs: parsed.updatedAtMs,
      stale: true,
      payload: parsed.payload,
    };
  } catch {
    return null;
  }
}

export function writeCachedHomeCenter(snapshot: HomeCenterSnapshot): void {
  const store = safeStorage();
  if (!store) return;
  try {
    store.setItem(HOME_CENTER_SNAPSHOT_KEY, JSON.stringify(snapshot));
  } catch {
    // Storage unavailable (quota / private mode).
  }
}

/** The last Home page, for an instant start on this computer. A paired browser
 * keeps nothing, so there this also removes a copy an older version saved. */
export function readCachedHomePage(
  conversationId: string | undefined,
  remote: boolean,
): { page: HomePage; slotTiles: Record<string, HomeTile>; updatedAtMs: number } | null {
  const store = safeStorage();
  if (!store) return null;
  try {
    if (remote) {
      store.removeItem(HOME_PAGE_SNAPSHOT_KEY);
      return null;
    }
    const raw = store.getItem(HOME_PAGE_SNAPSHOT_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<CachedHomePageEnvelope> | null;
    if (
      !parsed ||
      parsed.version !== HOME_CENTER_SNAPSHOT_VERSION ||
      parsed.scope !== pageScope(conversationId) ||
      typeof parsed.updatedAtMs !== "number" ||
      !parsed.page ||
      !Array.isArray(parsed.page.slots)
    ) {
      return null;
    }
    const slotTiles =
      parsed.slotTiles && typeof parsed.slotTiles === "object" ? parsed.slotTiles : {};
    return {
      page: parsed.page,
      slotTiles,
      updatedAtMs: parsed.updatedAtMs,
    };
  } catch {
    return null;
  }
}

export function writeCachedHomePage(
  page: HomePage,
  slotTiles: Record<string, HomeTile>,
  conversationId: string | undefined,
  remote: boolean,
): void {
  if (remote) return;
  const store = safeStorage();
  if (!store) return;
  try {
    const envelope: CachedHomePageEnvelope = {
      version: HOME_CENTER_SNAPSHOT_VERSION,
      scope: pageScope(conversationId),
      updatedAtMs: Date.now(),
      page,
      slotTiles,
    };
    store.setItem(HOME_PAGE_SNAPSHOT_KEY, JSON.stringify(envelope));
  } catch {
    // Storage unavailable (quota / private mode).
  }
}

export function clearHomeSnapshotCache(): void {
  const store = safeStorage();
  if (!store) return;
  try {
    store.removeItem(HOME_CENTER_SNAPSHOT_KEY);
    store.removeItem(HOME_PAGE_SNAPSHOT_KEY);
  } catch {
    // Ignore storage removal errors.
  }
}
