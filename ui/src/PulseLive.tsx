import { errorText } from "./errorText";
import { useCallback, useEffect, useEffectEvent, useId, useRef, useState } from "react";
import {
  pulseLiveAsk,
  pulseLiveClose,
  pulseLiveTick,
  type LiveStepMark,
  type LiveView,
  type PulseSeed,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import { useModalFocus } from "./ui";
import "./features/workboard/Workboard.css";

export const ASK_HELP = `Ask ${PRODUCT_NAME} to help`;
/** Shown until every row is ticked: the list is the person's to do. */
export const HOW_TO = `Do each step yourself, then tick it off. ${PRODUCT_NAME} runs nothing from this list.`;

/** Words for a checklist row's mark. */
export function markWords(mark: LiveStepMark): string {
  return mark === "done" ? "done" : "to do";
}

/** The live fix dialog: a checklist the person ticks off as they do each
 * step, and an Ask button that hands the fix to the card's chat. */
export function LiveWindow({
  initial,
  onClose,
  onAsk,
}: {
  initial: LiveView;
  onClose: () => void;
  /** The fix's words for the card's own chat, unsent. */
  onAsk: (seed: PulseSeed) => void;
}) {
  const [view, setView] = useState(initial);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const close = useRef<HTMLButtonElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const rowId = useId();
  useModalFocus(box);

  const dismiss = useCallback(async () => {
    try {
      await pulseLiveClose();
    } catch {
      /* closing still drops the dialog */
    }
    onClose();
  }, [onClose]);

  const dismissOnEscape = useEffectEvent(() => {
    void dismiss();
  });
  useEffect(() => {
    close.current?.focus();
  }, []);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") dismissOnEscape();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  async function tick(index: number, done: boolean) {
    setBusy(true);
    setError(null);
    try {
      setView(await pulseLiveTick(index, done));
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function ask() {
    setBusy(true);
    setError(null);
    try {
      const seed = await pulseLiveAsk();
      await pulseLiveClose().catch(() => {});
      onAsk(seed);
    } catch (err) {
      setError(errorText(err));
      setBusy(false);
    }
  }

  const finished = view.phase === "done";

  return (
    <div className="fix-backdrop" onClick={() => void dismiss()}>
      <div
        ref={box}
        className="card fix-window live-window"
        role="dialog"
        aria-modal="true"
        aria-label={view.label}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="fix-head">
          <h2>{view.label}</h2>
          <button
            ref={close}
            type="button"
            className="quiet icon-button"
            aria-label="Close"
            onClick={() => void dismiss()}
          >
            ×
          </button>
        </div>
        <div className="fix-title">{view.title}</div>
        {view.summary && <p className="live-summary">{view.summary}</p>}
        {!finished && <p className="live-summary">{HOW_TO}</p>}
        {error && (
          <p className="error" role="alert">
            {error}
          </p>
        )}
        <ol className="live-steps" aria-label="Fix steps">
          {view.steps.map((step, i) => (
            <li key={i} data-mark={step.mark}>
              <input
                id={`${rowId}-${i}`}
                type="checkbox"
                checked={step.mark === "done"}
                disabled={busy}
                onChange={(e) => void tick(i, e.currentTarget.checked)}
              />
              <label className="live-plain" htmlFor={`${rowId}-${i}`}>
                {step.plain}
              </label>
              <span className="live-status">{markWords(step.mark)}</span>
            </li>
          ))}
        </ol>
        {view.result && <p className="live-result">{view.result}</p>}
        <div className="card-buttons live-actions">
          <button type="button" className="quiet" disabled={busy} onClick={() => void ask()}>
            {ASK_HELP}
          </button>
          {finished && (
            <button type="button" className="wb-primary-btn" onClick={() => void dismiss()}>
              Done
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
