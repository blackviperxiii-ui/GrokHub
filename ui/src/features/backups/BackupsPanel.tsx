import { useEffect, useState, type MouseEvent } from "react";
import { errorText } from "../../errorText";
import { listActionBackups, undoActionBackup, type ActionBackupRow } from "./backupsApi";

/** Only genuine pointer clicks trigger one-click Undo. */
function pointer(e: MouseEvent) {
  return e.detail > 0;
}

/** Settings -> Behavior panel showing recent automatic backups with one-click Undo. */
export function BackupsPanel() {
  const [rows, setRows] = useState<ActionBackupRow[] | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    listActionBackups().then(
      (list) => {
        if (alive) setRows(list);
      },
      () => {
        if (alive) setRows([]);
      },
    );
    return () => {
      alive = false;
    };
  }, []);

  async function undo(e: MouseEvent, actionId: string) {
    if (!pointer(e) || busyId !== null) return;
    setBusyId(actionId);
    try {
      const answer = await undoActionBackup(actionId);
      setRows(answer.rows);
      setStatus(answer.status);
    } catch (err) {
      setStatus(errorText(err));
    } finally {
      setBusyId(null);
    }
  }

  if (!rows) return null;

  return (
    <section className="backups-section" aria-label="Action backups">
      <h2>Action backups</h2>
      {rows.length === 0 ? (
        <p className="note">
          No automatic action backups yet. Reversible destructive actions create a snapshot here for one-click Undo.
        </p>
      ) : (
        <ul className="backups-rows" aria-label="Recent action backups">
          {rows.map((r) => (
            <li key={r.actionId} className="backups-row" aria-label={r.summary}>
              <p className="card-status">
                {r.summary} ({r.strategyLabel})
              </p>
              <div className="card-buttons">
                {r.restoredMs !== null ? (
                  <span className="note">Restored</span>
                ) : (
                  <button
                    type="button"
                    className="quiet"
                    disabled={busyId !== null}
                    onClick={(e) => void undo(e, r.actionId)}
                  >
                    {busyId === r.actionId ? "Restoring…" : "Undo"}
                  </button>
                )}
              </div>
            </li>
          ))}
        </ul>
      )}
      {status && (
        <p className="note" role="status">
          {status}
        </p>
      )}
    </section>
  );
}
