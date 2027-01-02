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
  "Another smart-home hub is on your network. Devices you add with a code from that hub's app stay in that app too.";
export const LEAD_PLAN =
  `No other smart-home hub was found on your network. Devices you add here are run by ${PRODUCT_NAME}.`;
export const HUB_MODE_HELP_NO_MATTER =
  "Shows the smart-home hubs on your network and lets this PC keep your automations running. Off by default.";

function plan(view: HubModeView): string {
  const joined = view.defaultOffer === "join";
  if (view.matterAvailable !== false) return joined ? SHARE_PLAN : LEAD_PLAN;
  const found = joined
    ? "Another smart-home hub is on your network."
    : "No other smart-home hub was found on your network.";
  const control = view.homeAssistant
    ? `${PRODUCT_NAME} controls your devices through Home Assistant.`
    : "Connect Home Assistant to control your devices.";
  return `${found} Adding devices here isn't available yet. ${control}`;
}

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

  const nearby = view.matterAvailable === false ? "in pairing mode" : "ready to add";

  return (
    <div className="hub-mode" role="group" aria-label="Hub mode">
      <Toggle checked={view.enabled} disabled={busy} onChange={(on) => void flip(on)}>
        {HUB_MODE_LABEL}
      </Toggle>
      <p className="note">{view.matterAvailable === false ? HUB_MODE_HELP_NO_MATTER : HUB_MODE_HELP}</p>
      {/* Notice stays in Settings whether hub mode is on or off. */}
      <p className="note" role="note">
        {view.notice}
      </p>
      {view.enabled && (
        <>
          <p className="note" aria-label="What the network check found">
            {plan(view)}
          </p>
          <details className="note">
            <summary>Network details</summary>
            {view.fabrics.length > 0 ? (
              <p>Smart home networks found: {view.fabrics.join(", ")}</p>
            ) : (
              <p>No smart home networks found yet.</p>
            )}
            {view.commissionable > 0 && (
              <p>
                {view.commissionable === 1
                  ? `1 device nearby is ${nearby}.`
                  : `${view.commissionable} devices nearby are ${nearby}.`}
              </p>
            )}
            {view.borderRouters.length > 0 && (
              <p>Thread border routers: {view.borderRouters.join("; ")}</p>
            )}
            {view.homeAssistant && <p>A Home Assistant host is saved.</p>}
            {view.rcpDongles.length > 0 ? (
              <p>Thread USB adapter: {view.rcpDongles.join("; ")}</p>
            ) : (
              <p>No Thread USB adapter plugged in.</p>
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
