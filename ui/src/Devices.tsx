import { useCallback, useEffect, useRef, useState } from "react";
import { PRODUCT_NAME } from "./brand";
import "./features/settings/Settings.css";
import "./features/fleet/Fleet.css";
import {
  approveCompanion,
  forgetAllDevices,
  forgetDevice,
  getCompanions,
  getDevices,
  getFleetService,
  getHubJoin,
  getShare,
  joinHub,
  leaveHub,
  nearbyShares,
  newCompanionCode,
  newShareCode,
  removeCompanion,
  setCompanionAllowed,
  setFleetService,
  shareCopyText,
  startCompanions,
  startShare,
  stopCompanions,
  stopShare,
  unpairSharePeer,
  type Companion,
  type Companions,
  type Devices as Shape,
  type FleetServiceView,
  type HubJoin,
  type NearbyShare,
  type PairedBrowser,
  type RememberedDevice,
  type Share,
} from "./api";
import { copyText } from "./features/clipboard/copyText";
import {
  BACKGROUND_SERVICE_HELP,
  BACKGROUND_SERVICE_LABEL,
  FleetLinksCard,
} from "./features/fleet/FleetLinksCard";
import { RemoteFleetCard } from "./features/fleet/RemoteFleetCard";
import { usePoll } from "./features/poll/usePoll";
import {
  JoinQrTools,
  JoinVerifyPanel,
  ShareQrPanel,
} from "./features/sync/QrPairSection";
import { SyncActivityLog } from "./features/sync/SyncActivityLog";
import { SyncConflictsList } from "./features/sync/SyncConflictBadge";
import { SyncSettingsPanel } from "./features/sync/SyncSettingsPanel";
import {
  startVerifiedJoin,
  syncAllFleetPeers,
  type VerifiedJoinView,
} from "./features/sync/syncApi";
import { useSyncConflicts } from "./features/sync/useSyncConflicts";
import { PageShell } from "./LayoutPrimitives";
import { Toggle } from "./Toggle";
import { PageHead, StatusLine, useNote } from "./ui";

/** How often the page re-reads the list, so a browser that just paired shows. */
export const REFRESH_MS = 15_000;

export const DEVICES_NOTE =
  "Browsers paired with Web access. Remembered phones can reconnect until you forget them. Any other browser has to pair again when the pairing code changes, web access turns off or the app quits.";
export const OFF_NOTE = "Web access is off, so no browser can use this computer.";
export const NONE_PAIRED = "No browser is paired right now.";
export const SIGNED_OUT =
  "Signed out every browser. To use this computer again, a browser pairs with the new code in Settings → Web access.";
export const DEVICE_FORGOTTEN = "Forgot that phone. It must pair again to connect.";

export const SHARE_NOTE =
  "Start sharing to pair another computer running Nyx. Paired connections persist and reconnect automatically.";
export const SHARE_OFF = "Not sharing. Start share to pair another computer.";
export const PAIR_STEP = "Open this address on the other computer and enter the code.";
export const PAIRED_NOTE = "Paired. Make a new code after another computer joins.";
export const CODE_GONE = "That code stopped working. Make a new one.";
export const JOIN_NOTE =
  "Pair with other computers to sync both ways over your local network or Tailscale when remote connections are enabled. Compatible peers can share memory, verified skills, supported settings, chats and eligible attachments. Updates can pass through available paired computers without a permanent hub. API keys and pairing secrets are not synced.";
export const JOIN_OFF = "Not paired. Type the address and code the other computer shows under Sharing.";
export const JOIN_MORE = "Type another computer's address and code to pair it too.";
export const NEARBY_EMPTY = "No nearby shares found yet. You can still type an address.";
export const OTHER_NETWORKS = "Other networks";
export const COPY_SHARE = "Copy";
export const COPY_INVITE = "Copy invite";
export const COPY_INVITE_LABEL = "Copy invite (address and code)";
export const COPIED_SHARE = "Copied";
export const LOAD_FAILED = "Couldn't load";
export const TRY_AGAIN = "Try again";
export const COPY_FAILED = "Couldn't copy.";

function TunnelRow({
  url,
  busy,
  onCopied,
  onFail,
}: {
  url: string;
  busy: boolean;
  onCopied: (message: string) => void;
  onFail: (err: unknown) => void;
}) {
  return (
    <li className="device-copy-row">
      <span>Cloudflare Tunnel: {url}</span>
      <button
        type="button"
        className="quiet"
        aria-label="Copy Cloudflare Tunnel"
        disabled={busy}
        onClick={() => void copyWithNote(url, "Copied Cloudflare Tunnel.", onCopied, onFail)}
      >
        {COPY_SHARE}
      </button>
    </li>
  );
}

