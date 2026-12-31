import { useCallback, useEffect, useState } from "react";
import {
  clearSyncActivity,
  getSyncActivity,
  type SyncActivityEntry,
  type SyncActivityFilter,
} from "./syncApi";
import "./Sync.css";

const ACTIVITY_PAGE_SIZE = 25;

const FILTER_OPTIONS: { id: SyncActivityFilter; label: string }[] = [
  { id: "all", label: "All" },
  { id: "errors", label: "Errors" },
  { id: "conflicts", label: "Conflicts" },
  { id: "skipped", label: "Skipped" },
];

function formatTime(tsMs: number): string {
  try {
    return new Date(tsMs).toLocaleString();
  } catch {
    return String(tsMs);
  }
}

/**
 * Persistent redacted sync activity log with All/Errors/Conflicts/Skipped
 * filters, device filter, "Show more", and single-click "Clear log".
 */
export function SyncActivityLog({
  shown = true,
  refreshKey = 0,
  peers = [],
  onGlobalError,
}: {
  shown?: boolean;
  refreshKey?: number;
  peers?: { peerId: string; displayName: string }[];
  onGlobalError?: (err: unknown) => void;
}) {
  const [filter, setFilter] = useState<SyncActivityFilter>("all");
  const [peerFilter, setPeerFilter] = useState<string>("");
  const [entries, setEntries] = useState<SyncActivityEntry[]>([]);
  const [hasMore, setHasMore] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [loading, setLoading] = useState(false);

  const load = useCallback(
    (offset: number, append: boolean) => {
      if (!shown) return;
      Promise.resolve()
        .then(() =>
          getSyncActivity(filter, peerFilter || null, offset, ACTIVITY_PAGE_SIZE),
        )
        .then(
          (page) => {
            if (!page) return;
            setEntries((prev) => (append ? [...prev, ...page.entries] : page.entries));
            setHasMore(Boolean(page.hasMore));
          },
          (err) => onGlobalError?.(err),
        )
        .finally(() => setLoading(false));
    },
    [shown, filter, peerFilter, onGlobalError],
  );

  useEffect(() => {
    load(0, false);
  }, [load, refreshKey]);

  async function handleClear() {
    setClearing(true);
    try {
      await clearSyncActivity();
      setEntries([]);
      setHasMore(false);
    } catch (err) {
      onGlobalError?.(err);
    } finally {
      setClearing(false);
    }
  }

  return (
    <div className="sync-activity-panel" aria-label="Sync activity log">
      <div className="sync-activity-toolbar">
        <div className="sync-activity-filters" role="group" aria-label="Filter sync activity">
          {FILTER_OPTIONS.map((opt) => (
            <button
              key={opt.id}
              type="button"
              className={filter === opt.id ? "primary" : "quiet"}
              aria-pressed={filter === opt.id}
              onClick={() => setFilter(opt.id)}
            >
              {opt.label}
            </button>
          ))}
        </div>
        <div className="sync-activity-actions">
          <select
            aria-label="Filter activity by device"
            value={peerFilter}
            onChange={(e) => setPeerFilter(e.target.value)}
          >
            <option value="">All devices</option>
            {peers.map((p) => (
              <option key={p.peerId} value={p.peerId}>
                {p.displayName}
              </option>
            ))}
          </select>
          <button
            type="button"
            className="quiet"
            disabled={clearing || entries.length === 0}
            onClick={() => void handleClear()}
          >
            Clear log
          </button>
        </div>
      </div>

      {entries.length === 0 ? (
        <p className="empty">No sync activity recorded yet.</p>
      ) : (
        <ul className="sync-activity-list" aria-label="Activity entries">
          {entries.map((entry) => (
            <li key={entry.id} className="sync-activity-row">
              <div className="sync-activity-row-head">
                <span>
                  <strong>{entry.peerName || entry.peerId}</strong> · {entry.transport} ·{" "}
                  {entry.direction}
                </span>
                <span className={`sync-activity-status--${entry.status}`}>
                  {entry.status} · {formatTime(entry.tsMs)}
                </span>
              </div>
              <div className="sync-activity-summary">{entry.summary}</div>
            </li>
          ))}
        </ul>
      )}

      {hasMore && (
        <button
          type="button"
          className="quiet"
          disabled={loading}
          onClick={() => {
            setLoading(true);
            load(entries.length, true);
          }}
        >
          Show more
        </button>
      )}
    </div>
  );
}
