import { useCallback, useEffect, useRef, useState } from "react";
import { getWorkboardTidy, setWorkboardTidy, type BoardTidy } from "./api";
import { StatusLine, useNote } from "./ui";
import "./features/workboard/Workboard.css";

export const TIDY_NOTE =
  "Cards are archived on their own: after 30 days with no activity, or after a day for an agent's finished card you never opened.";
export const AUTO_DELETE_CHOICES = [
  { days: 0, label: "Off" },
  { days: 30, label: "After 30 days" },
  { days: 90, label: "After 90 days" },
] as const;

/** Settings → Behavior → Workboard: auto-archive is fixed at 30 days; deleting
 * archived cards on their own is off unless you pick 30 or 90 days. */
export function WorkboardTidy() {
  const [tidy, setTidy] = useState<BoardTidy | null>(null);
  const { note, ok, fail, clear } = useNote();
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);

  const load = useCallback(() => {
    getWorkboardTidy().then(
      (next) => {
        clear();
        setTidy(next);
      },
      fail,
    );
  }, [clear, fail]);

  useEffect(() => {
    load();
  }, [load]);

  function retry() {
    clear();
    load();
  }

  async function choose(days: number) {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      setTidy(await setWorkboardTidy(days));
      ok("Saved.");
    } catch (err) {
      fail(err);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  return (
    <div className="behavior workboard-tidy" role="group" aria-label="Workboard tidy">
      <div className="wb-section-head">
        <h2>Workboard</h2>
      </div>
      {tidy === null && !note && (
        <div className="wb-skel-card" aria-busy="true">
          <div className="wb-skel wb-skel--short" />
          <div className="wb-skel" />
        </div>
      )}
      {tidy === null && note?.error && (
        <button type="button" className="quiet" onClick={retry}>
          Try again
        </button>
      )}
      {tidy && (
        <div className="pulse-auto-item">
          <label>
            Auto-delete archived
            <select disabled={busy} value={tidy.autoDeleteDays} onChange={(e) => void choose(Number(e.target.value))}>
              {AUTO_DELETE_CHOICES.map((c) => (
                <option key={c.days} value={c.days}>
                  {c.label}
                </option>
              ))}
            </select>
          </label>
          <p className="note">{TIDY_NOTE}</p>
        </div>
      )}
      <StatusLine note={note} />
    </div>
  );
}
