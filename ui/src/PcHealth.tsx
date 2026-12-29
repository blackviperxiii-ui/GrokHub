import { useEffect, useRef, useState } from "react";
import { getPcHealth, setPcHealth, type PcHealth as View } from "./api";
import { Toggle } from "./Toggle";
import { StatusLine, useNote } from "./ui";

export const PC_HEALTH_TITLE = "PC health while gaming";
export const PC_HEALTH_LABEL = "Check PC health while a game runs";
export const PC_HEALTH_HELP =
  "Lightly checks your PC while a game is running. After you quit, Pulse shows how hot and busy the processor and graphics card got, whether they slowed down to cool off, which one held the game back, and tips. Never changes fans, clocks, or drivers. Off by default.";

/** Settings → Pulse: the opt-in PC health switch, the cabin's `pcHealth`. */
export function PcHealth() {
  const [view, setView] = useState<View | null>(null);
  const { note, fail, clear } = useNote();
  const [loadFailed, setLoadFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);

  useEffect(() => {
    let live = true;
    getPcHealth().then(
      (next) => {
        if (!live) return;
        setLoadFailed(false);
        setView(next);
      },
      (err) => {
        if (!live) return;
        setLoadFailed(true);
        fail(err);
      },
    );
    return () => {
      live = false;
    };
  }, [fail]);

  async function retry() {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setLoadFailed(false);
    clear();
    try {
      setView(await getPcHealth());
    } catch (err) {
      setLoadFailed(true);
      fail(err);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function save(on: boolean) {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    clear();
    try {
      setView(await setPcHealth(on));
    } catch (err) {
      fail(err);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  return (
    <div role="group" aria-label={PC_HEALTH_TITLE}>
      <h2>{PC_HEALTH_TITLE}</h2>
      {view === null && !loadFailed && (
        <p className="note" aria-busy="true">
          Loading…
        </p>
      )}
      {view && (
        <Toggle checked={view.on} disabled={busy} onChange={(next) => void save(next)}>
          {PC_HEALTH_LABEL}
        </Toggle>
      )}
      <p className="note">{PC_HEALTH_HELP}</p>
      <StatusLine note={note} className="note" errorRole="alert" />
      {view === null && loadFailed && (
        <div className="card-buttons">
          <button type="button" className="quiet" disabled={busy} onClick={() => void retry()}>
            Try again
          </button>
        </div>
      )}
    </div>
  );
}
