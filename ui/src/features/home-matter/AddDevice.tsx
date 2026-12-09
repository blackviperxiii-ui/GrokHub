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
  `${PRODUCT_NAME} can join a device already in Apple Home or Google Home with a pairing code, or commission a factory-new device when no other controller is on the network. No account or fee.`;

export const JOIN_HINT =
  "In Apple Home or Google Home, open the device, turn on pairing / linked Matter apps, then enter the 11-digit code here.";

export const NEW_HINT =
  "Scan or type the Matter QR or manual code on a factory-new device. Over IP only for now.";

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

  return (
    <div className="home-matter" role="group" aria-label="Matter devices">
      <p className="note">{MATTER_NOTE}</p>
      {view && (
        <div className="note" aria-label="LAN scan">
          {view.fabrics.length > 0 ? (
            <p>
              Fabrics on the LAN: {view.fabrics.join(", ")}
            </p>
          ) : (
            <p>No Matter fabric seen on the LAN yet.</p>
          )}
          {view.borderRouters.length > 0 && (
            <p>Thread: {view.borderRouters.join("; ")}</p>
          )}
          {view.commissionable > 0 && (
            <p>
              {view.commissionable} commissionable device
              {view.commissionable === 1 ? "" : "s"} advertising.
            </p>
          )}
        </div>
      )}
      <div className="chip-group" role="group" aria-label="Add path">
        <button
          type="button"
          className={path === "join" ? "active" : undefined}
          onClick={() => setPath("join")}
        >
          Already in Apple or Google Home
        </button>
        <button
          type="button"
          className={path === "new" ? "active" : undefined}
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
          Refresh scan
        </button>
      </div>
    </div>
  );
}
