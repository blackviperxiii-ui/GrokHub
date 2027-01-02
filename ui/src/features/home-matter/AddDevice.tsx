import { errorText } from "../../errorText";
import { PRODUCT_NAME } from "../../brand";
import { useEffect, useRef, useState } from "react";
import {
  checkMatterPairingCode,
  commissionHomeMatter,
  getHomeMatter,
  type HomeMatterView,
} from "./api";

export const MATTER_NOTE =
  `Add a smart-home device to ${PRODUCT_NAME} with its pairing code. It can be one you already use in Apple Home or Google Home, or a brand-new one. No account or fee.`;

export const JOIN_HINT =
  "In Apple Home or Google Home, open the device's settings and choose to share it with another app (it may say Linked Matter apps or Turn on pairing mode). Type the 11-digit code it shows here.";

export const NEW_HINT =
  "Type the code printed on the device or its box, under the QR code. The device needs to be on your home network already, because setup over Bluetooth isn't supported yet.";

/** Settings → Your PC → PC helpers → Matter: scan findings + two add paths. */
export function AddDevice({ onNote }: { onNote: (text: string) => void }) {
  const [view, setView] = useState<HomeMatterView | null>(null);
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [path, setPath] = useState<"join" | "new">("join");
  const onNoteRef = useRef(onNote);

  useEffect(() => {
    onNoteRef.current = onNote;
  }, [onNote]);

  useEffect(() => {
    getHomeMatter()
      .then((v) => {
        setView(v);
        setPath(v.defaultPath === "primary" ? "new" : "join");
        if (v.note) onNoteRef.current(v.note);
      })
      .catch((err) => onNoteRef.current(errorText(err)));
  }, []);

  async function refresh() {
    setBusy(true);
    try {
      const v = await getHomeMatter();
      setView(v);
      if (v.note) onNote(v.note);
    } catch (err) {
      onNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function add() {
    setBusy(true);
    try {
      await checkMatterPairingCode(code);
      const result = await commissionHomeMatter(code);
      if (result.ok) {
        onNote(result.message);
        setCode("");
        await refresh();
      } else if (result.messageKey === "fabric_slots_full") {
        onNote(result.message);
      } else {
        onNote(result.message || "Couldn't add the device.");
      }
    } catch (err) {
      onNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  // Wait for the answer so setup that cannot work here never flashes up.
  if (!view || view.available === false) return null;

  return (
    <div className="home-matter" role="group" aria-label="Matter devices">
      <p className="note">{MATTER_NOTE}</p>
      <div className="note" aria-label="Network scan">
        <p>
          {view.fabrics.length > 0
            ? "Found another smart-home hub on your network."
            : "No other smart-home hub found on your network yet."}
        </p>
        {view.commissionable > 0 && (
          <p>
            {view.commissionable === 1
              ? "1 device on your network is ready to add."
              : `${view.commissionable} devices on your network are ready to add.`}
          </p>
        )}
        {(view.fabrics.length > 0 || view.borderRouters.length > 0) && (
          <details>
            <summary>Network details</summary>
            {view.fabrics.length > 0 && (
              <p>Smart home networks found: {view.fabrics.join(", ")}</p>
            )}
            {view.borderRouters.length > 0 && (
              <p>Thread: {view.borderRouters.join("; ")}</p>
            )}
          </details>
        )}
      </div>
      <div className="chip-group" role="group" aria-label="Where is the device now?">
        <button
          type="button"
          className={path === "join" ? "active" : undefined}
          aria-pressed={path === "join"}
          onClick={() => setPath("join")}
        >
          Already in Apple Home or Google Home
        </button>
        <button
          type="button"
          className={path === "new" ? "active" : undefined}
          aria-pressed={path === "new"}
          onClick={() => setPath("new")}
        >
          New device
        </button>
      </div>
      <p className="note">{path === "join" ? JOIN_HINT : NEW_HINT}</p>
      <div className="card-buttons">
        <input
          aria-label="Matter pairing code"
          placeholder="3497-011-2332"
          value={code}
          onChange={(e) => setCode(e.target.value)}
        />
        <button type="button" disabled={busy || !code.trim()} onClick={() => void add()}>
          Add device
        </button>
        <button type="button" className="quiet" disabled={busy} onClick={() => void refresh()}>
          Check the network again
        </button>
      </div>
    </div>
  );
}
