import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  getFleetLinks,
  getFleetService,
  retrySnapshotCleanup,
  getSyncPersonalLocations,
  getSyncRecoveryStatus,
  onSyncApplied,
  setFleetService,
  setSyncPersonalLocations,
  syncFleetPeer,
  unpairFleetPeer,
  type FleetLink,
  type FleetServiceView,
  type SyncRecoveryPhase,
  type SyncRecoveryStatus,
} from "../../api";
import { startPoll } from "../poll/startPoll";
import { setFleetPeerPaused } from "../sync/syncApi";
import { Toggle } from "../../Toggle";
import { StatusLine, useNote } from "../../ui";
import "./Fleet.css";

const LINK_POLL_MS = 10_000;
/** How many peer rows to paint before "Show more", so a large tailnet stays responsive. */
export const LINK_PAGE = 40;

export const LINK_STATUS_LABELS: Record<FleetLink["status"], string> = {
  connected: "Connected",
  reconnecting: "Reconnecting",
  offline: "Offline",
};

export const SYNC_STATE_LABELS: Record<NonNullable<FleetLink["syncState"]>, string> = {
  idle: "Waiting to sync",
  syncing: "Syncing…",
  synced: "Synced",
  offline_queued: "Queued offline",
  paused: "Paused",
  recovering: "Resyncing",
  error: "Sync error",
};

export const RECOVERY_PHASE_LABELS: Record<SyncRecoveryPhase, string> = {
  healthy: "Healthy",
  recovering: "Recovering",
  resyncing: "Resyncing",
  pausedError: "Paused (needs attention)",
};

export const SYNC_PERSONAL_LOCATIONS_LABEL = "Sync saved personal locations";
export const BACKGROUND_SERVICE_LABEL = "Keep paired links running when app is quit";
export const BACKGROUND_SERVICE_HELP =
  "Closing the window keeps paired links alive in the tray by default. Turn this on to also keep the links available for background sync after quit or reboot.";
export const SEARCH_PEERS = "Search paired devices";
export const NO_MATCHING_PEERS = "No paired devices match that search.";

export type FleetLinkFilter = "all" | "online" | "offline" | "error";

export const LINK_FILTERS: { id: FleetLinkFilter; label: string }[] = [
  { id: "all", label: "All" },
  { id: "online", label: "Online" },
  { id: "offline", label: "Offline" },
  { id: "error", label: "Sync error" },
];

function dotClass(status: FleetLink["status"]): string {
  if (status === "connected") return "fleet-pill fleet-pill--live";
  if (status === "reconnecting") return "fleet-pill fleet-pill--warn";
  return "fleet-pill";
}

function agoText(at: number | null, now: number): string {
  if (at === null) return "waiting for first heartbeat";
  const mins = Math.floor(Math.max(0, now - at) / 60_000);
  if (mins < 1) return "just now";
  if (mins < 60) return `${mins} min ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours} h ago`;
  const days = Math.floor(hours / 24);
  return `${days} ${days === 1 ? "day" : "days"} ago`;
}

function syncLine(link: FleetLink, now: number): string {
  if (link.paused) return "Sync: Paused on this device";
  const state = link.syncState ?? "idle";
  const label = SYNC_STATE_LABELS[state];
  if (link.lastSyncAt != null) {
    return `Sync: ${label} (${agoText(link.lastSyncAt, now)})`;
  }
  return `Sync: ${label}`;
}

function errMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  return String(err);
}

const QUIET_SYNC_STATUS = new Set([
  "Private memory locked — some memory will sync after unlock",
  "Memory sync is paused on this device; other data is still syncing.",
  "clock looks wrong",
]);

/** True when this peer's last sync failed and Retry should show. */
export function peerSyncFailed(link: FleetLink): boolean {
  const quiet = link.lastSyncError != null && QUIET_SYNC_STATUS.has(link.lastSyncError);
  return (link.syncState ?? "idle") === "error" || (Boolean(link.lastSyncError) && !quiet);
}

/** Case-insensitive match on name, address, transport, and id. */
export function fleetLinkMatches(link: FleetLink, query: string, filter: FleetLinkFilter): boolean {
  const q = query.trim().toLowerCase();
  if (q) {
    const hay = `${link.hubName} ${link.address} ${link.transport} ${link.hubId} ${link.os ?? ""}`.toLowerCase();
    if (!hay.includes(q)) return false;
  }
  switch (filter) {
    case "all":
      return true;
    case "online":
      return link.status === "connected";
    case "offline":
      return link.status !== "connected";
    case "error":
      return peerSyncFailed(link);
    default: {
      const exhaustive: never = filter;
      return exhaustive;
    }
  }
}

