import { errorText } from "../../errorText";
import { useEffect, useState } from "react";
import { enableThreadOtbr, getThreadOtbr, type OtbrView } from "./api";

/** Thread border router (OTBR) detection and per-OS action panel. */
export function ThreadOtbr({ onNote }: { onNote: (text: string) => void }) {
  const [view, setView] = useState<OtbrView | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    getThreadOtbr().then(setView, (err) => onNote(errorText(err)));
  }, [onNote]);

  async function runEnable() {
    setBusy(true);
    try {
      const next = await enableThreadOtbr();
      setView(next);
      if (next.message) onNote(next.message);
    } catch (err) {
      onNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  if (!view || view.action === "none") return null;

  const canOfferStart =
    view.action === "install_and_start" ||
    view.action === "start_unit" ||
    view.action === "launch_daemon";

  return (
    <div className="thread-otbr" role="group" aria-label="Thread border router">
      {view.message && <p className="note">{view.message}</p>}
      {view.options.length > 0 && (
        <ul className="list" aria-label="Thread border router options">
          {view.options.map((opt) => (
            <li key={opt}>{opt}</li>
          ))}
        </ul>
      )}
      {view.dongleSuggestions.length > 0 && (
        <ul className="list" aria-label="Suggested Thread dongles">
          {view.dongleSuggestions.map((d) => (
            <li key={d.name}>
              <strong>{d.name}</strong> — {d.note}
            </li>
          ))}
        </ul>
      )}
      {canOfferStart && (
        <button type="button" disabled={busy} onClick={() => void runEnable()}>
          {view.action === "install_and_start"
            ? "Install and start Thread border router"
            : "Start Thread border router"}
        </button>
      )}
    </div>
  );
}
