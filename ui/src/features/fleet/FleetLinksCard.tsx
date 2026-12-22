import { useCallback, useEffect, useRef, useState } from "react";
import {
  getFleetLinks,
  getFleetService,
  setFleetService,
  syncFleetPeer,
  unpairFleetPeer,
  type FleetLink,
  type FleetServiceView,
} from "../../api";
import { startPoll } from "../poll/startPoll";
import { Toggle } from "../../Toggle";
import { StatusLine, useNote } from "../../ui";
import "./Fleet.css";

const LINK_POLL_MS = 10_000;

export const LINK_STATUS_LABELS: Record<FleetLink["status"], string> = {
  connected: "Connected",
  reconnecting: "Reconnecting",
  offline: "Offline",
};

export const SYNC_STATE_LABELS: Record<NonNullable<FleetLink["syncState"]>, string> = {
  idle: "Waiting to sync",
  synced: "Synced",
  offline_queued: "Queued offline",
  paused: "Memory locked",
  error: "Sync error",
};

export const BACKGROUND_SERVICE_LABEL = "Keep fleet links running when app is quit";
export const BACKGROUND_SERVICE_HELP =
  "Closing the window keeps links alive in the tray by default. Turn this on to also keep paired links connected after quit or reboot.";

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
  const state = link.syncState ?? "idle";
  const label = SYNC_STATE_LABELS[state];
  if (link.lastSyncAt != null) {
    return `Sync: ${label} (${agoText(link.lastSyncAt, now)})`;
  }
  return `Sync: ${label}`;
}

/** Quiet auto-reconnect status list for paired outbound Fleet links plus the
 * optional background login service toggle. */
export function FleetLinksCard({
  refreshKey = 0,
  onUnpaired,
  shown = true,
}: {
  refreshKey?: number;
  onUnpaired?: () => void;
  /** False while the page is off screen: no reads or polls. */
  shown?: boolean;
}) {
  const [links, setLinks] = useState<FleetLink[] | null>(null);
  const [service, setService] = useState<FleetServiceView | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const seqRef = useRef(0);
  const [now, setNow] = useState(() => Date.now());
  const { note, fail, clear } = useNote();

  const refresh = useCallback(() => {
    if (busyRef.current) return;
    const seq = ++seqRef.current;
    getFleetLinks().then(
      (next) => {
        if (!busyRef.current && seq === seqRef.current) {
          setLinks(next);
          setNow(Date.now());
        }
      },
      () => {
        if (seq === seqRef.current) setLinks((prev) => prev ?? []);
      },
    );
  }, []);

  useEffect(() => {
    if (!shown) return;
    refresh();
    getFleetService().then(setService, () => setService(null));
    return startPoll(refresh, { intervalMs: LINK_POLL_MS });
  }, [refresh, refreshKey, shown]);

  async function handleSyncNow(hubId: string) {
    if (busyRef.current) return;
    busyRef.current = true;
    const seq = ++seqRef.current;
    setBusy(true);
    try {
      const next = await syncFleetPeer(hubId);
      if (seq === seqRef.current) {
        setLinks(next);
        clear();
      }
    } catch (err) {
      if (seq === seqRef.current) fail(err);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function handleUnpair(hubId: string) {
    if (busyRef.current) return;
    busyRef.current = true;
    const seq = ++seqRef.current;
    setBusy(true);
    try {
      const next = await unpairFleetPeer(hubId);
      if (seq === seqRef.current) {
        setLinks(next);
        clear();
        onUnpaired?.();
      }
    } catch (err) {
      if (seq === seqRef.current) fail(err);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function toggleService(on: boolean) {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const next = await setFleetService(on);
      setService(next);
      clear();
    } catch (err) {
      fail(err);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  if ((links === null || links.length === 0) && service === null) {
    return null;
  }

  return (
    <div className="fleet-links-panel" aria-label="Persistent fleet links">
      {links && links.length > 0 && (
        <ul className="rows" aria-label="Fleet links">
          {links.map((link) => {
            const quarantined = link.quarantinedSkills ?? [];
            return (
              <li key={link.hubId} className="card device">
                <div className="fleet-card-head">
                  <div className="card-title">{link.hubName}</div>
                  <div className="fleet-card-head">
                    {link.usingHostGpu && <span className="fleet-pill fleet-pill--live">Using Host GPU</span>}
                    <span className={dotClass(link.status)} aria-label={`${link.hubName} ${LINK_STATUS_LABELS[link.status]}`}>
                      <span className="fleet-dot" aria-hidden="true" />
                      {LINK_STATUS_LABELS[link.status]}
                    </span>
                  </div>
                </div>
                <div className="card-status">
                  {link.transport} · {link.address} · {agoText(link.lastSeenAt, now)}
                </div>
                <div className="card-detail-line">{syncLine(link, now)}</div>
                {link.lastSyncError && <div className="card-detail-line">{link.lastSyncError}</div>}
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
                    disabled={busy}
                    onClick={() => void handleSyncNow(link.hubId)}
                  >
                    Sync now
                  </button>
                  <button
                    type="button"
                    className="quiet"
                    disabled={busy}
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
      {(!service || !(links && links.length > 0)) && <StatusLine note={note} />}
      {service && (
        <div className="card device" aria-label="Fleet background service">
          <Toggle
            checked={service.serviceInstalled}
            disabled={busy}
            onChange={(on) => void toggleService(on)}
          >
            {BACKGROUND_SERVICE_LABEL}
          </Toggle>
          <p className="note">{BACKGROUND_SERVICE_HELP}</p>
          {links && links.length > 0 && <StatusLine note={note} />}
        </div>
      )}
    </div>
  );
}
