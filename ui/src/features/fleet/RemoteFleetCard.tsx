import { useCallback, useEffect, useState } from "react";
import {
  getRemoteFleetStatus,
  openUrl,
  setAwayFromHome,
  setCloudflareTunnel,
  type RemoteFleetView,
} from "../../api";
import { errorText } from "../../errorText";
import { copyText } from "../clipboard/copyText";
import { Toggle } from "../../Toggle";
import { StatusLine, useNote } from "../../ui";
import "./Fleet.css";

export const AWAY_TOGGLE_LABEL = "Connect away from home";
export const AWAY_TOGGLE_HELP =
  "Local network discovery stays the default. Turn this on to discover and reconnect to paired computers using Tailscale or configured Cloudflare connections, without opening router ports.";

function tailscaleSummary(view: RemoteFleetView): string {
  const ts = view.tailscale;
  switch (ts.state) {
    case "notInstalled":
      return "Not installed";
    case "serviceUnreachable":
      return "Installed (service unreachable)";
    case "stopped":
      return "Installed (stopped)";
    case "needsLogin":
      return "Installed (needs login)";
    case "running": {
      const selfName = ts.selfDnsName || ts.selfIps[0] || "Running";
      const peers = ts.onlinePeers === 1 ? "1 peer online" : `${ts.onlinePeers} peers online`;
      return `Running · ${selfName} · ${peers}`;
    }
    case "checkFailed":
      return "Check failed or timed out";
    default: {
      const exhaustive: never = ts.state;
      return exhaustive;
    }
  }
}

function warpSummary(view: RemoteFleetView): string {
  const w = view.cloudflareWarp;
  if (!w.installed) return "Not installed";
  if (!w.connected) return "Installed (disconnected)";
  if (w.organization) return `Connected · ${w.organization}`;
  return w.mode ? `Connected · ${w.mode}` : "Connected (private network)";
}

function cloudflaredSummary(view: RemoteFleetView): string {
  if (!view.cloudflared.installed) return "Not installed";
  return view.tunnelEnabled && view.tunnelHostname
    ? `Hub published at ${view.tunnelHostname}`
    : "Installed";
}

/** Optional away-from-home discovery + Cloudflare Tunnel hub settings card. */
export function RemoteFleetCard({ onChanged }: { onChanged?: () => void }) {
  const [view, setView] = useState<RemoteFleetView | null>(null);
  const [hostname, setHostname] = useState("");
  const [busy, setBusy] = useState(false);
  const { note, ok, fail, clear } = useNote();

  const refresh = useCallback(() => {
    if (typeof getRemoteFleetStatus !== "function") return;
    getRemoteFleetStatus().then(
      (next) => {
        if (!next) {
          setView(null);
          return;
        }
        setView(next);
        setHostname((prev) => prev || next.tunnelHostname || "");
      },
      () => setView(null),
    );
  }, []);

  useEffect(() => {
    refresh();
  }, [refresh]);

  if (!view) return null;

  async function toggleAway(nextOn: boolean) {
    setBusy(true);
    try {
      const next = await setAwayFromHome(nextOn);
      setView(next);
      clear();
      onChanged?.();
    } catch (err) {
      fail(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function saveTunnel(enabled: boolean) {
    setBusy(true);
    try {
      const next = await setCloudflareTunnel(enabled, hostname.trim() || null);
      setView(next);
      setHostname(next.tunnelHostname ?? "");
      ok(enabled ? "Saved Cloudflare Tunnel for this hub." : "Turned off Cloudflare Tunnel publishing.");
      onChanged?.();
    } catch (err) {
      fail(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  function openLink(url: string) {
    void openUrl(url).catch(() => ok(`Open ${url}`));
  }

  return (
    <div className="card device remote-fleet-card" aria-label="Connect away from home">
      <div className="fleet-card-head">
        <div className="card-title">{AWAY_TOGGLE_LABEL}</div>
        <Toggle
          checked={view.awayFromHome}
          disabled={busy}
          ariaLabel={AWAY_TOGGLE_LABEL}
          onChange={(on) => void toggleAway(on)}
        />
      </div>
      <p className="note">{AWAY_TOGGLE_HELP}</p>

      {view.offlineBlocked && (
        <div className="card-detail-line">
          Offline only is on — remote Tailscale and Cloudflare links stay paused.
        </div>
      )}

      {view.awayFromHome && (
        <ul className="remote-tools-list" aria-label="Detected remote network tools">
          <li>
            <strong>Tailscale:</strong> {tailscaleSummary(view)}{" "}
            <button type="button" className="quiet" disabled={busy} onClick={() => refresh()}>
              Retry
            </button>
          </li>
          <li>
            <strong>Cloudflare WARP:</strong> {warpSummary(view)}
          </li>
          <li>
            <strong>Cloudflare Tunnel:</strong> {cloudflaredSummary(view)}
          </li>
        </ul>
      )}

      {view.awayFromHome && view.noToolsHint && (
        <div className="remote-no-tools" role="note">
          <p className="note">{view.noToolsHint}</p>
          <div className="card-buttons">
            {view.tailscale.state === "notInstalled" && (
              <button type="button" className="quiet" onClick={() => openLink(view.tailscaleUrl)}>
                Get Tailscale
              </button>
            )}
            <button type="button" className="quiet" onClick={() => openLink(view.cloudflareUrl)}>
              Cloudflare Zero Trust
            </button>
          </div>
        </div>
      )}

      {view.awayFromHome && (
        <details className="remote-tunnel-details">
          <summary>Cloudflare Tunnel (publish this hub only)</summary>
          <div className="remote-tunnel-body">
            <p className="note">
              Uses your own Cloudflare account behind Cloudflare Access (no shared Nyx relay, no router ports).
            </p>
            <input
              aria-label="Cloudflare Tunnel hostname"
              placeholder="https://hub.yourdomain.com"
              value={hostname}
              disabled={busy}
              onChange={(e) => setHostname(e.target.value)}
            />
            <div className="card-buttons">
              <button
                type="button"
                className="quiet"
                disabled={busy || !hostname.trim()}
                onClick={() => void saveTunnel(true)}
              >
                Use tunnel hostname
              </button>
              {view.tunnelEnabled && (
                <button
                  type="button"
                  className="quiet"
                  disabled={busy}
                  onClick={() => void saveTunnel(false)}
                >
                  Disable tunnel
                </button>
              )}
            </div>
            {view.hubIngressPreview && (
              <div className="remote-ingress-box">
                <div className="device-copy-row">
                  <span className="card-detail-line">Hub-only cloudflared ingress</span>
                  <button
                    type="button"
                    className="quiet"
                    onClick={() =>
                      void copyText(view.hubIngressPreview!).then(
                        (copied) => (copied ? ok("Copied ingress config.") : fail("Couldn't copy.")),
                      )
                    }
                  >
                    Copy
                  </button>
                </div>
                <pre className="remote-ingress-pre">{view.hubIngressPreview}</pre>
              </div>
            )}
          </div>
        </details>
      )}

      <StatusLine note={note} />
    </div>
  );
}
