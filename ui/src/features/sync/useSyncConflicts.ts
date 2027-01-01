import { useCallback, useEffect, useState } from "react";
import {
  getSyncConflicts,
  resolveSyncConflict,
  subscribeSyncStatus,
  type ConflictChoice,
  type SyncConflictCopy,
} from "./syncApi";

/**
 * Loads unresolved sync conflicts and refreshes when sync status events arrive.
 * Silently degrades to an empty list when the transport/command is unavailable.
 */
export function useSyncConflicts(enabled = true) {
  const [conflicts, setConflicts] = useState<SyncConflictCopy[]>([]);

  const refresh = useCallback(() => {
    if (!enabled) return;
    Promise.resolve()
      .then(() => getSyncConflicts())
      .then(
        (list) => setConflicts(Array.isArray(list) ? list : []),
        () => setConflicts([]),
      );
  }, [enabled]);

  useEffect(() => {
    if (!enabled) return;
    let live = true;
    Promise.resolve()
      .then(() => getSyncConflicts())
      .then(
        (list) => {
          if (live) setConflicts(Array.isArray(list) ? list : []);
        },
        () => {
          if (live) setConflicts([]);
        },
      );
    let unlisten: (() => void) | undefined;
    Promise.resolve()
      .then(() =>
        subscribeSyncStatus(() => {
          if (live) refresh();
        }),
      )
      .then(
        (fn) => {
          if (live) unlisten = fn;
          else fn();
        },
        () => {},
      );
    return () => {
      live = false;
      unlisten?.();
    };
  }, [enabled, refresh]);

  const resolve = useCallback(async (conflictId: string, choice: ConflictChoice) => {
    const next = await resolveSyncConflict(conflictId, choice);
    setConflicts(Array.isArray(next) ? next : []);
  }, []);

  return { conflicts, refresh, resolve };
}

export function findConflictForItem(
  conflicts: SyncConflictCopy[],
  kind: string,
  itemId: string,
): SyncConflictCopy | undefined {
  return conflicts.find((c) => !c.resolved && c.kind === kind && c.itemId === itemId);
}
