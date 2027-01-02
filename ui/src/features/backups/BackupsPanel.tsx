import { useEffect, useState, type MouseEvent } from "react";
import { errorText } from "../../errorText";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { listActionBackups, undoActionBackup, type ActionBackupRow } from "./backupsApi";

/** Only genuine pointer clicks trigger one-click Undo. */
function pointer(e: MouseEvent) {
  return e.detail > 0;
}

export function formatBackupTime(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "Time not recorded";
  try {
    return new Intl.DateTimeFormat(undefined, {
      month: "short",
      day: "numeric",
      year: "numeric",
      hour: "numeric",
      minute: "2-digit",
      timeZoneName: "short",
    }).format(new Date(ms));
  } catch {
    return new Date(ms).toLocaleString();
  }
}

export function formatBackupBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let idx = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  const text = value >= 10 ? Math.round(value).toString() : value.toFixed(1);
  return `${text} ${units[idx]}`;
}

export function formatBackupCount(count: number): string {
  return count === 1 ? "1 item" : `${count} items`;
}

/** Why a backup offers no Undo, and where its undo lives instead. */
function nothingToRestore(r: ActionBackupRow): string {
  if (r.restorePoint) return `Nothing to restore here. Windows restore point: "${r.restorePoint}"`;
  if (r.strategy === "change_ledger_record") return "Nothing to restore here. Undo it from change history.";
  if (r.partial) return "Nothing to restore here. Try /rewind in the chat.";
  return "Nothing to restore";
}

/** Settings -> Behavior panel showing recent automatic backups with one-click Undo. */
export function BackupsPanel() {
  const [rows, setRows] = useState<ActionBackupRow[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [attempt, setAttempt] = useState(0);
  const [status, setStatus] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    listActionBackups().then(
      (list) => {
        if (!alive) return;
        setError(null);
        setRows(Array.isArray(list) ? list : []);
        setLoading(false);
      },
      (err) => {
        if (!alive) return;
        setError(errorText(err));
        setLoading(false);
      },
    );
    return () => {
      alive = false;
    };
  }, [attempt]);

  function refresh() {
    if (loading || busyId !== null) return;
    setError(null);
    setLoading(true);
    setAttempt((n) => n + 1);
  }

  async function undo(e: MouseEvent, actionId: string) {
    if (!pointer(e) || loading || busyId !== null) return;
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

  return (
    <section className="backups-section" aria-label="Action backups">
      <div className="backups-head">
        <h2>Action backups</h2>
        <button
          type="button"
          className="quiet"
          disabled={loading || busyId !== null}
          aria-busy={loading}
          onClick={refresh}
        >
          Refresh
        </button>
      </div>
      {error ? (
        <ErrorCard
          message={error}
          label="Action backups error"
          onRetry={() => {
            setError(null);
            setRows(null);
            setLoading(true);
            setAttempt((n) => n + 1);
          }}
        />
      ) : !rows ? (
        <p className="note" role="status" aria-busy="true">
          Loading…
        </p>
      ) : rows.length === 0 ? (
        <p className="note">
          No automatic action backups yet. Reversible destructive actions create a snapshot here for one-click Undo.
        </p>
      ) : (
        <ul className="backups-rows" aria-label="Recent action backups">
          {rows.map((r) => (
            <li key={r.actionId} className="backups-row" aria-label={r.summary}>
              <div className="backups-row-main">
                <p className="card-status">
                  {r.summary} ({r.strategyLabel})
                </p>
                <p className="note backups-meta">
                  {formatBackupTime(r.createdMs)} · {formatBackupBytes(r.totalBytes)} ·{" "}
                  {formatBackupCount(r.targetCount)}
                </p>
                {r.partial && r.restorable !== false && (
                  <p className="note backups-meta">
                    Partial backup: some deleted files could not be identified in advance. Try /rewind in the chat
                    for those.
                  </p>
                )}
                {r.restorable === false && <p className="note backups-meta">{nothingToRestore(r)}</p>}
              </div>
              {r.restorable !== false && (
                <div className="card-buttons">
                  {r.restoredMs !== null ? (
                    <span className="note">Restored {formatBackupTime(r.restoredMs)}</span>
                  ) : (
                    <button
                      type="button"
                      className="quiet"
                      disabled={loading || busyId !== null}
                      onClick={(e) => void undo(e, r.actionId)}
                    >
                      {busyId === r.actionId ? "Restoring…" : "Undo"}
                    </button>
                  )}
                </div>
              )}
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
