import { useCallback, useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import {
  cancelPlaybookDraft,
  draftPlaybook,
  duplicatePlaybook,
  getPlaybooks,
  resetPlaybook,
  savePlaybook,
  type PlaybookPage,
  type PlaybookRow,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import { errorText } from "./errorText";
import { NewPlaybookCard, type NewPlaybookStep } from "./features/playbooks/NewPlaybookCard";
import { hasUnsavedText, useDirtySource } from "./features/unsaved/useDirtySource";
import { ConfirmRow, StatusLine, useNote } from "./ui";
import "./features/workboard/Workboard.css";

export const PLAYBOOKS_NOTE =
  "How the agent works through a task: look first, then safe steps, then risky ones, with a backup, a check and a way back. Risky steps are backed up first where they can be, then run; nothing waits for your OK.";
export const EDITOR_NOTE =
  `Saved in ${PRODUCT_NAME}'s playbooks settings. Steps go look-only, then safe, then risky. A step that deletes, sends, pays, touches sign-ins or can't be undone must be risky, and commands ${PRODUCT_NAME} never runs are refused.`;

export const NEW_DRAFT_NOTE = "This is a draft and isn't saved yet. Read it through, change what you like, then Save.";

/** `saved` is false for a playbook drafted from a description until Save works. */
type Draft = { id: string; name: string; text: string; initialText: string; saved: boolean };
type PendingDiscard =
  | { kind: "close" }
  | { kind: "new" }
  | { kind: "open"; row: PlaybookRow }
  | { kind: "duplicate"; row: PlaybookRow };

const SOURCE_LABEL: Record<PlaybookRow["source"], string> = {
  shipped: "Built in",
  edited: "Edited",
  yours: "Yours",
};

const SOURCE_PILL: Record<PlaybookRow["source"], string> = {
  shipped: "wb-pill",
  edited: "wb-pill wb-pill--warn",
  yours: "wb-pill wb-pill--accent",
};

/** Settings → Playbooks: the shipped ones with yours on top, from the same
 * files the cabin and the agent read. */
export function Playbooks() {
  const [page, setPage] = useState<PlaybookPage | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pendingDiscard, setPendingDiscard] = useState<PendingDiscard | null>(null);
  const [confirmReset, setConfirmReset] = useState<PlaybookRow | null>(null);
  const { note, ok, fail, clear } = useNote();
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const editorRef = useRef<HTMLFormElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const discardRef = useRef<HTMLDivElement>(null);
  const newButtonRef = useRef<HTMLButtonElement>(null);
  /** The New playbook card, null while it is closed. */
  const [creating, setCreating] = useState<NewPlaybookStep | null>(null);
  /** Kept until a save, so a cancelled or closed draft can be asked for again. */
  const [description, setDescription] = useState("");
  /** The draft on its way; a reply for any other id is thrown away. */
  const requestRef = useRef<string | null>(null);
  const drafting = creating?.step === "drafting";

  const dirty = Boolean(draft && draft.text !== draft.initialText);
  const draftId = draft?.id ?? null;

  useEffect(() => {
    if (!draftId) return;
    editorRef.current?.scrollIntoView?.({ block: "nearest" });
    textareaRef.current?.focus();
  }, [draftId]);

  useEffect(() => {
    if (!pendingDiscard) return;
    discardRef.current?.scrollIntoView?.({ block: "nearest" });
    discardRef.current?.querySelector<HTMLButtonElement>("button.quiet")?.focus();
  }, [pendingDiscard]);

  const load = useCallback(() => {
    clear();
    getPlaybooks().then(setPage, fail);
  }, [clear, fail]);

  useEffect(() => {
    load();
  }, [load]);

  // Leaving the page stops a draft nobody will see.
  useEffect(() => stopDraft, []);

  function stopDraft() {
    const id = requestRef.current;
    if (!id) return;
    requestRef.current = null;
    // The reply is dropped either way, so a Cancel that fails changes nothing here.
    cancelPlaybookDraft(id).catch(() => {});
  }

  function applyOpen(row: PlaybookRow) {
    setDraft({ id: row.id, name: row.name, text: row.text, initialText: row.text, saved: true });
    setCreating(null);
    setError(null);
    setPendingDiscard(null);
  }

  function applyNew() {
    clear();
    setDraft(null);
    setError(null);
    setPendingDiscard(null);
    setCreating({ step: "ask", error: null });
  }

  function openNew() {
    if (dirty) {
      setPendingDiscard({ kind: "new" });
      return;
    }
    applyNew();
  }

  function closeNew() {
    setCreating(null);
    newButtonRef.current?.focus();
  }

  async function runDraft() {
    const id = crypto.randomUUID();
    requestRef.current = id;
    setCreating({ step: "drafting" });
    try {
      const made = await draftPlaybook(id, description.trim());
      if (requestRef.current !== id) return;
      requestRef.current = null;
      setCreating(null);
      setDraft({ id, name: made.name, text: made.text, initialText: made.text, saved: false });
      setError(made.problem && `This draft can't be saved yet: ${made.problem}`);
    } catch (err) {
      if (requestRef.current !== id) return;
      requestRef.current = null;
      setCreating({ step: "ask", error: errorText(err) });
    }
  }

  function cancelDraft() {
    stopDraft();
    setCreating({ step: "ask", error: null });
  }

  function open(row: PlaybookRow) {
    if (dirty) {
      setPendingDiscard({ kind: "open", row });
      return;
    }
    applyOpen(row);
  }

  function requestClose() {
    if (dirty) {
      setPendingDiscard({ kind: "close" });
      return;
    }
    setDraft(null);
    setError(null);
    setPendingDiscard(null);
  }

  async function runDuplicate(row: PlaybookRow) {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const [id, next] = await duplicatePlaybook(row.id);
      setPage(next);
      const copy = next.rows.find((r) => r.id === id);
      if (copy) applyOpen(copy);
      ok(`Made ${copy?.name ?? id}.`);
    } catch (err) {
      fail(err);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function duplicate(row: PlaybookRow) {
    if (dirty) {
      setPendingDiscard({ kind: "duplicate", row });
      return;
    }
    await runDuplicate(row);
  }

  async function confirmDiscard() {
    const action = pendingDiscard;
    setPendingDiscard(null);
    if (!action) return;
    if (action.kind === "close") {
      setDraft(null);
      setError(null);
    } else if (action.kind === "open") {
      applyOpen(action.row);
    } else if (action.kind === "new") {
      applyNew();
    } else {
      await runDuplicate(action.row);
    }
  }

  /** Throws when the playbook wasn't saved; the editor says so too. */
  async function commitDraft(): Promise<void> {
    if (!draft) return;
    if (busyRef.current) throw new Error("Playbooks are still saving. Try again in a moment.");
    busyRef.current = true;
    setBusy(true);
    try {
      const [name, next] = await savePlaybook(draft.text);
      setPage(next);
      setDraft(null);
      setPendingDiscard(null);
      if (!draft.saved) setDescription("");
      ok(`Saved playbook ${name}.`);
    } catch (err) {
      // The editor stays open with the reason.
      setError(errorText(err));
      throw err;
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  function save(event: FormEvent) {
    event.preventDefault();
    commitDraft().catch(() => {});
  }

  // A draft written from a description isn't saved anywhere, edited or not.
  const unsaved = draft !== null && hasUnsavedText(draft.text, draft.saved ? draft.initialText : "");
  useDirtySource("playbooks", unsaved ? `Playbook ${draft.name}` : null, {
    save: commitDraft,
    discard: () => {
      setDraft(null);
      setError(null);
      setPendingDiscard(null);
    },
  });

  async function reset(row: PlaybookRow) {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setConfirmReset(null);
    try {
      setPage(await resetPlaybook(row.id));
      if (draft?.id === row.id) {
        setDraft(null);
        setPendingDiscard(null);
      }
      ok(row.source === "yours" ? `Removed ${row.name}.` : `${row.name} is back to the built-in one.`);
    } catch (err) {
      fail(err);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  function onEditorKeyDown(event: KeyboardEvent<HTMLFormElement>) {
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === "Escape") {
      event.preventDefault();
      requestClose();
    }
  }

  const editorTitle = draft && (draft.saved ? `Edit ${draft.name}` : `New playbook: ${draft.name}`);

  return (
    <div className="playbooks" role="group" aria-label="Playbooks">
      <p className="note">
        {PLAYBOOKS_NOTE}
        {page && (
          <>
            {" "}
            <span className="wb-section-meta" aria-label="Playbook count">
              {page.rows.length} {page.rows.length === 1 ? "playbook" : "playbooks"}
            </span>
          </>
        )}
      </p>
      <div className="playbooks-new-row">
        <button
          ref={newButtonRef}
          type="button"
          className="wb-primary-btn"
          disabled={busy || drafting}
          onClick={openNew}
        >
          New playbook
        </button>
      </div>
      <StatusLine note={note} errorRole="alert" />
      {creating && (
        <NewPlaybookCard
          state={creating}
          description={description}
          onDescription={setDescription}
          onDraft={() => void runDraft()}
          onCancelDraft={cancelDraft}
          onClose={closeNew}
        />
      )}
      {draft && (
        <form
          ref={editorRef}
          className="card playbook-editor"
          aria-label={editorTitle ?? undefined}
          onKeyDown={onEditorKeyDown}
          onSubmit={save}
        >
          <div className="card-title">{editorTitle}</div>
          {!draft.saved && <p className="note">{NEW_DRAFT_NOTE}</p>}
          <p className="note">{EDITOR_NOTE}</p>
          <textarea
            ref={textareaRef}
            aria-label="Playbook TOML"
            className="code"
            rows={18}
            spellCheck={false}
            value={draft.text}
            onChange={(e) => {
              setDraft({ ...draft, text: e.target.value });
              setPendingDiscard(null);
            }}
          />
          {error && <p className="note warn" role="alert">{error}</p>}
          {pendingDiscard && (
            <div ref={discardRef}>
              <ConfirmRow
                question="Discard changes?"
                detail="Your edits to this playbook haven't been saved."
                action="Discard"
                busy={busy}
                onConfirm={() => void confirmDiscard()}
                onCancel={() => {
                  setPendingDiscard(null);
                  textareaRef.current?.focus();
                }}
              />
            </div>
          )}
          <div className="card-buttons">
            <button type="submit" className="wb-primary-btn" disabled={busy}>
              Save
            </button>
            <button type="button" className="quiet" onClick={requestClose}>
              Cancel
            </button>
          </div>
        </form>
      )}
      {page?.problems.map((problem) => (
        <p key={problem} className="note warn">
          Skipped {problem}
        </p>
      ))}
      {page === null && note?.error && (
        <button type="button" className="quiet" onClick={load}>
          Try again
        </button>
      )}
      {page === null && !note && (
        <div className="wb-skel-grid" aria-busy="true">
          <span className="sr-only">Loading playbooks…</span>
          {[0, 1].map((i) => (
            <div key={i} className="wb-skel-card" aria-hidden="true">
              <div className="wb-skel wb-skel--title" />
              <div className="wb-skel" />
              <div className="wb-skel wb-skel--short" />
            </div>
          ))}
        </div>
      )}
      {page && page.rows.length === 0 && (
        <div className="wb-empty-state">
          <p className="empty">No playbooks found in your settings folder yet.</p>
        </div>
      )}
      {page && page.rows.length > 0 && (
        <ul className="rows" aria-label="All playbooks">
          {page.rows.map((row) => {
            const confirming = confirmReset?.id === row.id;
            const verb = row.source === "yours" ? "Remove" : "Reset";
            return (
              <li key={row.id} className="card" aria-label={row.name}>
                <div className="wb-card-head">
                  <div className="card-title">{row.name}</div>
                  <span className={SOURCE_PILL[row.source]}>{SOURCE_LABEL[row.source]}</span>
                </div>
                <p className="card-detail-line">{row.summary}</p>
                <p className="card-detail-line">
                  {row.fits} · {row.steps}
                </p>
                {confirming ? (
                  <ConfirmRow
                    question={row.source === "yours" ? `Remove ${row.name}?` : `Reset ${row.name} to built-in?`}
                    action={verb}
                    busy={busy}
                    onConfirm={() => void reset(row)}
                    onCancel={() => setConfirmReset(null)}
                  />
                ) : (
                  <div className="card-buttons">
                    <button type="button" className="quiet" disabled={busy || drafting} onClick={() => open(row)}>
                      {row.source === "shipped" ? "View / Edit" : "Edit"}
                    </button>
                    <button type="button" className="quiet" disabled={busy || drafting} onClick={() => void duplicate(row)}>
                      Duplicate
                    </button>
                    {row.source !== "shipped" && (
                      <button type="button" className="quiet" disabled={busy || drafting} onClick={() => setConfirmReset(row)}>
                        {verb}
                      </button>
                    )}
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