function ConfirmCancel({
  busy = false,
  onConfirm,
  onCancel,
}: {
  busy?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  return (
    <>
      <button type="button" className="danger" disabled={busy} onClick={onConfirm}>
        Confirm
      </button>
      <button type="button" className="quiet" disabled={busy} onClick={onCancel}>
        Cancel
      </button>
    </>
  );
}

async function copyWithNote(
  text: string,
  copiedLabel: string,
  onOk: (message: string) => void,
  onFail: (err: unknown) => void,
) {
  if (await copyText(text)) onOk(copiedLabel);
  else onFail(COPY_FAILED);
}

/** Pairing and Fleet heartbeat status, separate from the per-peer sync status. */
export function joinLine(join: HubJoin, now: number): string {
  if (!join.joined) return JOIN_OFF;
  const to = `Paired with ${join.joined.hubName} (${join.joined.address})`;
  if (join.lastError) return `${to}. ${join.lastError}`;
  if (join.lastSentAt !== null) return `${to}. Fleet card sent ${ago(join.lastSentAt, now)}.`;
  return `${to}.`;
}

/** Devices → Join another computer: pair with a peer and show its Fleet heartbeat. */
export function JoinCard({
  scanKey = 0,
  onChanged,
  shown = true,
}: {
  scanKey?: number;
  onChanged?: () => void;
  /** False while the page is off screen: no reads or polls. */
  shown?: boolean;
}) {
  const [join, setJoin] = useState<HubJoin | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  const [address, setAddress] = useState("");
  const [code, setCode] = useState("");
  const [cfAccessId, setCfAccessId] = useState("");
  const [cfAccessSecret, setCfAccessSecret] = useState("");
  const [qrCertFp, setQrCertFp] = useState<string | null>(null);
  const [verifySession, setVerifySession] = useState<VerifiedJoinView | null>(null);
  const [nearby, setNearby] = useState<NearbyShare[]>([]);
  const [busy, setBusy] = useState(false);
  const [confirmLeave, setConfirmLeave] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  const { note, fail, clear } = useNote();
  const genRef = useRef(0);
  const mountedRef = useRef(false);
  const codeRef = useRef<HTMLInputElement>(null);

  const read = useCallback(() => {
    const gen = genRef.current;
    getHubJoin().then(
      (next) => {
        if (!mountedRef.current || gen !== genRef.current) return;
        setJoin(next);
        setLoadFailed(false);
        setNow(Date.now());
      },
      (err) => {
        if (mountedRef.current && gen === genRef.current) {
          setLoadFailed(true);
          fail(err);
        }
      },
    );
  }, [fail]);

  const scan = useCallback(() => {
    nearbyShares().then(
      (list) => {
        if (mountedRef.current) setNearby(Array.isArray(list) ? list : []);
      },
      () => {
        if (mountedRef.current) setNearby([]);
      },
    );
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!shown) return;
    read();
    scan();
  }, [read, scan, scanKey, shown]);

  usePoll(read, { intervalMs: REFRESH_MS, enabled: shown && Boolean(join?.joined) });
  usePoll(scan, { intervalMs: REFRESH_MS, enabled: shown && join !== null });

  function retry() {
    clear();
    read();
    scan();
  }

  async function step(run: () => Promise<HubJoin>) {
    const gen = ++genRef.current;
    setBusy(true);
    try {
      const next = await run();
      if (gen !== genRef.current) return;
      setJoin(next);
      setNow(Date.now());
      setCode("");
      setCfAccessId("");
      setCfAccessSecret("");
      setQrCertFp(null);
      clear();
      onChanged?.();
    } catch (err) {
      if (gen === genRef.current) fail(err);
    } finally {
      if (gen === genRef.current) setBusy(false);
    }
  }

  async function beginJoin(
    addr: string,
    pairCode: string,
    cf?: { clientId: string; clientSecret: string },
    certFp?: string | null,
  ) {
    const gen = ++genRef.current;
    setBusy(true);
    try {
      const session = await startVerifiedJoin(addr, pairCode, cf, certFp);
      if (gen !== genRef.current) return;
      if (session && session.state === "verifying") {
        setVerifySession(session);
        setCode("");
        setCfAccessId("");
        setCfAccessSecret("");
        setQrCertFp(null);
        clear();
        return;
      }
      if (session && session.state === "paired") {
        setCode("");
        read();
        onChanged?.();
        return;
      }
      const next = cf ? await joinHub(addr, pairCode, cf) : await joinHub(addr, pairCode);
      if (gen !== genRef.current) return;
      setJoin(next);
      setNow(Date.now());
      setCode("");
      setCfAccessId("");
      setCfAccessSecret("");
      clear();
      onChanged?.();
    } catch (err) {
      if (gen === genRef.current) fail(err);
    } finally {
      if (gen === genRef.current) setBusy(false);
    }
  }

  const trimmedAddress = address.trim().toLowerCase();
  const isCloudflareHttps =
    trimmedAddress.startsWith("https://") &&
    !/^https:\/\/(\[[^\]]+\]|\d{1,3}(?:\.\d{1,3}){3})(?::\d+)?(?:\/|$)/.test(trimmedAddress) &&
    !/^https:\/\/[^/:]+\.ts\.net(?::\d+)?(?:\/|$)/.test(trimmedAddress);

  return (
    <div className="card device" aria-label="Join">
      <div className="fleet-card-head">
        <div className="card-title">Add device</div>
        {join?.hostGpu && (
          <span
            className="fleet-pill fleet-pill--live fleet-pill--gpu"
            title={`Using ${join.hostGpu.hubName} (${join.hostGpu.tier} · ${join.hostGpu.model})`}
          >
            Using Host GPU
          </span>
        )}
      </div>
      <div className="card-status">
        {join === null ? (loadFailed ? LOAD_FAILED : "Checking…") : joinLine(join, now)}
      </div>
      {verifySession && (
        <JoinVerifyPanel
          session={verifySession}
          onUpdated={setVerifySession}
          onDone={() => {
            setVerifySession(null);
            read();
            onChanged?.();
          }}
        />
      )}
      {join !== null ? (
        <form
          className="devices-join-form"
          onSubmit={(e) => {
            e.preventDefault();
            if (!busy && address.trim() && code.trim()) {
              const cf =
                isCloudflareHttps && cfAccessId.trim() && cfAccessSecret.trim()
                  ? { clientId: cfAccessId.trim(), clientSecret: cfAccessSecret.trim() }
                  : undefined;
              void beginJoin(address, code, cf, qrCertFp);
            }
          }}
        >
          {join.joined && <p className="note">{JOIN_MORE}</p>}
          <JoinQrTools
            disabled={busy}
            onDecoded={(addr, decodedCode, certFp) => {
              setAddress(addr);
              setCode(decodedCode);
              setQrCertFp(certFp ?? null);
              codeRef.current?.focus();
            }}
            onError={(msg) => fail(msg)}
          />
          {nearby.length > 0 ? (
            <ul className="nearby-shares" aria-label="Nearby shares">
              {nearby.map((share) => (
                <li key={share.address}>
                  <button
                    type="button"
                    className="quiet nearby-share"
                    disabled={busy}
                    onClick={() => {
                      setAddress(share.address);
                      codeRef.current?.focus();
                    }}
                  >
                    <span className="nearby-share-head">
                      {share.name}
                      {share.transport === "tailscale" && <span className="fleet-pill">Tailscale</span>}
                    </span>
                    <span className="nearby-share-address">{share.address}</span>
                  </button>
                </li>
              ))}
            </ul>
          ) : (
            <p className="empty nearby-empty">{NEARBY_EMPTY}</p>
          )}
          <div className="devices-join-fields">
            <input
              aria-label="Other computer's address"
              placeholder="https://192.168.1.20:18766"
              value={address}
              onChange={(e) => setAddress(e.target.value)}
            />
            <input
              ref={codeRef}
              aria-label="Other computer's code"
              placeholder="Code"
              autoComplete="off"
              value={code}
              onChange={(e) => setCode(e.target.value)}
            />
          </div>
          {isCloudflareHttps && (
            <>
              <input
                aria-label="Cloudflare Access Client ID"
                placeholder="Cloudflare Access Client ID (optional)"
                autoComplete="off"
                value={cfAccessId}
                onChange={(e) => setCfAccessId(e.target.value)}
              />
              <input
                type="password"
                aria-label="Cloudflare Access Client Secret"
                placeholder="Cloudflare Access Client Secret (optional)"
                autoComplete="off"
                value={cfAccessSecret}
                onChange={(e) => setCfAccessSecret(e.target.value)}
              />
            </>
          )}
          <StatusLine note={note} />
          <div className="card-buttons">
            <button type="submit" className="primary" disabled={busy || !address.trim() || !code.trim()}>
              {busy ? "Joining…" : join.joined ? "Pair" : "Join"}
            </button>
            {join.joined && (
              <>
                {confirmLeave ? (
                  <ConfirmCancel
                    busy={busy}
                    onConfirm={() => {
                      setConfirmLeave(false);
                      void step(leaveHub);
                    }}
                    onCancel={() => setConfirmLeave(false)}
                  />
                ) : (
                  <button type="button" className="quiet" disabled={busy} onClick={() => setConfirmLeave(true)}>
                    Leave
                  </button>
                )}
              </>
            )}
          </div>
        </form>
      ) : (
        <>
          <StatusLine note={note} />
          <div className="card-buttons">
            {loadFailed ? (
              <button type="button" onClick={retry}>
                {TRY_AGAIN}
              </button>
            ) : (
              <button type="button" disabled>
                Join
              </button>
            )}
          </div>
        </>
      )}
    </div>
  );
}

