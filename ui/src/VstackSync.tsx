import { errorText } from "./errorText";
import { useEffect, useState } from "react";
import { vstackSyncNow, vstackSyncStatus, type VstackStatus } from "./api";

/** Synced tag (or bundled version), commit, and skill count on one line. */
export function vstackStatusLine(status: VstackStatus): string {
  const tag = status.tag ?? status.version;
  const commit = status.commit.slice(0, 12);
  const source = status.source === "synced" ? "synced" : "bundled";
  return `${source} ${tag} · ${commit} · ${status.skillCount} skills`;
}

/** Last sync timestamp or offline-ready fallback line. */
export function vstackLastSyncLine(status: VstackStatus): string {
  return status.lastSyncMs != null
    ? `Last sync: ${new Date(status.lastSyncMs).toLocaleString()}`
    : "Last sync: Never synced (offline fallback ready)";
}

/** vstack sync status and Sync now. `onSynced` reloads the skill list. */
export function VstackSyncBar({ onSynced }: { onSynced: () => void }) {
  const [status, setStatus] = useState<VstackStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);

  useEffect(() => {
    let gone = false;
    vstackSyncStatus().then(
      (next) => {
        if (!gone && next?.commit) setStatus(next);
      },
      (err) => {
        if (!gone) setNote(errorText(err));
      },
    );
    return () => {
      gone = true;
    };
  }, []);

  async function syncNow() {
    setBusy(true);
    setNote(null);
    try {
      const next = await vstackSyncNow();
      if (next?.commit) setStatus(next);
      onSynced();
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  const displayedNote = note ?? status?.lastError ?? null;

  return (
    <div className="vstack-sync" role="group" aria-label="Built-in skills sync">
      {status && (
        <>
          <p className="note">{vstackStatusLine(status)}</p>
          <p className="note">{vstackLastSyncLine(status)}</p>
        </>
      )}
      <button type="button" disabled={busy} onClick={() => void syncNow()}>
        {busy ? "Syncing…" : "Sync now"}
      </button>
      {displayedNote && (
        <p className="note" role="status">
          {displayedNote}
        </p>
      )}
    </div>
  );
}
