import { useState } from "react";
import { goalAct } from "../../api";
import { errorText } from "../../errorText";

export const ASK_TRACKED = "Tracking it. It's on Objectives under My goals.";

/** Under a reply that noticed a game goal: Track puts it on My goals, Not
 * now hides it for 30 days. Left alone, it waits in the suggested tray. */
export function GoalAsk({ id, title, onDone, onOpenObjectives }: { id: string; title: string; onDone: () => void; onOpenObjectives?: () => void }) {
  const [busy, setBusy] = useState(false);
  const [tracked, setTracked] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function press(act: "track" | "notNow") {
    setBusy(true);
    setError(null);
    try {
      await goalAct([{ act, id }]);
      if (act === "track") setTracked(true);
      else onDone();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  if (tracked) {
    return (
      <p className="goal-ask home-muted" role="status">
        {ASK_TRACKED}
        {onOpenObjectives && (
          <button type="button" className="quiet" onClick={onOpenObjectives}>Open Objectives</button>
        )}
      </p>
    );
  }
  return (
    <div className="goal-ask" role="group" aria-label="Track this goal?">
      <span>
        Track this goal? <strong>{title}</strong>
      </span>
      <button type="button" disabled={busy} onClick={() => void press("track")}>
        Track
      </button>
      <button type="button" className="quiet" disabled={busy} onClick={() => void press("notNow")}>
        Not now
      </button>
      {error && (
        <span className="note status--error" role="status">
          {error}
        </span>
      )}
    </div>
  );
}