/** Quiet auto-reconnect status list for every paired mesh peer, with per-peer
 * busy/error isolation and single-click Pause/Resume. */
export function FleetLinksCard({
  refreshKey = 0,
  onUnpaired,
  shown = true,
  showSettingsCards = true,
  onGlobalError,
  onLinksChanged,
}: {
  refreshKey?: number;
  onUnpaired?: () => void;
  /** False while the page is off screen: no reads or polls. */
  shown?: boolean;
  /** False when Devices renders What syncs and Background service separately. */
  showSettingsCards?: boolean;
  onGlobalError?: (err: unknown) => void;
  onLinksChanged?: () => void;
}) {
  const [links, setLinks] = useState<FleetLink[] | null>(null);
  const [service, setService] = useState<FleetServiceView | null>(null);
  const [recovery, setRecovery] = useState<SyncRecoveryStatus | null>(null);
  const [syncLocations, setSyncLocations] = useState<boolean | null>(null);
  const [peerBusy, setPeerBusy] = useState<Record<string, boolean>>({});
  const [peerErrors, setPeerErrors] = useState<Record<string, string>>({});
  const [settingsBusy, setSettingsBusy] = useState(false);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<FleetLinkFilter>("all");
  const [visibleCount, setVisibleCount] = useState(LINK_PAGE);
  const peerBusyRef = useRef<Set<string>>(new Set());
  const seqRef = useRef(0);
  const [now, setNow] = useState(() => Date.now());
  const { note, fail, clear } = useNote();

  const reportGlobalError = useCallback(
    (err: unknown) => {
      fail(err);
      onGlobalError?.(err);
    },
    [fail, onGlobalError],
  );

  const refresh = useCallback(() => {
    const seq = ++seqRef.current;
    getFleetLinks().then(
      (next) => {
        if (seq === seqRef.current) {
          setLinks(next);
          setNow(Date.now());
        }
      },
      () => {
        if (seq === seqRef.current) setLinks((prev) => prev ?? []);
      },
    );
    getSyncRecoveryStatus().then(
      (status) => {
        if (seq === seqRef.current) {
          setRecovery(status);
        }
      },
      () => {
        if (seq === seqRef.current) setRecovery(null);
      },
    );
  }, []);

  useEffect(() => {
    if (!shown) return;
    refresh();
    if (showSettingsCards) {
      getFleetService().then(setService, () => setService(null));
      getSyncPersonalLocations().then(setSyncLocations, () => setSyncLocations(false));
    }
    const stopPoll = startPoll(refresh, { intervalMs: LINK_POLL_MS });
    let stopListen: (() => void) | undefined;
    let dropped = false;
    void onSyncApplied(() => {
      refresh();
    })
      .then((unlisten) => {
        if (dropped) unlisten();
        else stopListen = unlisten;
      })
      .catch(() => {});
    return () => {
      dropped = true;
      stopPoll();
      stopListen?.();
    };
  }, [refresh, refreshKey, shown, showSettingsCards]);

  const filtered = useMemo(() => {
    if (!links) return [];
    return links.filter((link) => fleetLinkMatches(link, query, filter));
  }, [links, query, filter]);

  const visible = filtered.slice(0, visibleCount);

  async function handleSyncNow(hubId: string) {
    if (peerBusyRef.current.has(hubId)) return;
    peerBusyRef.current.add(hubId);
    setPeerBusy((prev) => ({ ...prev, [hubId]: true }));
    setPeerErrors((prev) => {
      const next = { ...prev };
      delete next[hubId];
      return next;
    });
    const seq = ++seqRef.current;
    try {
      const next = await syncFleetPeer(hubId);
      if (seq === seqRef.current) {
        setLinks(next);
        setNow(Date.now());
      }
      onLinksChanged?.();
    } catch (err) {
      setPeerErrors((prev) => ({ ...prev, [hubId]: errMessage(err) }));
    } finally {
      peerBusyRef.current.delete(hubId);
      setPeerBusy((prev) => {
        const next = { ...prev };
        delete next[hubId];
        return next;
      });
    }
  }

  async function handleTogglePause(link: FleetLink) {
    const hubId = link.hubId;
    if (peerBusyRef.current.has(hubId)) return;
    peerBusyRef.current.add(hubId);
    setPeerBusy((prev) => ({ ...prev, [hubId]: true }));
    setPeerErrors((prev) => {
      const next = { ...prev };
      delete next[hubId];
      return next;
    });
    const nextPaused = !link.paused;
    try {
      await setFleetPeerPaused(hubId, nextPaused);
      setLinks((prev) =>
        prev
          ? prev.map((row) =>
              row.hubId === hubId
                ? {
                    ...row,
                    paused: nextPaused,
                    syncState: nextPaused ? "paused" : row.syncState === "paused" ? "idle" : row.syncState,
                  }
                : row,
            )
          : prev,
      );
      refresh();
      onLinksChanged?.();
    } catch (err) {
      setPeerErrors((prev) => ({ ...prev, [hubId]: errMessage(err) }));
    } finally {
      peerBusyRef.current.delete(hubId);
      setPeerBusy((prev) => {
        const next = { ...prev };
        delete next[hubId];
        return next;
      });
    }
  }

  async function handleUnpair(hubId: string) {
    if (peerBusyRef.current.has(hubId)) return;
    peerBusyRef.current.add(hubId);
    setPeerBusy((prev) => ({ ...prev, [hubId]: true }));
    const seq = ++seqRef.current;
    try {
      const next = await unpairFleetPeer(hubId);
      if (seq === seqRef.current) {
        setLinks(next);
        clear();
        onUnpaired?.();
      }
      onLinksChanged?.();
    } catch (err) {
      setPeerErrors((prev) => ({ ...prev, [hubId]: errMessage(err) }));
    } finally {
      peerBusyRef.current.delete(hubId);
      setPeerBusy((prev) => {
        const next = { ...prev };
        delete next[hubId];
        return next;
      });
    }
  }

  async function toggleLocations(on: boolean) {
    if (settingsBusy) return;
    setSettingsBusy(true);
    try {
      const next = await setSyncPersonalLocations(on);
      setSyncLocations(next);
      clear();
    } catch (err) {
      reportGlobalError(err);
    } finally {
      setSettingsBusy(false);
    }
  }

  async function toggleService(on: boolean) {
    if (settingsBusy) return;
    setSettingsBusy(true);
    try {
      const next = await setFleetService(on);
      setService(next);
      clear();
    } catch (err) {
      reportGlobalError(err);
    } finally {
      setSettingsBusy(false);
    }
  }

  async function handleRetryCleanup() {
    if (settingsBusy) return;
    setSettingsBusy(true);
    try {
      const next = await retrySnapshotCleanup();
      setService(next);
      clear();
    } catch (err) {
      reportGlobalError(err);
    } finally {
      setSettingsBusy(false);
    }
  }

  const showRecovery = recovery !== null && recovery.phase !== "healthy";

  if (
    (links === null || links.length === 0) &&
    (!showSettingsCards || (service === null && syncLocations === null)) &&
    !showRecovery
  ) {
    return null;
  }

  return (
    <div className="fleet-links-panel" aria-label="Persistent fleet links">
      {showRecovery && recovery && (
        <div
          className={`fleet-recovery-banner${recovery.phase === "pausedError" ? " fleet-recovery-banner--error" : ""}`}
          role="status"
          aria-live="polite"
        >
          <p className="fleet-recovery-line">
            {recovery.phase === "pausedError"
              ? "Sync paused — local data repair needs attention"
              : "Sync data was repaired; resyncing with your devices"}
          </p>
          {recovery.records.length > 0 && (
            <details className="fleet-recovery-details">
              <summary>Details</summary>
              <ul className="fleet-recovery-list">
                {recovery.records.map((rec, idx) => (
                  <li key={`${rec.quarantinedName}-${idx}`} className="fleet-recovery-item">
                    <span className="fleet-recovery-store">{rec.storeName}</span>
                    <span className="fleet-recovery-state">
                      {RECOVERY_PHASE_LABELS[rec.phase]}
                    </span>
                    <code className="fleet-recovery-file" title={rec.quarantinedName}>
                      {rec.quarantinedName}
                    </code>
                    {rec.detail && <span className="fleet-recovery-detail">{rec.detail}</span>}
                  </li>
                ))}
              </ul>
            </details>
          )}
        </div>
      )}
      {links && links.length > 0 && (
        <>
          <div className="fleet-links-toolbar">
            <input
              type="search"
              aria-label={SEARCH_PEERS}
              placeholder={SEARCH_PEERS}
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                setVisibleCount(LINK_PAGE);
              }}
            />
            <div className="fleet-links-filters" role="group" aria-label="Filter paired devices">
              {LINK_FILTERS.map((item) => (
                <button
                  key={item.id}
                  type="button"
                  className={filter === item.id ? "primary" : "quiet"}
                  aria-pressed={filter === item.id}
                  onClick={() => {
                    setFilter(item.id);
                    setVisibleCount(LINK_PAGE);
                  }}
                >
                  {item.label}
                </button>
              ))}
            </div>
          </div>
          {filtered.length === 0 ? (
            <p className="empty">{NO_MATCHING_PEERS}</p>
          ) : (
            <ul className="rows fleet-links-list" aria-label="Paired devices">
              {visible.map((link) => {
                const quarantined = link.quarantinedSkills ?? [];
                const failed = peerSyncFailed(link);
                const isBusy = Boolean(peerBusy[link.hubId]);
                const inlineError = peerErrors[link.hubId];
                const pendingCount = (link.pendingOutbound ?? 0) + (link.pendingBlobs ?? 0);
                return (
                  <li key={link.hubId} className="card device">
                    <div className="fleet-card-head">
                      <div className="card-title">{link.hubName}</div>
                      <div className="fleet-card-head">
                        {link.usingHostGpu && <span className="fleet-pill fleet-pill--live">Using Host GPU</span>}
                        {link.meshLink && <span className="fleet-pill">Paired here</span>}
                        {link.paused && <span className="fleet-pill">Paused</span>}
                        <span
                          className={dotClass(link.status)}
                          aria-label={`${link.hubName} ${LINK_STATUS_LABELS[link.status]}`}
                        >
                          <span className="fleet-dot" aria-hidden="true" />
                          {LINK_STATUS_LABELS[link.status]}
                        </span>
                      </div>
                    </div>
                    <div className="card-status">
                      {link.transport} · {link.os ?? "Unknown"} · {link.address} · {agoText(link.lastSeenAt, now)}
                    </div>
                    <div className="card-detail-line">{syncLine(link, now)}</div>
                    {(pendingCount > 0 || link.currentPhase) && (
                      <div className="sync-peer-meta">
                        {link.currentPhase ? `Phase: ${link.currentPhase}` : ""}
                        {link.currentPhase && pendingCount > 0 ? " · " : ""}
                        {pendingCount > 0
                          ? `Pending: ${link.pendingOutbound ?? 0} changes, ${link.pendingBlobs ?? 0} blobs`
                          : ""}
                      </div>
                    )}
                    {inlineError && (
                      <div className="sync-peer-error" role="alert">
                        {inlineError}
                      </div>
                    )}
                    {!inlineError && link.lastSyncError && (
                      <div className={failed ? "sync-peer-error" : "card-detail-line"} role={failed ? "alert" : undefined}>
                        {link.lastSyncError}
                      </div>
                    )}
                    {quarantined.length > 0 && (
                      <div className="card-detail-line">
                        Quarantined {quarantined.length} unverified{" "}
                        {quarantined.length === 1 ? "skill" : "skills"}: {quarantined.join(", ")}
                      </div>
                    )}
                    <div className="card-buttons">
                      <button
                        type="button"
                        className="quiet"
                        disabled={isBusy || Boolean(link.paused)}
                        onClick={() => void handleSyncNow(link.hubId)}
                      >
                        {isBusy ? "Syncing…" : failed ? "Retry" : "Sync now"}
                      </button>
                      <button
                        type="button"
                        className="quiet"
                        disabled={isBusy}
                        onClick={() => void handleTogglePause(link)}
                      >
                        {link.paused ? "Resume" : "Pause"}
                      </button>
                      <button
                        type="button"
                        className="quiet"
                        disabled={isBusy}
                        onClick={() => void handleUnpair(link.hubId)}
                      >
                        Revoke
                      </button>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
          {filtered.length > visibleCount && (
            <button type="button" className="quiet" onClick={() => setVisibleCount((n) => n + LINK_PAGE)}>
              Show more
            </button>
          )}
        </>
      )}
      {!onGlobalError && (!service || !(links && links.length > 0)) && <StatusLine note={note} />}
      {showSettingsCards && syncLocations !== null && (
        <div className="card device" aria-label="Saved locations sync">
          <Toggle
            checked={syncLocations}
            disabled={settingsBusy}
            onChange={(on) => void toggleLocations(on)}
          >
            {SYNC_PERSONAL_LOCATIONS_LABEL}
          </Toggle>
        </div>
      )}
      {showSettingsCards && service && (
        <div className="card device" aria-label="Fleet background service">
          <Toggle
            checked={service.serviceInstalled}
            disabled={settingsBusy}
            onChange={(on) => void toggleService(on)}
          >
            {BACKGROUND_SERVICE_LABEL}
          </Toggle>
          <p className="note">{BACKGROUND_SERVICE_HELP}</p>
          {service.snapshotCleanupError && (
            <div className="card-detail-line" role="alert">
              <span>{service.snapshotCleanupError}</span>{" "}
              <button
                type="button"
                className="quiet"
                disabled={settingsBusy}
                onClick={() => void handleRetryCleanup()}
              >
                Retry
              </button>
            </div>
          )}
          {!onGlobalError && links && links.length > 0 && <StatusLine note={note} />}
        </div>
      )}
    </div>
  );
}

