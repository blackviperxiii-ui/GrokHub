import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import { PRODUCT_NAME } from "../../brand";
import "./NewPlaybookCard.css";

export type NewPlaybookStep = { step: "ask"; error: string | null } | { step: "drafting" };

export const NEW_QUESTION = "What should this playbook help with?";
/** The most the draft command takes (nyx-core `playbook_draft::DESCRIPTION_MAX`). */
const DESCRIPTION_MAX = 2000;
const SLOW_AFTER_MS = 15_000;

/** Settings → Playbooks → New playbook: the one question, then the wait. */
export function NewPlaybookCard({
  state,
  description,
  onDescription,
  onDraft,
  onCancelDraft,
  onClose,
}: {
  state: NewPlaybookStep;
  description: string;
  onDescription: (text: string) => void;
  onDraft: () => void;
  onCancelDraft: () => void;
  onClose: () => void;
}) {
  const formRef = useRef<HTMLFormElement>(null);
  const boxRef = useRef<HTMLTextAreaElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const drafting = state.step === "drafting";
  const ready = description.trim() !== "" && !drafting;

  useEffect(() => {
    formRef.current?.scrollIntoView?.({ block: "nearest" });
    // The box is read-only while drafting, so the keyboard lands on Cancel.
    (drafting ? cancelRef.current : boxRef.current)?.focus();
  }, [drafting]);

  function submit(event?: FormEvent) {
    event?.preventDefault();
    if (ready) onDraft();
  }

  function onKeyDown(event: KeyboardEvent<HTMLFormElement>) {
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === "Escape") {
      event.preventDefault();
      if (drafting) onCancelDraft();
      else onClose();
    } else if (event.key === "Enter" && !event.shiftKey && event.target === boxRef.current) {
      event.preventDefault();
      submit();
    }
  }

  return (
    <form
      ref={formRef}
      className="card playbook-new"
      aria-label="New playbook"
      aria-busy={drafting}
      onKeyDown={onKeyDown}
      onSubmit={submit}
    >
      <label className="card-title" htmlFor="new-playbook-description">
        {NEW_QUESTION}
      </label>
      <textarea
        ref={boxRef}
        id="new-playbook-description"
        rows={3}
        maxLength={DESCRIPTION_MAX}
        placeholder="For example: sort my Downloads folder every week and clear out old installers"
        value={description}
        readOnly={drafting}
        onChange={(e) => onDescription(e.target.value)}
      />
      {drafting ? (
        <DraftingLine />
      ) : (
        <p className="note">
          {PRODUCT_NAME} writes a draft and opens it here for you to check. Nothing is saved until you click Save.
        </p>
      )}
      {state.step === "ask" && state.error && (
        <p className="note warn" role="alert">
          {state.error}
        </p>
      )}
      <div className="card-buttons">
        {!drafting && (
          <button type="submit" className="wb-primary-btn" disabled={!ready}>
            Write a draft
          </button>
        )}
        <button ref={cancelRef} type="button" className="quiet" onClick={drafting ? onCancelDraft : onClose}>
          {drafting ? "Cancel draft" : "Cancel"}
        </button>
      </div>
    </form>
  );
}

function DraftingLine() {
  const [slow, setSlow] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setSlow(true), SLOW_AFTER_MS);
    return () => clearTimeout(timer);
  }, []);
  return (
    <div className="playbook-drafting">
      <p className="note" role="status">
        {slow
          ? "Still writing. A model on this computer can take a few minutes."
          : `${PRODUCT_NAME} is writing your playbook…`}
      </p>
      <span className="playbook-drafting-bar" role="progressbar" aria-label="Writing your playbook" />
    </div>
  );
}
