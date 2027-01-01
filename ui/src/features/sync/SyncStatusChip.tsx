import { useEffect, useState } from "react";
import {
  getSyncStatus,
  subscribeSyncStatus,
  type GlobalSyncState,
  type SyncStatusSnapshot,
} from "./syncApi";
import "./Sync.css";

const STATE_LABELS: Record<GlobalSyncState, string> = {
  not_paired: "Not paired",
  synced: "Synced",
  syncing: "Syncing",
  catching_up: "Catching up",
  paused: "Paused",
  offline_saved: "Offline — changes saved on this device",
  attention_needed: "Attention needed",
};

export function syncChipText(snapshot: SyncStatusSnapshot | null): string {
  if (!snapshot) return STATE_LABELS.not_paired;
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

  useEffect(() => {
    if (remote) return;
    let live = true;
    const load = () => {
      Promise.resolve()
        .then(() => getSyncStatus())
        .then(
          (next) => {
            if (live && next) setSnapshot(next);
          },
          () => {
            if (live) setSnapshot(null);
          },
        );
    };
    load();
    let unlisten: (() => void) | undefined;
    Promise.resolve()
      .then(() =>
        subscribeSyncStatus((next) => {
          if (live && next) setSnapshot(next);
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
  }, [remote]);

  if (remote) return null;

  const state: GlobalSyncState = snapshot?.globalState ?? "not_paired";
  const label = syncChipText(snapshot);

  return (
    <button
      type="button"
      className={`sync-chip sync-chip--${state}`}
      aria-label={`Sync status: ${label}`}
      title={`${label}. Open Devices & Sync.`}
      onClick={onOpenDevices}
    >
      <span className="sync-chip-dot" aria-hidden="true" />
      <span className="sync-chip-label">{label}</span>
    </button>
  );
}
