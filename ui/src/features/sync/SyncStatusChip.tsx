import { useEffect, useRef, useState } from "react";
import {
  getSyncStatus,
  subscribeSyncStatus,
  type GlobalSyncState,
  type SyncStatusSnapshot,
} from "./syncApi";
import "./Sync.css";
import "./SyncConflictStatus.css";

export type SyncChipPhase = "loading" | "ready" | "error";

const STATE_LABELS: Record<GlobalSyncState, string> = {
  not_paired: "Not paired",
  synced: "Synced",
  syncing: "Syncing",
  catching_up: "Catching up",
  paused: "Paused",
  offline_saved: "Offline — changes saved on this device",
  attention_needed: "Attention needed",
};

export function syncChipText(
  snapshot: SyncStatusSnapshot | null,
  phase: SyncChipPhase = snapshot ? "ready" : "loading",
): string {
  if (!snapshot) {
    return phase === "error" ? "Sync status unavailable" : "Checking sync…";
  }
  const pending =
    snapshot.pendingOutboundTotal + snapshot.pendingInboundTotal + snapshot.pendingBlobsTotal;
  switch (snapshot.globalState) {
    case "syncing":
      return pending > 0 ? `Syncing (${pending})` : "Syncing";
    case "catching_up":
      return pending > 0 ? `Catching up (${pending})` : "Catching up";
    case "attention_needed": {
      const conflicts = snapshot.unresolvedConflictsCount;
      if (conflicts > 0) {
        return `Attention needed (${conflicts} ${conflicts === 1 ? "conflict" : "conflicts"})`;
      }
      return STATE_LABELS.attention_needed;
    }
    default:
      return STATE_LABELS[snapshot.globalState];
  }
}

/**
 * Compact global sync status chip mounted in app chrome (outside Chat layout).
 * Reachable when the sidebar is collapsed and never overlaps window controls.
 */
export function SyncStatusChip({
  remote = false,
  onOpenDevices,
}: {
  remote?: boolean;
  onOpenDevices: () => void;
}) {
  const [snapshot, setSnapshot] = useState<SyncStatusSnapshot | null>(null);
  const [phase, setPhase] = useState<SyncChipPhase>("loading");
  const versionRef = useRef(0);

  useEffect(() => {
    if (remote) return;
    let live = true;
    const loadVersion = ++versionRef.current;

    let req: Promise<SyncStatusSnapshot>;
    try {
      req = Promise.resolve(getSyncStatus());
    } catch (err) {
      req = Promise.reject(err);
    }
    req.then(
      (next) => {
        if (!live || loadVersion < versionRef.current) return;
        if (next) {
          setSnapshot(next);
          setPhase("ready");
        } else {
          setPhase("error");
        }
      },
      () => {
        if (!live || loadVersion < versionRef.current) return;
        setPhase("error");
      },
    );

    let unlisten: (() => void) | undefined;
    Promise.resolve()
      .then(() =>
        subscribeSyncStatus((next) => {
          if (!live || !next) return;
          versionRef.current += 1;
          setSnapshot(next);
          setPhase("ready");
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
      versionRef.current += 1;
      unlisten?.();
    };
  }, [remote]);

  if (remote) return null;

  const chipModifier = snapshot ? snapshot.globalState : phase;
  const label = syncChipText(snapshot, phase);

  return (
    <button
      type="button"
      className={`sync-chip sync-chip--${chipModifier}`}
      aria-label={`Sync status: ${label}`}
      title={`${label}. Open Devices & Sync.`}
      onClick={onOpenDevices}
    >
      <span className="sync-chip-dot" aria-hidden="true" />
      <span className="sync-chip-label">{label}</span>
    </button>
  );
}