export const COMPANIONS_NOTE =
  "A companion is another computer that lends this app what it has: its screen, camera, voice, a panel to show things on, and its own MCP servers and skills. It lends only what you allow here, and each use asks first like any other tool.";
export const COMPANIONS_OFF = "Off. Start companions to pair another computer.";
export const COMPANION_STEP = `On the other computer, which needs ${PRODUCT_NAME} installed, run:`;
export const COMPANION_REFRESH_MS = 5_000;

/** What each offer is called on the page. */
export const OFFER_LABELS: Record<string, string> = {
  camera: "Camera",
  screen: "Screen",
  location: "Location",
  sms: "Text messages",
  talk: "Voice",
  wake: "Wake",
  canvas: "Panels",
  mcp: "Its MCP servers",
  skills: "Its skills",
};

const PLATFORMS: Record<string, string> = {
  android: "Android",
  linux: "Linux",
  macos: "macOS",
  windows: "Windows",
};

/**
 * How to start the companion command on each system a release installs on.
 * `nyx-agent node` hands over to the bundled hub. The Windows app has no
 * console, so there the command starts the hub in the same folder directly.
 */
const NODE_COMMANDS = {
  linux: {
    label: "Linux",
    program: "nyx-agent",
    hint: "If that computer runs a downloaded AppImage, use the AppImage's path in place of nyx-agent.",
  },
  windows: {
    label: "Windows",
    program: `& "$env:LOCALAPPDATA\\${PRODUCT_NAME}\\nyx-hub.exe"`,
    hint: `Run it in PowerShell. If ${PRODUCT_NAME} is installed somewhere else, use that folder.`,
  },
  macos: {
    label: "macOS",
    program: `"/Applications/${PRODUCT_NAME}.app/Contents/MacOS/nyx-agent"`,
    hint: "If you installed with the install script, the app is in ~/Applications.",
  },
};
type NodeSystem = keyof typeof NODE_COMMANDS;
const NODE_SYSTEMS = Object.keys(NODE_COMMANDS) as NodeSystem[];

function isNodeSystem(os: string): os is NodeSystem {
  return (NODE_SYSTEMS as string[]).includes(os);
}

/** The other computer most likely runs what this one does. */
function hostSystem(): NodeSystem {
  const agent = navigator.userAgent;
  if (/Windows/i.test(agent)) return "windows";
  if (/Mac OS|Macintosh/i.test(agent)) return "macos";
  return "linux";
}

