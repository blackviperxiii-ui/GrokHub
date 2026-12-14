import { errorText } from "../../errorText";
import { PRODUCT_NAME } from "../../brand";
import { useEffect, useRef, useState } from "react";
import { Toggle } from "../../Toggle";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { MatterBridge } from "./MatterBridge";
import { ThreadOtbr } from "./ThreadOtbr";
import {
  getHubMode,
  setHubMode,
  setHubModeService,
  type HubModeView,
} from "./api";

export const HUB_MODE_LABEL = "Hub mode for this home";
export const HUB_MODE_HELP =
  `Lets this PC run your smart-home devices. ${PRODUCT_NAME} checks your network first and works alongside any smart-home hub it finds. Off by default.`;
export const SHARE_PLAN =
  `Another smart-home hub is on your network, so ${PRODUCT_NAME} will share your devices with it. Your other app keeps working as before.`;
export const LEAD_PLAN =
  `No other smart-home hub was found, so ${PRODUCT_NAME} will run your smart-home devices itself.`;
export const SERVICE_LABEL = "Run as a background service";
export const SERVICE_HELP =
  "Keeps your home automations running when the app is closed. Unlocking a door, opening the garage and turning off the alarm still need you in the app.";

/** Settings → Your PC → PC helpers → Hub mode. */
export function HubMode({ onNote }: { onNote: (text: string) => void }) {
  const [view, setView] = useState<HubModeView | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [busy, setBusy] = useState(false);
  const onNoteRef = useRef(onNote);

  useEffect(() => {
    onNoteRef.current = onNote;
  }, [onNote]);

  useEffect(() => {
    let cancelled = false;
    getHubMode().then(
      (v) => {
        if (cancelled) return;
        setView(v);
        setLoadError(null);
        if (v.note) onNoteRef.current(v.note);
      },
      (err) => {
        if (!cancelled) setLoadError(errorText(err));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [attempt]);

  async function flip(enabled: boolean) {
    setBusy(true);
    try {
      setView(await setHubMode(enabled));
      onNote(enabled ? "Hub mode on." : "Hub mode off.");
    } catch (err) {
      onNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function flipService(on: boolean) {
    setBusy(true);
    try {
      const installed = await setHubModeService(on);
      setView((prev) => (prev ? { ...prev, serviceInstalled: installed } : prev));
      onNote(on ? "Background service installed." : "Background service removed.");
    } catch (err) {
      onNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function refresh() {
    setBusy(true);
    try {
      const next = await getHubMode();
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
        message={`Couldn't load Hub mode. ${loadError}`}
        label="Hub mode error"
        retryLabel="Try again"
        onRetry={() => {
          setLoadError(null);
          setAttempt((n) => n + 1);
        }}
      />
    ) : null;
  }

  return (
    <div className="hub-mode" role="group" aria-label="Hub mode">
      <Toggle checked={view.enabled} disabled={busy} onChange={(on) => void flip(on)}>
        {HUB_MODE_LABEL}
      </Toggle>
      <p className="note">{HUB_MODE_HELP}</p>
      {/* Notice stays in Settings whether hub mode is on or off. */}
      <p className="note" role="note">
        {view.notice}
      </p>
      {view.enabled && (
        <>
          <p className="note" aria-label="What Hub mode will do">
            {view.defaultOffer === "join" ? SHARE_PLAN : LEAD_PLAN}
          </p>
          <details className="note">
            <summary>Network details</summary>
            {view.fabrics.length > 0 ? (
              <p>Matter fabrics on the LAN: {view.fabrics.join(", ")}</p>
            ) : (
              <p>No Matter fabric seen on the LAN yet.</p>
            )}
            {view.commissionable > 0 && (
              <p>
                {view.commissionable} commissionable device
                {view.commissionable === 1 ? "" : "s"} advertising.
              </p>
            )}
            {view.borderRouters.length > 0 && (
              <p>Thread border routers: {view.borderRouters.join("; ")}</p>
            )}
            {view.homeAssistant && <p>A Home Assistant host is saved.</p>}
            {view.rcpDongles.length > 0 ? (
              <p>Thread RCP: {view.rcpDongles.join("; ")}</p>
            ) : (
              <p>No Thread RCP dongle detected.</p>
            )}
          </details>
          <Toggle
            checked={view.serviceInstalled}
            disabled={busy}
            onChange={(on) => void flipService(on)}
          >
            {SERVICE_LABEL}
          </Toggle>
          <p className="note">{SERVICE_HELP}</p>
          <button type="button" className="quiet" disabled={busy} onClick={() => void refresh()}>
            Check the network again
          </button>
          <ThreadOtbr onNote={onNote} />
          <MatterBridge onNote={onNote} />
        </>
      )}
    </div>
  );
}
