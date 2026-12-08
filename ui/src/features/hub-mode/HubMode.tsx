import { errorText } from "../../errorText";
import { PRODUCT_NAME } from "../../brand";
import { useEffect, useRef, useState } from "react";
import { Toggle } from "../../Toggle";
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
  `When no Matter hub is on the network, ${PRODUCT_NAME} becomes the primary controller. When one exists, it joins as multi-admin. Off by default.`;
export const SERVICE_LABEL = "Run as a background service";
export const SERVICE_HELP =
  "Installs the existing login service that runs with the app closed (`--automations`). Unlock, open garage, and disarm still need someone at the app.";

/** Settings → Your PC → PC helpers → Hub mode. */
export function HubMode({ onNote }: { onNote: (text: string) => void }) {
  const [view, setView] = useState<HubModeView | null>(null);
  const [busy, setBusy] = useState(false);
  const [offer, setOffer] = useState<"join" | "primary">("primary");
  const onNoteRef = useRef(onNote);

  useEffect(() => {
    onNoteRef.current = onNote;
  }, [onNote]);

  useEffect(() => {
    getHubMode()
      .then((v) => {
        setView(v);
        setOffer(v.defaultOffer === "join" ? "join" : "primary");
        if (v.note) onNoteRef.current(v.note);
      })
      .catch((err) => onNoteRef.current(errorText(err)));
  }, []);

  async function flip(enabled: boolean) {
    setBusy(true);
    try {
      const next = await setHubMode(enabled);
      setView(next);
      setOffer(next.defaultOffer === "join" ? "join" : "primary");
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
      setOffer(next.defaultOffer === "join" ? "join" : "primary");
      if (next.note) onNote(next.note);
    } catch (err) {
      onNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  if (!view) return null;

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
          <div className="note" aria-label="Hub detect">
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
          </div>
          <div className="chip-group" role="group" aria-label="Hub offer">
            <button
              type="button"
              className={offer === "join" ? "active" : undefined}
              onClick={() => setOffer("join")}
            >
              Join as multi-admin
            </button>
            <button
              type="button"
              className={offer === "primary" ? "active" : undefined}
              onClick={() => setOffer("primary")}
            >
              Become primary controller
            </button>
          </div>
          <p className="note">
            Default offer from the scan: {view.defaultOffer}
            {offer !== view.defaultOffer ? ` (you chose ${offer})` : ""}.
          </p>
          <Toggle
            checked={view.serviceInstalled}
            disabled={busy}
            onChange={(on) => void flipService(on)}
          >
            {SERVICE_LABEL}
          </Toggle>
          <p className="note">{SERVICE_HELP}</p>
          <button type="button" className="quiet" disabled={busy} onClick={() => void refresh()}>
            Refresh detect
          </button>
          <ThreadOtbr onNote={onNote} />
          <MatterBridge onNote={onNote} />
        </>
      )}
    </div>
  );
}
