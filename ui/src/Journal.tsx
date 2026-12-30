import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  getJournal,
  journalAct,
  journalAdd,
  journalToBoard,
  journalToMission,
  type JournalAct,
  type JournalMission,
  type JournalPage,
  type JournalQuestion,
} from "./api";
import { newConversationId } from "./Chat";
import { FluidGrid, PageShell } from "./LayoutPrimitives";
import { hasUnsavedText, useDirtySource } from "./features/unsaved/useDirtySource";
import { PageHead, StatusLine, useNote } from "./ui";

export const JOURNAL_EMPTY =
  "No open questions. Add a decision you're weighing and I'll help you test it.";

function normalizeJournal(next: JournalPage | null | undefined): JournalPage {
  return next && Array.isArray(next.active)
    ? { active: next.active, history: Array.isArray(next.history) ? next.history : [] }
    : { active: [], history: [] };
}

function takesOptions(q: JournalQuestion): boolean {
  return q.options.length < 5 && q.status !== "Deferred";
}

/** The cabin's decision journal, from the same file. `onMission` puts the
 * mission's first message in its chat; nothing is sent until you send it.
 * `onOpenChat` opens a finished question's mission chat as History does. */
export function Journal({
  onMission,
  onOpenChat,
}: {
  onMission: (mission: JournalMission) => void;
  onOpenChat?: (conversationId: string) => void;
}) {
  const [page, setPage] = useState<JournalPage | null>(null);
  const [question, setQuestion] = useState("");
  const [options, setOptions] = useState<Record<string, string>>({});
  const { note, ok, fail } = useNote();
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const seqRef = useRef(0);

  const load = useCallback(() => {
    const seq = ++seqRef.current;
    getJournal().then(
      (next) => {
        if (seq !== seqRef.current) return;
        setPage(normalizeJournal(next));
        ok(null);
      },
      (err) => {
        if (seq === seqRef.current) fail(err);
      },
    );
  }, [ok, fail]);

  useEffect(load, [load]);

  /** Throws when the change wasn't saved; the page's note says so too. */
  async function commit(work: () => Promise<JournalPage>, done?: string): Promise<void> {
    if (busyRef.current) throw new Error("The journal is still saving. Try again in a moment.");
    busyRef.current = true;
    const seq = ++seqRef.current;
    setBusy(true);
    try {
      const next = normalizeJournal(await work());
      if (seq === seqRef.current) {
        setPage(next);
        ok(done ?? null);
      }
    } catch (err) {
      if (seq === seqRef.current) fail(err);
      // The cabin may have changed it; show what the file holds now.
      await getJournal().then(
        (next) => {
          if (seq === seqRef.current) setPage(normalizeJournal(next));
        },
        () => {},
      );
      throw err;
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  function run(work: () => Promise<JournalPage>, done?: string): Promise<boolean> {
    return commit(work, done).then(
      () => true,
      () => false,
    );
  }

  /** Option boxes on screen with words in them. */
  const unsavedOptions = (page?.active ?? []).filter(
    (q) => takesOptions(q) && hasUnsavedText(options[q.id] ?? ""),
  );
  const unsaved = [
    ...(hasUnsavedText(question) ? ["Journal question"] : []),
    ...(unsavedOptions.length > 0 ? ["Journal option"] : []),
  ];
  useDirtySource("journal", unsaved.length > 0 ? unsaved.join(", ") : null, {
    save: async () => {
      if (hasUnsavedText(question)) {
        await commit(() => journalAdd(question), "Added.");
        setQuestion("");
      }
      for (const q of unsavedOptions) {
        const label = options[q.id].trim();
        await commit(() => journalAct(q.id, { kind: "addOption", label }));
        setOptions((now) => ({ ...now, [q.id]: "" }));
      }
    },
    discard: () => {
      setQuestion("");
      setOptions({});
    },
  });

  async function add(event: FormEvent) {
    event.preventDefault();
    if (!question.trim() || busy || busyRef.current) return;
    if (await run(() => journalAdd(question), "Added.")) setQuestion("");
  }

  async function act(q: JournalQuestion, what: JournalAct, done?: string) {
    return run(() => journalAct(q.id, what), done);
  }

  async function addOption(event: FormEvent, q: JournalQuestion) {
    event.preventDefault();
    const label = (options[q.id] ?? "").trim();
    if (!label || busy || busyRef.current) return;
    if (await act(q, { kind: "addOption", label })) {
      setOptions((now) => ({ ...now, [q.id]: "" }));
    }
  }

  async function mission(q: JournalQuestion) {
    if (busyRef.current) return;
    busyRef.current = true;
    const seq = ++seqRef.current;
    setBusy(true);
    try {
      const started = await journalToMission(q.id, q.mission ?? newConversationId());
      onMission(started);
    } catch (err) {
      if (seq === seqRef.current) fail(err);
    } finally {
      await getJournal().then(
        (next) => {
          if (seq === seqRef.current) setPage(normalizeJournal(next));
        },
        () => {},
      );
      busyRef.current = false;
      setBusy(false);
    }
  }

  function boardButton(q: JournalQuestion) {
    return q.boardId ? (
      <button type="button" disabled>
        On board
      </button>
    ) : (
      <button
        type="button"
        disabled={busy}
        onClick={() => void run(() => journalToBoard(q.id), "Added to the Workboard.")}
      >
        To Workboard
      </button>
    );
  }

  function leaningLabel(q: JournalQuestion) {
    return q.options.find((o) => o.id === q.leaning)?.label ?? null;
  }

  return (
    <PageShell className="journal" aria-label="Journal">
      <PageHead title="Journal" />
      <form className="journal-add" onSubmit={(e) => void add(e)}>
        <label>
          A decision you're weighing
          <input
            value={question}
            placeholder="Should we ship the beta this week?"
            onChange={(e) => setQuestion(e.target.value)}
          />
        </label>
        <button type="submit" disabled={busy || !question.trim()}>
          Add question
        </button>
      </form>
      <StatusLine note={note} />
      {page === null && !note && <p className="empty">Loading the journal…</p>}
      {page === null && note?.error && (
        <div className="card-buttons">
          <button type="button" onClick={load}>
            Try again
          </button>
        </div>
      )}
      {page?.active.length === 0 && <p className="empty">{JOURNAL_EMPTY}</p>}
      {page && page.active.length > 0 && (
        <FluidGrid as="ul" className="rows" minItemWidth="360px">
          {page.active.map((q) => (
            <li key={q.id} className="card question" aria-label={q.question}>
              <div className="card-status">
                {q.status}
                {leaningLabel(q) && ` · leaning ${leaningLabel(q)}`}
              </div>
              <div className="card-title">{q.question}</div>
              {q.options.length > 0 && (
                <div className="choices" role="group" aria-label={`Options for ${q.question}`}>
                  {q.options.map((o) => (
                    <span key={o.id} className="choice">
                      <button
                        type="button"
                        aria-pressed={q.leaning === o.id}
                        title="Lean to this option"
                        disabled={busy}
                        onClick={() => void act(q, { kind: "lean", optionId: o.id })}
                      >
                        {o.label}
                      </button>
                      {q.options.length > 1 && q.status !== "Deferred" && (
                        <button
                          type="button"
                          className="quiet"
                          aria-label={`Remove option ${o.label}`}
                          title="Remove this option"
                          disabled={busy}
                          onClick={() =>
                            void act(q, { kind: "removeOption", optionId: o.id }, "Option removed.")
                          }
                        >
                          ×
                        </button>
                      )}
                    </span>
                  ))}
                </div>
              )}
              {takesOptions(q) && (
                <form className="journal-option" onSubmit={(e) => void addOption(e, q)}>
                  <input
                    aria-label="New option"
                    placeholder="Another option"
                    value={options[q.id] ?? ""}
                    onChange={(e) => setOptions((now) => ({ ...now, [q.id]: e.target.value }))}
                  />
                  <button type="submit" disabled={busy || !(options[q.id] ?? "").trim()}>
                    Add option
                  </button>
                </form>
              )}
              <div className="card-buttons">
                {q.status === "Deferred" ? (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void act(q, { kind: "reopen" })}
                  >
                    Reopen
                  </button>
                ) : (
                  <>
                    <button type="button" disabled={busy} onClick={() => void mission(q)}>
                      {q.mission ? "Back to mission" : "To mission"}
                    </button>
                    <button
                      type="button"
                      disabled={busy || q.leaning === null}
                      title={q.leaning === null ? "Lean to an option first" : undefined}
                      onClick={() =>
                        void act(
                          q,
                          { kind: "decide", optionId: q.leaning },
                          `Decided: ${leaningLabel(q)}.`,
                        )
                      }
                    >
                      {leaningLabel(q) ? `Decide on ${leaningLabel(q)}` : "Decide"}
                    </button>
                    {boardButton(q)}
                    <button
                      type="button"
                      className="quiet"
                      disabled={busy}
                      onClick={() => void act(q, { kind: "defer" }, "Deferred.")}
                    >
                      Defer
                    </button>
                  </>
                )}
                <button
                  type="button"
                  className="quiet"
                  disabled={busy}
                  onClick={() => void act(q, { kind: "abandon" }, "Abandoned.")}
                >
                  Abandon
                </button>
              </div>
            </li>
          ))}
        </FluidGrid>
      )}
      {page && page.history.length > 0 && (
        <details className="journal-history">
          <summary>History ({page.history.length})</summary>
          <FluidGrid as="ul" className="rows" minItemWidth="360px">
            {page.history.map((q) => (
              <li key={q.id} className="card question done" aria-label={q.question}>
                <div className="card-status">
                  {q.status}
                  {q.chosen && ` · ${q.chosen}`}
                </div>
                <div className="card-title">{q.question}</div>
                <div className="card-buttons">
                  {q.mission && onOpenChat && (
                    <button type="button" disabled={busy} onClick={() => onOpenChat(q.mission!)}>
                      Open mission
                    </button>
                  )}
                  {q.status === "Decided" && boardButton(q)}
                  {q.status === "Abandoned" && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void act(q, { kind: "reopen" }, "Reopened.")}
                    >
                      Reopen
                    </button>
                  )}
                </div>
              </li>
            ))}
          </FluidGrid>
        </details>
      )}
    </PageShell>
  );
}
