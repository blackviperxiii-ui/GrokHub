import { errorText } from "../../errorText";
import { PRODUCT_NAME } from "../../brand";
import { useEffect, useState } from "react";
import { Toggle } from "../../Toggle";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { getMatterBridge, setMatterBridge, type MatterBridgeView } from "./api";

export const BRIDGE_LABEL = "Matter bridge to Apple Home and Google Home";
export const BRIDGE_HELP =
  `Optional, off by default. Lets Apple Home and Google Home control the ${PRODUCT_NAME} devices you tick below. Locks, garage doors, gates, doors and alarms start unticked.`;

/** Optional Matter bridge toggle, device picker, certification notice, and QR. */
export function MatterBridge({ onNote }: { onNote: (text: string) => void }) {
  const [view, setView] = useState<MatterBridgeView | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let cancelled = false;
    getMatterBridge().then(
      (v) => {
        if (cancelled) return;
        setView(v);
        setLoadError(null);
      },
      (err) => {
        if (!cancelled) setLoadError(errorText(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [attempt]);

  async function toggleBridge(enabled: boolean) {
    setBusy(true);
    try {
      const next = await setMatterBridge(enabled);
      setView(next);
      if (next.note) {
        onNote(next.note);
      } else {
        onNote(enabled ? "Matter bridge on." : "Matter bridge off.");
      }
    } catch (err) {
      onNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function toggleDevice(id: string, exposed: boolean) {
    if (!view) return;
    const nextIds = view.devices
      .map((d) => (d.id === id ? { ...d, exposed } : d))
      .filter((d) => d.exposed)
      .map((d) => d.id);
    setBusy(true);
    try {
      const next = await setMatterBridge(view.enabled, nextIds);
      setView(next);
      if (next.note) onNote(next.note);
    } catch (err) {
      onNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  if (!view) {
    return loadError ? (
      <ErrorCard
        message={`Couldn't load the Matter bridge. ${loadError}`}
        label="Matter bridge error"
        retryLabel="Try again"
        onRetry={() => {
          setLoadError(null);
          setAttempt((n) => n + 1);
        }}
      />
    ) : null;
  }

  return (
    <div className="matter-bridge" role="group" aria-label="Matter bridge">
      <Toggle checked={view.enabled} disabled={busy} onChange={(on) => void toggleBridge(on)}>
        {BRIDGE_LABEL}
      </Toggle>
      <p className="note">{BRIDGE_HELP}</p>
      <p className="note" role="note">
        {view.certificationNotice}
      </p>
      {view.devices.length > 0 && (
        <ul className="list" aria-label="Bridged devices">
          {view.devices.map((dev) => (
            <li key={dev.id}>
              <label>
                <input
                  type="checkbox"
                  checked={dev.exposed}
                  disabled={busy}
                  onChange={(e) => void toggleDevice(dev.id, e.target.checked)}
                />{" "}
                {dev.name} ({dev.kind})
                {!dev.offeredByDefault ? ", unticked by default" : ""}
              </label>
            </li>
          ))}
        </ul>
      )}
      {view.enabled && view.running && view.qrSvg && (
        <div className="note" aria-label="Bridge pairing QR">
          <img
            src={`data:image/svg+xml;utf8,${encodeURIComponent(view.qrSvg)}`}
            alt="Matter bridge QR code"
            width={160}
            height={160}
          />
          {view.manualPairingCode && (
            <p>Manual pairing code: {view.manualPairingCode}</p>
          )}
        </div>
      )}
    </div>
  );
}
