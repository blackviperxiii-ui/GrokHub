import { errorText } from "./errorText";
import { useEffect, useRef, useState } from "react";
import { getWebAccess, setLanListeners, setWebAccess, type WebAccess as Shape, type WebAccessTarget } from "./api";
import { PRODUCT_NAME } from "./brand";
import { usePoll } from "./features/poll/usePoll";
import { useRovingTabs } from "./features/roving-tabs/useRovingTabs";

export const PREVIEW_TIP =
  "A preview: it works over HTTPS with a certificate made on this computer, and has no sign-in beyond the pairing code.";

export const WEB_NOTE =
  `A browser on your network can use ${PRODUCT_NAME} here once it has the pairing code. Chats from the web can't control the desktop, and settings and the API key stay here. A paired browser can approve file changes and commands on this computer, so pair only browsers you trust.`;
export const CERT_NOTE =
  `The browser warns that the connection isn't private the first time, because ${PRODUCT_NAME} made the certificate itself. Check that the security code in the browser matches this one, then continue:`;
export const WEB_OFF_NOTE =
  `Web access stops when you turn it off or quit ${PRODUCT_NAME}. After 30 minutes with no browser using it, the code changes and browsers pair again. Opening a link or QR code above remembers that browser, so it reconnects without pairing until you forget it on the Devices page.`;
export const LAN_NOTE =
  "Localhost only by default so no firewall prompt appears on fresh install. Turn this on when you want phones or fleet computers on your local network to connect.";
/** How often Settings re-reads the code, so a renewed one shows here. */
export const REFRESH_MS = 30_000;

function resolveTargets(web: Shape): WebAccessTarget[] {
  if (web.targets && web.targets.length > 0) return web.targets;
  if (web.qrSvg && web.links.length > 0) {
    return [{ label: "LAN", url: web.links[0], qrSvg: web.qrSvg }];
  }
  return [];
}

/** Settings → Web access: serve the web app on this computer's network. */
export function WebAccess() {
  const { onKeyDown: onTargetTabsKeyDown } = useRovingTabs({ orientation: "horizontal" });
  const [web, setWeb] = useState<Shape | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [selectedLabel, setSelectedLabel] = useState<string>("LAN");
  const busyRef = useRef(false);
  const seqRef = useRef(0);

  useEffect(() => {
    const seq = ++seqRef.current;
    getWebAccess().then(
      (next) => {
        if (seq === seqRef.current) setWeb(next);
      },
      (err) => {
        if (seq === seqRef.current) setNote(errorText(err));
      },
    );
  }, []);

  usePoll(
    () => {
      if (busyRef.current) return;
      const seq = seqRef.current;
      getWebAccess().then(
        (next) => {
          if (!busyRef.current && seq === seqRef.current) setWeb(next);
        },
        () => {},
      );
    },
    { intervalMs: REFRESH_MS, enabled: Boolean(web?.on) },
  );

  async function turn(on: boolean) {
    if (busyRef.current) return;
    busyRef.current = true;
    const seq = ++seqRef.current;
    setNote(null);
    try {
      const next = await setWebAccess(on);
      if (seq === seqRef.current) setWeb(next);
    } catch (err) {
      if (seq === seqRef.current) setNote(errorText(err));
    } finally {
      busyRef.current = false;
    }
  }

  async function toggleLan(allow: boolean) {
    if (busyRef.current) return;
    busyRef.current = true;
    const seq = ++seqRef.current;
    setNote(null);
    let stopped = false;
    let nextLan = web?.lanAllowed ?? false;
    try {
      nextLan = await setLanListeners(allow);
      if (allow && web?.on) {
        const off = await setWebAccess(false);
        stopped = true;
        if (seq === seqRef.current) setWeb({ ...off, lanAllowed: nextLan });
        const restarted = await setWebAccess(true);
        if (seq === seqRef.current) setWeb(restarted);
      } else {
        const refreshed = await getWebAccess();
        if (seq === seqRef.current) setWeb({ ...refreshed, lanAllowed: nextLan });
      }
    } catch (err) {
      if (stopped && seq === seqRef.current) {
        setWeb((cur) => (cur ? { ...cur, on: false, lanAllowed: nextLan } : cur));
      }
      if (seq === seqRef.current) setNote(errorText(err));
    } finally {
      busyRef.current = false;
    }
  }

  const targets = web?.on ? resolveTargets(web) : [];
  const activeTarget = targets.find((t) => t.label === selectedLabel) ?? targets[0] ?? null;

  return (
    <div className="web-access" aria-label="Web access" role="group">
      <h2>
        Web access <span className="badge" title={PREVIEW_TIP}>Preview</span>
      </h2>
      <p className="note">{WEB_NOTE}</p>
      <label className="web-lan-opt-in">
        <input
          type="checkbox"
          checked={Boolean(web?.lanAllowed)}
          disabled={!web}
          onChange={(e) => void toggleLan(e.target.checked)}
        />
        {" "}Allow LAN connections
      </label>
      <p className="note">{LAN_NOTE}</p>
      {web?.on ? (
        <>
          {activeTarget?.qrSvg && (
            <figure className="web-access-qr" aria-label="Phone pairing QR code">
              {targets.length > 1 && (
                <div className="web-access-targets" role="tablist" aria-label="Network target" onKeyDown={onTargetTabsKeyDown}>
                  {targets.map((target) => (
                    <button
                      key={`${target.label}:${target.url}`}
                      type="button"
                      role="tab"
                      tabIndex={target.label === activeTarget.label ? 0 : -1}
                      className={target.label === activeTarget.label ? "web-target-btn active" : "web-target-btn quiet"}
                      aria-selected={target.label === activeTarget.label}
                      onClick={() => setSelectedLabel(target.label)}
                    >
                      {target.label}
                    </button>
                  ))}
                </div>
              )}
              <img
                src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(activeTarget.qrSvg)}`}
                alt={`QR code to open ${PRODUCT_NAME} over ${activeTarget.label} and pair your phone`}
                width={200}
                height={200}
              />
              <figcaption className="note">
                Scan with your phone's camera to open and pair over {activeTarget.label}.
              </figcaption>
            </figure>
          )}
          <p>Open this link in a browser on the same network:</p>
          <ul className="links">
            {web.links.map((link) => {
              const target = targets.find((t) => t.url === link);
              return (
                <li key={link}>
                  {target && <span className="web-access-target-badge">{target.label}</span>}{" "}
                  <code>{link}</code>
                </li>
              );
            })}
          </ul>
          <p>
            Or open the address without <code>#code=…</code> and enter the pairing code{" "}
            <code aria-label="Pairing code">{web.code}</code>.
          </p>
          {web.fingerprint && (
            <>
              <p className="note">{CERT_NOTE}</p>
              <p>
                <code className="fingerprint" aria-label="Certificate fingerprint">
                  {web.fingerprint}
                </code>
              </p>
            </>
          )}
          <p className="note">{WEB_OFF_NOTE}</p>
          <button type="button" className="quiet" onClick={() => void turn(false)}>
            Turn off web access
          </button>
        </>
      ) : (
        <button type="button" onClick={() => void turn(true)} disabled={!web}>
          Turn on web access
        </button>
      )}
      {note && <p className="note warn">{note}</p>}
    </div>
  );
}
