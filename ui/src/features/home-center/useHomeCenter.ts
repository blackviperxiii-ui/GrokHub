import { useEffect, useRef, useState } from "react";
import { getHomeCenter, getHomeCenterSnapshot, type HomeCenterSnapshot } from "./api";
import { readCachedHomeCenter, writeCachedHomeCenter } from "./snapshot";

export interface UseHomeCenterOptions {
  conversationId?: string;
  enabled: boolean;
  refreshKey?: number;
}

export interface UseHomeCenterResult {
  snapshot: HomeCenterSnapshot | null;
  refreshing: boolean;
}

/** Stale-while-revalidate reader for the Home Command Center aggregate.
 * Hydrates synchronously from localStorage when available, falls back to the
 * persisted backend snapshot before the live read lands, and preserves the
 * last rendered snapshot if the live refresh fails. */
export function useHomeCenter({
  conversationId,
  enabled,
  refreshKey = 0,
}: UseHomeCenterOptions): UseHomeCenterResult {
  const [snapshot, setSnapshot] = useState<HomeCenterSnapshot | null>(() =>
    enabled ? readCachedHomeCenter() : null,
  );
  const [refreshing, setRefreshing] = useState(false);
  const hasSnapshotRef = useRef(snapshot !== null);

  useEffect(() => {
    hasSnapshotRef.current = snapshot !== null;
  }, [snapshot]);

  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;
    let liveLoaded = false;

    void Promise.resolve().then(() => {
      if (!cancelled) setRefreshing(true);
    });

    if (!hasSnapshotRef.current) {
      getHomeCenterSnapshot()
        .then((saved) => {
          if (cancelled || liveLoaded || !saved) return;
          const stale: HomeCenterSnapshot = { ...saved, stale: true };
          hasSnapshotRef.current = true;
          setSnapshot(stale);
          writeCachedHomeCenter(stale);
        })
        .catch(() => {
          // Best-effort instant snapshot; live read below still runs.
        });
    }

    getHomeCenter(conversationId)
      .then((live) => {
        if (cancelled) return;
        liveLoaded = true;
        const fresh: HomeCenterSnapshot = { ...live, stale: false };
        hasSnapshotRef.current = true;
        setSnapshot(fresh);
        writeCachedHomeCenter(fresh);
      })
      .catch(() => {
        // Keep the last snapshot visible on transient failure.
      })
      .finally(() => {
        if (!cancelled) setRefreshing(false);
      });

    return () => {
      cancelled = true;
    };
  }, [conversationId, enabled, refreshKey]);

  return {
    snapshot: enabled ? snapshot : null,
    refreshing: enabled ? refreshing : false,
  };
}
