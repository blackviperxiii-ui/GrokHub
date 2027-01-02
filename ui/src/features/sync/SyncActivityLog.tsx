import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
import {
  clearSyncActivity,
  getSyncActivity,
  type SyncActivityEntry,
  type SyncActivityFilter,
} from "./syncApi";
import "./Sync.css";
import "./SyncConflictStatus.css";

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
  const [phase, setPhase] = useState<"loading" | "ready" | "error">("loading");
  const [loadingMore, setLoadingMore] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [failedRequest, setFailedRequest] = useState<{
    offset: number;
    append: boolean;
  } | null>(null);
  const [clearing, setClearing] = useState(false);
  const [clearError, setClearError] = useState<string | null>(null);
  const genRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const fetchPage = useCallback(
    (nextFilter: SyncActivityFilter, nextPeer: string, offset: number, append: boolean) => {
      const gen = ++genRef.current;
      let req: ReturnType<typeof getSyncActivity>;
      try {
        req = Promise.resolve(
          getSyncActivity(nextFilter, nextPeer || null, offset, ACTIVITY_PAGE_SIZE),
        );
      } catch (err) {
        req = Promise.reject(err);
      }
      req.then(
        (page) => {
          if (!mountedRef.current || gen !== genRef.current) return;
          const safeEntries = page && Array.isArray(page.entries) ? page.entries : [];
          setEntries((prev) => (append ? [...prev, ...safeEntries] : safeEntries));
          setHasMore(Boolean(page?.hasMore));
          setPhase("ready");
          setLoadingMore(false);
          setLoadError(null);
          setFailedRequest(null);
        },
        (err) => {
          if (!mountedRef.current || gen !== genRef.current) return;
          setLoadingMore(false);
          setLoadError(
            errorText(
              err,
              append ? "Couldn't load more sync activity." : "Couldn't load sync activity.",
            ),
          );
          setFailedRequest({ offset, append });
          if (!append) setPhase("error");
        },
      );
    },
    [],
  );

  useEffect(() => {
    if (!shown) {
      genRef.current += 1;
      return;
    }
    fetchPage(filter, peerFilter, 0, false);
    return () => {
      genRef.current += 1;
    };
  }, [shown, filter, peerFilter, refreshKey, fetchPage]);

  function resetForFilterChange() {
    setEntries([]);
    setHasMore(false);
    setPhase("loading");
    setLoadingMore(false);
    setLoadError(null);
    setFailedRequest(null);
    setClearError(null);
  }

  function selectFilter(nextFilter: SyncActivityFilter) {
    if (nextFilter === filter) return;
    resetForFilterChange();
    setFilter(nextFilter);
  }

  function selectPeer(nextPeer: string) {
    if (nextPeer === peerFilter) return;
    resetForFilterChange();
    setPeerFilter(nextPeer);
  }

  function handleShowMore() {
    setLoadingMore(true);
    setLoadError(null);
    setFailedRequest(null);
    fetchPage(filter, peerFilter, entries.length, true);
  }

  function handleRetry() {
    const target = failedRequest ?? { offset: 0, append: false };
    setLoadError(null);
    setFailedRequest(null);
    if (target.append) {
      setLoadingMore(true);
    } else if (entries.length === 0) {
      setPhase("loading");
    }
    fetchPage(filter, peerFilter, target.offset, target.append);
  }

  async function handleClear() {
    setClearing(true);
    setClearError(null);
    try {
      await clearSyncActivity();
      if (!mountedRef.current) return;
      genRef.current += 1;
      setEntries([]);
      setHasMore(false);
      setPhase("ready");
      setLoadingMore(false);
      setLoadError(null);
      setFailedRequest(null);
      setClearError(null);
    } catch (err) {
      if (!mountedRef.current) return;
      setClearError(errorText(err, "Couldn't clear sync activity."));
    } finally {
      if (mountedRef.current) setClearing(false);
    }
  }

  const isFiltered = filter !== "all" || peerFilter !== "";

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
              onClick={() => selectFilter(opt.id)}
            >
              {opt.label}
            </button>
          ))}
        </div>
        <div className="sync-activity-actions">
          <select
            aria-label="Filter activity by device"
            value={peerFilter}
            onChange={(e) => selectPeer(e.target.value)}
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

      {clearError && (
        <div className="sync-inline-error" role="alert">
          <span className="sync-inline-error-text">{clearError}</span>
        </div>
      )}

      {entries.length > 0 ? (
        <>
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
          {loadError && (
            <div className="sync-inline-error" role="alert">
              <span className="sync-inline-error-text">{loadError}</span>
              <button type="button" className="quiet" onClick={handleRetry}>
                Try again
              </button>
            </div>
          )}
          {hasMore && (
            <button
              type="button"
              className="quiet"
              disabled={loadingMore}
              onClick={handleShowMore}
            >
              {loadingMore ? "Loading…" : "Show more"}
            </button>
          )}
        </>
      ) : phase === "loading" ? (
        <p className="empty sync-activity-status" role="status">
          Loading sync activity…
        </p>
      ) : loadError ? (
        <div className="sync-inline-error" role="alert">
          <span className="sync-inline-error-text">{loadError}</span>
          <button type="button" className="quiet" onClick={handleRetry}>
            Try again
          </button>
        </div>
      ) : (
        <p className="empty">
          {isFiltered ? "No activity matches these filters." : "No sync activity recorded yet."}
        </p>
      )}
    </div>
  );
}
