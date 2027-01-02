import { errorText } from "../../errorText";
import { useEffect, useState } from "react";
import { ExternalLink } from "../../ui";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { enableThreadOtbr, getThreadOtbr, type OtbrView } from "./api";

/** Thread border router (OTBR) detection and per-OS action panel. */
export function ThreadOtbr({ onNote }: { onNote: (text: string) => void }) {
  const [view, setView] = useState<OtbrView | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let cancelled = false;
    getThreadOtbr().then(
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

  if (!view) {
    return loadError ? (
      <ErrorCard
        message={`Couldn't check this PC's Thread support. ${loadError}`}
        label="Thread border router error"
        retryLabel="Try again"
        onRetry={() => {
          setLoadError(null);
          setAttempt((n) => n + 1);
        }}
      />
    ) : null;
  }
  if (view.action === "none") return null;

  const canOfferStart = view.action === "start_unit" || view.action === "launch_daemon";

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
      {view.guideUrl && (
        <p className="note">
          <ExternalLink href={view.guideUrl}>OpenThread setup guide</ExternalLink>
        </p>
      )}
      {canOfferStart && (
        <button type="button" disabled={busy} onClick={() => void runEnable()}>
          Start Thread border router
        </button>
      )}
    </div>
  );
}