/** What to type on a companion that offers nothing, with offers it can lend. */
function noOffers(platform: string): string {
  const program = isNodeSystem(platform) ? NODE_COMMANDS[platform].program : "nyx-hub";
  const offers = platform === "android" ? "camera,location" : "screen,skills";
  return `It offers nothing yet. On the companion, run ${program} node offer ${offers} (or what it should lend).`;
}

/** What the person types on the companion to pair it. */
export function pairCommand(view: Companions, system: NodeSystem = "linux"): string {
  return `${NODE_COMMANDS[system].program} node pair ${view.address || "<this computer's address>"} ${view.code}`;
}

/** "Android · Online · Paired 5 min ago". */
export function companionLine(c: Companion, now: number): string {
  const state = !c.approved ? "Waiting for your yes" : c.online ? "Online" : "Offline";
  return `${PLATFORMS[c.platform] ?? "Other device"} · ${state} · Paired ${ago(c.pairedAt, now)}`;
}

function sameSet(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((x) => b.includes(x));
}

/** One companion: what it offers, what you allow, and Remove. */
export function CompanionRow({
  companion,
  now,
  busy,
  onSave,
  onRemove,
}: {
  companion: Companion;
  now: number;
  busy: boolean;
  onSave: (allowed: string[]) => void;
  onRemove: () => void;
}) {
  const saved = companion.approved ? companion.allowed : [];
  const savedKey = saved.join(",");
  const [picked, setPicked] = useState<string[]>(saved);
  const [confirmRemove, setConfirmRemove] = useState(false);
  // A save, or a change made elsewhere, resets the boxes to what is allowed now.
  const [shown, setShown] = useState(savedKey);
  if (shown !== savedKey) {
    setShown(savedKey);
    setPicked(saved);
  }

  function toggle(offer: string) {
    setPicked((now) => (now.includes(offer) ? now.filter((o) => o !== offer) : [...now, offer]));
  }

  return (
    <li className="card device" aria-label={companion.name}>
      <div className="card-title">{companion.name}</div>
      <div className="card-status">{companionLine(companion, now)}</div>
      {companion.offers.length === 0 ? (
        <div className="card-detail-line">{noOffers(companion.platform)}</div>
      ) : (
        <fieldset className="companion-offers">
          <legend>It may lend</legend>
          {companion.offers.map((offer) => (
            <label key={offer}>
              <input
                type="checkbox"
                checked={picked.includes(offer)}
                disabled={busy}
                onChange={() => toggle(offer)}
              />
              {OFFER_LABELS[offer] ?? offer}
            </label>
          ))}
        </fieldset>
      )}
      <div className="card-buttons">
        {companion.approved ? (
          <button
            type="button"
            className={sameSet(picked, saved) ? "quiet" : "primary"}
            disabled={busy || sameSet(picked, saved)}
            onClick={() => onSave(picked)}
          >
            Save
          </button>
        ) : (
          <button type="button" className="primary" disabled={busy} onClick={() => onSave(picked)}>
            Allow
          </button>
        )}
        {confirmRemove ? (
          <ConfirmCancel
            busy={busy}
            onConfirm={() => {
              setConfirmRemove(false);
              onRemove();
            }}
            onCancel={() => setConfirmRemove(false)}
          />
        ) : (
          <button type="button" className="danger" disabled={busy} onClick={() => setConfirmRemove(true)}>
            Remove
          </button>
        )}
      </div>
    </li>
  );
}

/** Devices → Companions: start the host, pair with a code, allow and remove. */
export function CompanionsCard({ shown = true }: { shown?: boolean }) {
  const [view, setView] = useState<Companions | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  const [system, setSystem] = useState<NodeSystem>(hostSystem);
  const { note, ok, fail, clear } = useNote();
  const genRef = useRef(0);
  const mountedRef = useRef(false);

  const read = useCallback(() => {
    const gen = genRef.current;
    getCompanions().then(
      (next) => {
        if (!mountedRef.current || gen !== genRef.current) return;
        setView(next);
        setLoadFailed(false);
        setNow(Date.now());
      },
      (err) => {
        if (mountedRef.current && gen === genRef.current) {
          setLoadFailed(true);
          fail(err);
        }
      },
    );
  }, [fail]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (shown) read();
  }, [read, shown]);

  usePoll(read, { intervalMs: COMPANION_REFRESH_MS, enabled: shown && Boolean(view?.on) });

  async function step(run: () => Promise<Companions>) {
    const gen = ++genRef.current;
    setBusy(true);
    try {
      const next = await run();
      if (gen !== genRef.current) return;
      setView(next);
      setNow(Date.now());
      clear();
    } catch (err) {
      if (gen === genRef.current) fail(err);
    } finally {
      if (gen === genRef.current) setBusy(false);
    }
  }

  return (
    <>
      <div className="card device" aria-label="Companions">
        <div className="card-title">Companions</div>
        <div className="card-status">
          {view === null
            ? loadFailed
              ? LOAD_FAILED
              : "Checking…"
            : view.on
              ? `On, port ${view.port}`
              : COMPANIONS_OFF}
        </div>
        {view?.on && view.code && (
          <>
            <div className="device-copy-row">
              <p className="device-code" aria-label="Companion pairing code">
                {view.code}
              </p>
              <button
                type="button"
                className="quiet"
                aria-label="Copy companion pairing code"
                disabled={busy}
                onClick={() => void copyWithNote(view.code, "Copied pairing code.", ok, fail)}
              >
                {COPY_SHARE}
              </button>
            </div>
            <div className="card-detail-line">{COMPANION_STEP}</div>
            <div className="card-buttons" role="group" aria-label="The other computer's system">
              {NODE_SYSTEMS.map((os) => (
                <button
                  key={os}
                  type="button"
                  className={system === os ? "primary" : "quiet"}
                  aria-pressed={system === os}
                  onClick={() => setSystem(os)}
                >
                  {NODE_COMMANDS[os].label}
                </button>
              ))}
            </div>
            <div className="device-copy-row">
              <code className="card-detail-line">{pairCommand(view, system)}</code>
              <button
                type="button"
                className="quiet"
                aria-label="Copy pairing command"
                disabled={busy}
                onClick={() => void copyWithNote(pairCommand(view, system), "Copied pairing command.", ok, fail)}
              >
                {COPY_SHARE}
              </button>
            </div>
            <div className="card-status">{NODE_COMMANDS[system].hint}</div>
          </>
        )}
        <StatusLine note={note} />
        <div className="card-buttons">
          {view?.on ? (
            <>
              <button type="button" className="quiet" disabled={busy} onClick={() => void step(newCompanionCode)}>
                New code
              </button>
              <button type="button" className="quiet" disabled={busy} onClick={() => void step(stopCompanions)}>
                Stop companions
              </button>
            </>
          ) : view === null && loadFailed ? (
            <button
              type="button"
              onClick={() => {
                clear();
                read();
              }}
            >
              {TRY_AGAIN}
            </button>
          ) : (
            <button type="button" className="primary" disabled={busy || view === null} onClick={() => void step(startCompanions)}>
              Start companions
            </button>
          )}
        </div>
      </div>
      {view && Array.isArray(view.companions) && view.companions.length > 0 && (
        <ul className="rows" aria-label="Paired companions">
          {view.companions.map((c) => (
            <CompanionRow
              key={c.id}
              companion={c}
              now={now}
              busy={busy}
              onSave={(allowed) =>
                void step(() => (c.approved ? setCompanionAllowed(c.id, allowed) : approveCompanion(c.id, allowed)))
              }
              onRemove={() => void step(() => removeCompanion(c.id))}
            />
          ))}
        </ul>
      )}
    </>
  );
}

