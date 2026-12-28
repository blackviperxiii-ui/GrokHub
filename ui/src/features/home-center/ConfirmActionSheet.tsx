import { useEffect, useId, useRef, useState } from "react";
import { errorText } from "../../errorText";
import { useModalFocus } from "../../ui";
import type { ConfirmSpec } from "./triage";

type Phase = "idle" | "running" | "confirmed" | "error";

export function ConfirmActionSheet({
  spec,
  onClose,
  onConfirmed,
}: {
  spec: ConfirmSpec;
  onClose: () => void;
  onConfirmed: (message: string) => void;
}) {
  const [phase, setPhase] = useState<Phase>("idle");
  const [message, setMessage] = useState<string | null>(null);
  const titleId = useId();
  const descId = useId();
  const boxRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const doneRef = useRef<HTMLButtonElement>(null);

  useModalFocus(boxRef);

  useEffect(() => {
    cancelRef.current?.focus();
  }, []);

  useEffect(() => {
    if (phase === "confirmed") {
      doneRef.current?.focus();
    }
  }, [phase]);

  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape" && phase !== "running") {
        onClose();
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [phase, onClose]);

  async function runAction() {
    if (phase === "running" || phase === "confirmed") return;
    setPhase("running");
    setMessage(null);
    try {
      const done = await spec.run();
      setMessage(done);
      setPhase("confirmed");
      onConfirmed(done);
    } catch (err) {
      setMessage(errorText(err, "Action did not go through. Try again."));
      setPhase("error");
    }
  }

  return (
    <div
      className="fix-backdrop"
      onClick={() => {
        if (phase !== "running") onClose();
      }}
    >
      <div
        ref={boxRef}
        className={`card fix-window confirm-window home-confirm-sheet tone-${spec.tone}`}
        role="alertdialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={descId}
        onClick={(event) => event.stopPropagation()}
      >
        <h2 id={titleId}>{phase === "confirmed" ? "Confirmed" : spec.title}</h2>
        <p className="home-confirm-summary">{spec.summary}</p>
        <p id={descId} className="note">
          {phase === "confirmed" ? message : spec.consequence}
        </p>
        {phase === "error" && message && (
          <p className="note status--error" role="alert">
            {message}
          </p>
        )}
        <div className="card-buttons">
          {phase === "confirmed" ? (
            <button ref={doneRef} type="button" onClick={onClose}>
              Done
            </button>
          ) : (
            <>
              <button
                type="button"
                className={spec.tone === "danger" ? "home-confirm-danger" : undefined}
                disabled={phase === "running"}
                onClick={() => void runAction()}
              >
                {phase === "running" ? "Working…" : spec.confirmLabel}
              </button>
              <button
                ref={cancelRef}
                type="button"
                className="quiet"
                disabled={phase === "running"}
                onClick={onClose}
              >
                {spec.cancelLabel}
              </button>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
