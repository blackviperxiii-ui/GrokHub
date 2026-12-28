import { useCallback, useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import {
  duplicatePlaybook,
  getPlaybooks,
  resetPlaybook,
  savePlaybook,
  type PlaybookPage,
  type PlaybookRow,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import { errorText } from "./errorText";
import { ConfirmRow, StatusLine, useNote } from "./ui";
import "./features/workboard/Workboard.css";

export const PLAYBOOKS_NOTE =
  "How the agent works through a task: look first, then safe steps, then risky ones, with a backup, a check and a way back. Risky steps are backed up first where they can be, then run; nothing waits for your OK.";
export const EDITOR_NOTE =
  `Saved in ${PRODUCT_NAME}'s playbooks settings. Steps go look-only, then safe, then risky. A step that deletes, sends, pays, touches sign-ins or can't be undone must be risky, and commands ${PRODUCT_NAME} never runs are refused.`;

type Draft = { id: string; name: string; text: string; initialText: string };
type PendingDiscard =
  | { kind: "close" }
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

  function applyOpen(row: PlaybookRow) {
    setDraft({ id: row.id, name: row.name, text: row.text, initialText: row.text });
    setError(null);
    setPendingDiscard(null);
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
    } else {
      await runDuplicate(action.row);
    }
  }

  async function save(event: FormEvent) {
    event.preventDefault();
    if (!draft || busy || busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const [name, next] = await savePlaybook(draft.text);
      setPage(next);
      setDraft(null);
      setPendingDiscard(null);
      ok(`Saved playbook ${name}.`);
    } catch (err) {
      // The editor stays open with the reason.
      setError(errorText(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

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
      <StatusLine note={note} errorRole="alert" />
      {draft && (
        <form
          ref={editorRef}
          className="card playbook-editor"
          aria-label={`Edit ${draft.name}`}
          onKeyDown={onEditorKeyDown}
          onSubmit={(e) => void save(e)}
        >
          <div className="card-title">Edit {draft.name}</div>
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
                    <button type="button" className="quiet" disabled={busy} onClick={() => open(row)}>
                      {row.source === "shipped" ? "View / Edit" : "Edit"}
                    </button>
                    <button type="button" className="quiet" disabled={busy} onClick={() => void duplicate(row)}>
                      Duplicate
                    </button>
                    {row.source !== "shipped" && (
                      <button type="button" className="quiet" disabled={busy} onClick={() => setConfirmReset(row)}>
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