export const RUN_NOTE =
  "Opens a chat with this task, so it runs on this PC with the same approvals as anything else you ask.";

/** "just now", "5 min ago", "2 h ago", "3 days ago". */
export function ago(at: number, now: number): string {
  const minutes = Math.floor(Math.max(0, now - at) / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} h ago`;
  const days = Math.floor(hours / 24);
  return `${days} ${days === 1 ? "day" : "days"} ago`;
}

export function browserLine(browser: PairedBrowser, now: number): string {
  const chats = `${browser.chats} ${browser.chats === 1 ? "chat" : "chats"}`;
  return `Paired ${ago(browser.firstSeen, now)} · Last used ${ago(browser.lastCall, now)} · ${chats}`;
}

/** This computer, Web access, and the browsers paired with it right now. */
export function Devices({
  onOpenWebAccess,
  onRun,
  shown = true,
}: {
  onOpenWebAccess?: () => void;
  onRun?: (text: string) => void;
  /** False while the page is off screen: no reads or polls on any card. */
  shown?: boolean;
}) {
  const [share, setShare] = useState<Share | null>(null);
  const [service, setService] = useState<FleetServiceView | null>(null);
  const [serviceBusy, setServiceBusy] = useState(false);
  const [syncAllBusy, setSyncAllBusy] = useState(false);
  const [task, setTask] = useState("");
  const [scanKey, setScanKey] = useState(0);
  const [linksKey, setLinksKey] = useState(0);
  const [activityKey, setActivityKey] = useState(0);
  const [devices, setDevices] = useState<Shape | null>(null);
  const { note, ok, fail, clear } = useNote();
  const {
    conflicts: syncConflicts,
    error: syncConflictsError,
    refresh: refreshSyncConflicts,
    resolve: resolveSyncConflict,
  } = useSyncConflicts(shown);
  const [devicesError, setDevicesError] = useState(false);
  const [shareError, setShareError] = useState(false);
  const [retrying, setRetrying] = useState(false);
  const [shareBusy, setShareBusy] = useState(false);
  const [browserAction, setBrowserAction] = useState<"signOut" | "forget" | null>(null);
  const [confirmSignOut, setConfirmSignOut] = useState(false);
  const [confirmPeer, setConfirmPeer] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const devicesGenRef = useRef(0);
  const shareGenRef = useRef(0);
  const shareMutRef = useRef(0);
  const shareInFlightRef = useRef(false);
  const mountedRef = useRef(false);

  const readDevices = useCallback(() => {
    const gen = devicesGenRef.current;
    getDevices().then(
      (next) => {
        if (!mountedRef.current || gen !== devicesGenRef.current) return;
        setDevices(next);
        setDevicesError(false);
        setNow(Date.now());
      },
      (err) => {
        if (mountedRef.current && gen === devicesGenRef.current) {
          setDevicesError(true);
          fail(err);
        }
      },
    );
  }, [fail]);

  const readShare = useCallback(() => {
    const gen = shareGenRef.current;
    getShare().then(
      (next) => {
        if (!mountedRef.current || gen !== shareGenRef.current) return;
        setShare(next);
        setShareError(false);
        setNow(Date.now());
      },
      (err) => {
        if (mountedRef.current && gen === shareGenRef.current) {
          setShareError(true);
          fail(err);
        }
      },
    );
  }, [fail]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!shown) return;
    readDevices();
    readShare();
    getFleetService().then(
      (next) => {
        if (mountedRef.current) setService(next);
      },
      () => {
        if (mountedRef.current) setService(null);
      },
    );
  }, [readDevices, readShare, shown]);

  async function handleSyncAll() {
    if (syncAllBusy) return;
    setSyncAllBusy(true);
    try {
      await syncAllFleetPeers();
      clear();
      setLinksKey((k) => k + 1);
      setActivityKey((k) => k + 1);
    } catch (err) {
      fail(err);
    } finally {
      if (mountedRef.current) setSyncAllBusy(false);
    }
  }

  async function toggleBackgroundService(on: boolean) {
    if (serviceBusy) return;
    setServiceBusy(true);
    try {
      const next = await setFleetService(on);
      if (mountedRef.current) setService(next);
      clear();
    } catch (err) {
      fail(err);
    } finally {
      if (mountedRef.current) setServiceBusy(false);
    }
  }

  usePoll(readDevices, { intervalMs: REFRESH_MS, enabled: shown && Boolean(devices?.on) });
  usePoll(readShare, { intervalMs: REFRESH_MS, enabled: shown && Boolean(share?.on) });

  async function retryLoad() {
    setRetrying(true);
    clear();
    const dGen = ++devicesGenRef.current;
    const sGen = ++shareGenRef.current;
    try {
      const [dRes, sRes] = await Promise.allSettled([getDevices(), getShare()]);
      let firstErr: unknown = null;
      if (dGen === devicesGenRef.current) {
        if (dRes.status === "fulfilled") {
          setDevices(dRes.value);
          setDevicesError(false);
          setNow(Date.now());
        } else {
          setDevicesError(true);
          firstErr = dRes.reason;
        }
      }
      if (sGen === shareGenRef.current) {
        if (sRes.status === "fulfilled") {
          setShare(sRes.value);
          setShareError(false);
          setNow(Date.now());
        } else {
          setShareError(true);
          firstErr ??= sRes.reason;
        }
      }
      if (firstErr !== null) fail(firstErr);
    } finally {
      setRetrying(false);
    }
  }

  async function shareStep(step: () => Promise<Share>) {
    ++shareGenRef.current;
    const mut = ++shareMutRef.current;
    shareInFlightRef.current = true;
    setShareBusy(true);
    try {
      const next = await step();
      if (mountedRef.current && mut === shareMutRef.current) setShare(next);
    } catch (err) {
      if (mountedRef.current && mut === shareMutRef.current) fail(err);
    } finally {
      if (mountedRef.current && mut === shareMutRef.current) {
        shareInFlightRef.current = false;
        setShareBusy(false);
      }
    }
  }

  function runHere() {
    const text = task.trim();
    if (!text || !onRun) return;
    setTask("");
    onRun(text);
  }

  async function signOutAll() {
    const gen = ++devicesGenRef.current;
    setBrowserAction("signOut");
    try {
      const next = await forgetAllDevices();
      if (!mountedRef.current || gen !== devicesGenRef.current) return;
      setDevices(next);
      setNow(Date.now());
      ok(SIGNED_OUT);
    } catch (err) {
      if (mountedRef.current && gen === devicesGenRef.current) fail(err);
    } finally {
      if (mountedRef.current && gen === devicesGenRef.current) setBrowserAction(null);
    }
  }

  async function forgetOne(phone: RememberedDevice) {
    const gen = ++devicesGenRef.current;
    setBrowserAction("forget");
    try {
      const next = await forgetDevice(phone.id);
      if (!mountedRef.current || gen !== devicesGenRef.current) return;
      setDevices(next);
      ok(DEVICE_FORGOTTEN);
    } catch (err) {
      if (mountedRef.current && gen === devicesGenRef.current) fail(err);
    } finally {
      if (mountedRef.current && gen === devicesGenRef.current) setBrowserAction(null);
    }
  }

  return (
    <PageShell className="devices" aria-label="Devices">
      <div className="devices-page-header">
        <PageHead title="Devices" />
        <button
          type="button"
          className="primary"
          disabled={syncAllBusy}
          onClick={() => void handleSyncAll()}
        >
          {syncAllBusy ? "Syncing…" : "Sync all now"}
        </button>
      </div>
      <StatusLine note={note} />
      {(devicesError || shareError) && (devices === null || share === null) && (
        <div className="card-buttons">
          <button type="button" disabled={retrying} onClick={() => void retryLoad()}>
            {retrying ? "Retrying…" : "Try again"}
          </button>
        </div>
      )}
      <SyncConflictsList
        conflicts={syncConflicts}
        refreshError={syncConflictsError}
        onRetryRefresh={refreshSyncConflicts}
        onResolve={resolveSyncConflict}
      />
      <div className="devices-overview">
        <div className="card device" aria-label="This computer">
          <div className="card-title">{devices?.computer ?? "This computer"}</div>
          <div className="card-status">This computer</div>
          {devices?.on && devices.lan && <div className="card-detail-line">{devices.lan}</div>}
        </div>
        <div className="card device" aria-label="Web access">
          <div className="card-title">Web access</div>
          <div className="card-status">
            {devices === null ? (devicesError ? "Couldn't load" : "Checking…") : devices.on ? "On" : "Off"}
          </div>
          {onOpenWebAccess && (
            <div className="card-buttons">
              <button type="button" className="quiet" onClick={onOpenWebAccess}>
                Open Web access settings
              </button>
            </div>
          )}
        </div>
      </div>
      <section className="devices-section" aria-label="Share with another computer">
        <div className="devices-section-head">
          <h2>Share with another computer</h2>
          {share && (
            <span className="fleet-section-meta">
              {share.on ? `${share.peers.length} paired` : "Off"}
            </span>
          )}
        </div>
        <p className="note">{SHARE_NOTE}</p>
        <div className="card device" aria-label="Share">
          <div className="fleet-card-head">
            <div className="card-title">Sharing</div>
            {share && (
              <span className={`fleet-pill${share.on ? " fleet-pill--live" : ""}`}>
                <span className="fleet-dot" aria-hidden="true" />
                {share.on ? "Active" : "Off"}
              </span>
            )}
          </div>
          <div className="card-status">
            {share === null
              ? shareError
                ? "Couldn't load"
                : "Checking…"
              : share.on
                ? `On, port ${share.port}`
                : SHARE_OFF}
          </div>
          {share?.on && share.code && (
            <>
              <p className="note">{PAIR_STEP}</p>
              <ShareQrPanel
                shareOn={share.on}
                shareCode={share.code}
                shown={shown}
                onPaired={() => {
                  readShare();
                  setLinksKey((k) => k + 1);
                  setActivityKey((k) => k + 1);
                }}
              />
              <div className="share-join" aria-label="Join details">
                <div className="device-copy-row">
                  <p className="share-address" aria-label="Join address">
                    {share.address}
                  </p>
                  {share.address && (
                    <button
                      type="button"
                      className="quiet"
                      aria-label="Copy address"
                      disabled={shareBusy}
                      onClick={() => void copyWithNote(share.address, "Copied address.", ok, fail)}
                    >
                      {COPY_SHARE}
                    </button>
                  )}
                </div>
                <div className="device-copy-row">
                  <p className="device-code" aria-label="Pairing code">
                    {share.code}
                  </p>
                  <button
                    type="button"
                    className="quiet"
                    aria-label="Copy pairing code"
                    disabled={shareBusy}
                    onClick={() => void copyWithNote(share.code, "Copied pairing code.", ok, fail)}
                  >
                    {COPY_SHARE}
                  </button>
                </div>
              </div>
              {(share.otherNetworks.length > 0 || share.tunnelUrl) && (
                <div className="other-networks" aria-label={OTHER_NETWORKS}>
                  <div className="card-detail-line">{OTHER_NETWORKS}</div>
                  <ul>
                    {share.otherNetworks.map((net) => (
                      <li key={net.address} className="device-copy-row">
                        <span>
                          {net.label}: {net.address}
                        </span>
                        <button
                          type="button"
                          className="quiet"
                          aria-label={`Copy ${net.label}`}
                          disabled={shareBusy}
                          onClick={() => void copyWithNote(net.address, `Copied ${net.label}.`, ok, fail)}
                        >
                          {COPY_SHARE}
                        </button>
                      </li>
                    ))}
                    {share.tunnelUrl ? (
                      <TunnelRow
                        url={share.tunnelUrl}
                        busy={shareBusy}
                        onCopied={ok}
                        onFail={fail}
                      />
                    ) : null}
                  </ul>
                </div>
              )}
            </>
          )}
          {share?.on && !share.code && (
            <>
              <div className="card-detail-line">{share.pairedSinceCode ? PAIRED_NOTE : CODE_GONE}</div>
              <ShareQrPanel
                shareOn={share.on}
                shareCode=""
                shown={shown}
                onPaired={() => {
                  readShare();
                  setLinksKey((k) => k + 1);
                  setActivityKey((k) => k + 1);
                }}
              />
            </>
          )}
          <div className="card-buttons">
            {share?.on ? (
              <>
                {share.code && share.address && (
                  <button
                    type="button"
                    className="quiet"
                    aria-label={COPY_INVITE_LABEL}
                    disabled={shareBusy}
                    onClick={() =>
                      void copyWithNote(shareCopyText(share.address, share.code), COPIED_SHARE, ok, fail)
                    }
                  >
                    {COPY_INVITE}
                  </button>
                )}
                <button type="button" className="quiet" disabled={shareBusy} onClick={() => void shareStep(newShareCode)}>
                  New code
                </button>
                <button type="button" className="quiet" disabled={shareBusy} onClick={() => void shareStep(stopShare)}>
                  Stop share
                </button>
              </>
            ) : (
              <button type="button" className="primary" disabled={shareBusy || share === null} onClick={() => void shareStep(startShare)}>
                Start share
              </button>
            )}
          </div>
        </div>
        {share && share.peers.length > 0 && (
          <ul className="rows" aria-label="Paired computers">
            {share.peers.map((peer) => (
              <li key={peer.id} className="card device">
                <div className="fleet-card-head">
                  <div className="card-title">{peer.name}</div>
                  <span
                    className={peer.online ? "fleet-pill fleet-pill--live" : "fleet-pill"}
                    aria-label={peer.online ? `${peer.name} connected` : `${peer.name} offline`}
                  >
                    <span className="fleet-dot" aria-hidden="true" />
                    {peer.online ? "Online" : "Offline"}
                  </span>
                </div>
                <div className="card-status">
                  {peer.lastSeen > 0 ? `Last used ${ago(peer.lastSeen, now)}` : "Paired, not used yet"}
                </div>
                <div className="card-buttons">
                  {confirmPeer === peer.id ? (
                    <ConfirmCancel
                      busy={shareBusy}
                      onConfirm={() => {
                        setConfirmPeer(null);
                        void shareStep(() => unpairSharePeer(peer.id));
                      }}
                      onCancel={() => setConfirmPeer(null)}
                    />
                  ) : (
                    <button
                      type="button"
                      className="quiet"
                      disabled={shareBusy}
                      onClick={() => setConfirmPeer(peer.id)}
                    >
                      Unpair
                    </button>
                  )}
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>
      <section className="devices-section" aria-label="Join another computer">
        <div className="devices-section-head">
          <h2>Join another computer</h2>
        </div>
        <p className="note">{JOIN_NOTE}</p>
        <RemoteFleetCard
          onChanged={() => {
            setScanKey((k) => k + 1);
            const gen = shareGenRef.current;
            void getShare().then(
              (next) => {
                if (
                  mountedRef.current &&
                  gen === shareGenRef.current &&
                  !shareInFlightRef.current
                ) {
                  setShare(next);
                }
              },
              () => {},
            );
          }}
        />
        <JoinCard
          scanKey={scanKey}
          shown={shown}
          onChanged={() => {
            setLinksKey((k) => k + 1);
            setActivityKey((k) => k + 1);
          }}
        />
        <FleetLinksCard
          refreshKey={scanKey + linksKey}
          shown={shown}
          showSettingsCards={false}
          onGlobalError={fail}
          onLinksChanged={() => setActivityKey((k) => k + 1)}
          onUnpaired={() => setScanKey((k) => k + 1)}
        />
      </section>
      <section className="devices-section" aria-label="What syncs">
        <div className="devices-section-head">
          <h2>What syncs</h2>
        </div>
        <SyncSettingsPanel
          shown={shown}
          onChanged={() => {
            setLinksKey((k) => k + 1);
            setActivityKey((k) => k + 1);
          }}
          onGlobalError={fail}
        />
      </section>
      <section className="devices-section" aria-label="Activity log">
        <div className="devices-section-head">
          <h2>Activity log</h2>
        </div>
        <SyncActivityLog
          shown={shown}
          refreshKey={activityKey}
          peers={(share?.peers ?? []).map((p) => ({ peerId: p.id, displayName: p.name }))}
          onGlobalError={fail}
        />
      </section>
      <details className="devices-more" aria-label="Background service details">
        <summary>Background service details</summary>
        <div className="devices-more-body">
          {service && (
            <div className="card device" aria-label="Fleet background service">
              <Toggle
                checked={service.serviceInstalled}
                disabled={serviceBusy}
                onChange={(on) => void toggleBackgroundService(on)}
              >
                {BACKGROUND_SERVICE_LABEL}
              </Toggle>
              <p className="note">{BACKGROUND_SERVICE_HELP}</p>
            </div>
          )}
          <section className="devices-section" aria-label="Paired browsers section">
            <div className="devices-section-head">
              <h2>Paired browsers</h2>
              {devices && (
                <span className="fleet-section-meta">
                  {devices.browsers.length + (devices.remembered?.length ?? 0)} active
                </span>
              )}
            </div>
            <p className="note">{DEVICES_NOTE}</p>
            {devices && !devices.on && (devices.remembered?.length ?? 0) === 0 && (
              <p className="empty">{OFF_NOTE}</p>
            )}
            {devices?.on && devices.browsers.length === 0 && (devices.remembered?.length ?? 0) === 0 && (
              <p className="empty">{NONE_PAIRED}</p>
            )}
            {(devices?.remembered?.length ?? 0) > 0 && (
              <ul className="rows" aria-label="Remembered phones">
                {devices!.remembered!.map((phone) => (
                  <li key={phone.id} className="card device">
                    <div className="device-remembered-row">
                      <div>
                        <div className="card-title">{phone.name}</div>
                        <div className="card-status">
                          Remembered · Paired {ago(phone.pairedAt, now)} · Last used{" "}
                          {ago(phone.lastUsed, now)}
                        </div>
                      </div>
                      <button
                        type="button"
                        className="quiet"
                        disabled={browserAction !== null}
                        onClick={() => void forgetOne(phone)}
                      >
                        Forget
                      </button>
                    </div>
                  </li>
                ))}
              </ul>
            )}
            {devices?.on && devices.browsers.length > 0 && (
              <ul className="rows" aria-label="Paired browsers">
                {devices.browsers.map((browser, i) => (
                  <li key={`${browser.name}-${browser.firstSeen}-${i}`} className="card device">
                    <div className="card-title">{browser.name}</div>
                    <div className="card-status">{browserLine(browser, now)}</div>
                  </li>
                ))}
              </ul>
            )}
            <div className="card-buttons">
              {confirmSignOut ? (
                <ConfirmCancel
                  busy={browserAction !== null}
                  onConfirm={() => {
                    setConfirmSignOut(false);
                    void signOutAll();
                  }}
                  onCancel={() => setConfirmSignOut(false)}
                />
              ) : (
                <button
                  type="button"
                  className="danger"
                  disabled={browserAction !== null || (!devices?.on && (devices?.remembered?.length ?? 0) === 0)}
                  onClick={() => setConfirmSignOut(true)}
                >
                  {browserAction === "signOut" ? "Signing out…" : "Sign out all browsers"}
                </button>
              )}
            </div>
          </section>
          <section className="devices-section" aria-label="Companions section">
            <h2>Companions</h2>
            <p className="note">{COMPANIONS_NOTE}</p>
            <CompanionsCard shown={shown} />
          </section>
          <section className="devices-section" aria-label="Run a task on this PC">
            <h2>Run a task on this PC</h2>
            <p className="note">{RUN_NOTE}</p>
            <textarea
              aria-label="Task for this PC"
              rows={3}
              placeholder="What should this computer do?"
              value={task}
              onChange={(e) => setTask(e.target.value)}
            />
            <div className="card-buttons">
              <button type="button" className="primary" disabled={!task.trim() || !onRun} onClick={runHere}>
                Run it here
              </button>
            </div>
          </section>
        </div>
      </details>
    </PageShell>
  );
}
