import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
import {
  getSyncConflicts,
  resolveSyncConflict,
  subscribeSyncStatus,
  type ConflictChoice,
  type SyncConflictCopy,
} from "./syncApi";

/**
 * Loads unresolved sync conflicts and refreshes when sync status events arrive.
 * Keeps the last known conflicts when a refresh fails and ignores out-of-order
 * responses (including refreshes started before a successful resolution).
 */
export function useSyncConflicts(enabled = true) {
  const [conflicts, setConflicts] = useState<SyncConflictCopy[]>([]);
  const [error, setError] = useState<string | null>(null);
  const seqRef = useRef(0);
  const mountedRef = useRef(true);
  const enabledRef = useRef(enabled);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const refresh = useCallback(() => {
    if (!enabledRef.current) return;
    const seq = ++seqRef.current;
    let req: Promise<SyncConflictCopy[]>;
    try {
      req = Promise.resolve(getSyncConflicts());
    } catch (err) {
      req = Promise.reject(err);
    }
    req.then(
      (list) => {
        if (!mountedRef.current || seq !== seqRef.current) return;
        setConflicts(Array.isArray(list) ? list : []);
        setError(null);
      },
      (err) => {
        if (!mountedRef.current || seq !== seqRef.current) return;
        setError(errorText(err, "Couldn't load sync conflicts."));
      },
    );
  }, []);

  useEffect(() => {
    enabledRef.current = enabled;
    if (!enabled) {
      seqRef.current += 1;
      return;
    }
    let live = true;
    refresh();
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
      seqRef.current += 1;
      unlisten?.();
    };
  }, [enabled, refresh]);

  const resolve = useCallback(async (conflictId: string, choice: ConflictChoice) => {
    const next = await resolveSyncConflict(conflictId, choice);
    seqRef.current += 1;
    if (mountedRef.current) {
      setConflicts(Array.isArray(next) ? next : []);
      setError(null);
    }
  }, []);

  return { conflicts, error, refresh, resolve };
}

export function findConflictForItem(
  conflicts: SyncConflictCopy[],
  kind: string,
  itemId: string,
): SyncConflictCopy | undefined {
  return conflicts.find((c) => !c.resolved && c.kind === kind && c.itemId === itemId);
}
