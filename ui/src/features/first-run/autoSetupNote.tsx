import { useCallback, useEffect, useRef, useState } from "react";
import { autoSetup, type Act, type AutoReply, type Note } from "../../autoSetupApi";
import { startPoll } from "../poll/startPoll";

/** Away this long, then back: a good moment for a visible change. */
export const AWAY_MS = 30 * 60 * 1000;
/** A look at the PC this often, for power and screen changes. */
export const LOOK_MS = 10 * 60 * 1000;
/** A "changed" note goes away on its own after this. */
export const NOTE_MS = 20 * 1000;

/** Auto setup for the window: a look at launch, every few minutes and on the
 * way back from a break. The note shows once per reply that has one. */
export function useAutoSetup() {
  const [reply, setReply] = useState<AutoReply | null>(null);
  const [note, setNote] = useState<Note | null>(null);
  const hiddenAt = useRef<number | null>(null);

  const take = useCallback((next: AutoReply | null) => {
    if (!next) return;
    setReply(next);
    if (next.note) setNote(next.note);
  }, []);
  const act = useCallback(
    (a: Act) => {
      autoSetup(a).then(take, () => {});
    },
    [take],
  );

  useEffect(() => {
    act({ act: "pass", back: false });
    const stop = startPoll(() => act({ act: "pass", back: false }), { intervalMs: LOOK_MS });
    const onVisible = () => {
      if (document.hidden) {
        hiddenAt.current = Date.now();
        return;
      }
      const away = hiddenAt.current !== null && Date.now() - hiddenAt.current >= AWAY_MS;
      hiddenAt.current = null;
      // Short returns are covered by startPoll's resume flush; a long away
      // needs the back:true pass so Auto setup can offer a visible change.
      if (away) act({ act: "pass", back: true });
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      stop();
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [act]);

  // A change note leaves on its own; an offer waits for Yes or Not now.
  useEffect(() => {
    if (!note || note.offer) return;
    const timer = window.setTimeout(() => setNote(null), NOTE_MS);
    return () => window.clearTimeout(timer);
  }, [note]);

  return { reply, note, act, closeNote: () => setNote(null) };
}

/** The one note in the corner: a change with Undo, or an offer. */
export function AutoNote({ note, act, onClose }: { note: Note; act: (a: Act) => void; onClose: () => void }) {
  const key = note.line.key;
  const press = (a: Act) => {
    onClose();
    act(a);
  };
  return (
    <div className="card auto-note" role="status">
      <strong>{note.line.text}</strong>
      <span className="note">{note.line.reason}</span>
      <div className="auto-note-buttons">
        {note.offer ? (
          <>
            <button type="button" onClick={() => press({ act: "accept", key })}>
              Yes
            </button>
            <button type="button" className="chip" onClick={() => press({ act: "dismiss", key })}>
              Not now
            </button>
          </>
        ) : (
          <>
            <button type="button" onClick={() => press({ act: "undo", key })}>
              Undo
            </button>
            <button type="button" className="chip" onClick={onClose}>
              OK
            </button>
          </>
        )}
      </div>
    </div>
  );
}
