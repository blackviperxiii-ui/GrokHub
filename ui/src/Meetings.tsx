import { useCallback, useEffect, useId, useRef, useState, type FormEvent, type MouseEvent } from "react";
import {
  getMeetings,
  meetingsAct,
  type MeetingHit,
  type MeetingRow,
  type MeetingsPage,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import { copyText } from "./features/clipboard/copyText";
import { setDirtySource } from "./features/code/editorDirty";
import { Toggle } from "./Toggle";
import { PageShell } from "./LayoutPrimitives";
import { PageHead, StatusLine, useNote } from "./ui";

export const MEETINGS_EMPTY =
  "No past meetings yet. Allow Join and Record, start a meeting, follow notes, and use Talk.";
export const MEETINGS_EMPTY_READY = "No past meetings yet. Start one above and it will show up here.";
export const JOIN_NEEDED = "Allow Join above to start a meeting.";
export const RECORD_NEEDED = "Allow Record above to save notes, Talk and speech lines.";
export const NOTES_READONLY_HINT = "Notes are read-only while Record is off.";
export const NOTES_AUTOSAVE_MS = 2000;
export const MEETINGS_CLOSE_LABEL = "Meeting notes";
const MEETINGS_CLOSE_SOURCE = "meetings";

export const JOIN_HINT =
  `Off until you allow it. Lets you start a meeting session in ${PRODUCT_NAME}. Nothing joins Meet, Zoom, or Teams for you.`;

export const RECORD_HINT =
  "Off until you allow it. Keeps a transcript of notes, Talk turns, and speech lines you save. Explicit consent before any recording.";

export const REDACT_PII_TITLE = "Redact PII in transcripts";
export const REDACT_PII_HINT =
  "Off by default. When on, emails, phone numbers, card numbers and addresses in notes, Talk and speech lines are masked before they are saved.";

/** Allow counts only from the pointer: Enter or Space on a focused Allow does nothing. */
function pointer(e: MouseEvent) {
  return e.detail > 0;
}

function kindLabel(kind: string): string {
  switch (kind) {
    case "note":
      return "Note";
    case "talk":
      return "Talk";
    case "speech":
      return "Speech";
    default:
      return kind;
  }
}

function when(ms: number): string {
  return new Date(ms).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

/** "Dec 1, 2026, 12:00 PM · 45 min"; a meeting with no end time shows only the start. */
export function meetingWhen(startedMs: number, endedMs: number | null): string {
  if (endedMs == null || endedMs < startedMs) return when(startedMs);
  const mins = Math.round((endedMs - startedMs) / 60000);
  return `${when(startedMs)} · ${mins < 1 ? "under a minute" : `${mins} min`}`;
}

export function actionCountLabel(count: number): string {
  return count === 1 ? "1 action" : `${count} actions`;
}

function LineList({
  lines,
  highlightedLineId,
  setLineRef,
}: {
  lines: MeetingRow["transcript"];
  highlightedLineId?: string | null;
  setLineRef?: (lineId: string, el: HTMLLIElement | null) => void;
}) {
  if (lines.length === 0) return <p className="empty">No transcript lines yet.</p>;
  return (
    <ul className="rows">
      {lines.map((line) => {
        const hit = highlightedLineId === line.id;
        return (
          <li
            key={line.id}
            ref={setLineRef ? (el) => setLineRef(line.id, el) : undefined}
            aria-current={hit ? "location" : undefined}
            style={
              hit
                ? {
                    background: "var(--hover)",
                    borderRadius: "var(--radius-sm)",
                    padding: "4px 8px",
                  }
                : undefined
            }
          >
            <strong>{kindLabel(line.kind)}</strong>
            {line.speaker ? ` · ${line.speaker}` : ""}
            {": "}
            {line.text}
          </li>
        );
      })}
    </ul>
  );
}

function ActionItemList({ items }: { items: NonNullable<MeetingRow["actionItems"]> }) {
  const [copy, setCopy] = useState<"idle" | "copied" | "failed">("idle");
  if (items.length === 0) {
    return <p className="empty">No action items.</p>;
  }
  const lines = items
    .map((item) => {
      const due = item.due ? `, due ${item.due}` : "";
      return `${item.owner}: ${item.action}${due}`;
    })
    .join("\n");
  return (
    <div>
      <ul className="rows" aria-label="Action items">
        {items.map((item, i) => (
          <li key={`${item.owner}-${item.action}-${i}`}>
            <strong>{item.owner}</strong>
            {": "}
            {item.action}
            {item.due ? ` · due ${item.due}` : ""}
          </li>
        ))}
      </ul>
      <button
        type="button"
        onClick={() => {
          void copyText(lines).then((ok) => setCopy(ok ? "copied" : "failed"));
        }}
      >
        Copy action items
      </button>
      {copy !== "idle" && (
        <span className="hint" role="status">
          {copy === "copied" ? " Copied." : " Could not copy."}
        </span>
      )}
    </div>
  );
}

function HitList({ hits, onSelect }: { hits: MeetingHit[]; onSelect: (hit: MeetingHit) => void }) {
  if (hits.length === 0) return null;
  return (
    <ul className="rows" aria-label="Search hits">
      {hits.map((hit) => (
        <li key={`${hit.meetingId}-${hit.lineId}`}>
          <button
            type="button"
            className="quiet"
            style={{ textAlign: "left", width: "100%" }}
            onClick={() => onSelect(hit)}
          >
            <strong>{hit.meetingTitle}</strong>
            {" · "}
            {kindLabel(hit.kind)}
            {hit.speaker ? ` · ${hit.speaker}` : ""}
            {": "}
            {hit.text}
          </button>
        </li>
      ))}
    </ul>
  );
}

/** Live meetings, in-meeting Talk, followable notes, and transcript search.
 * Join and Record stay off until a pointer Allow. */
export function Meetings() {
  const [page, setPage] = useState<MeetingsPage | null>(null);
  const [title, setTitle] = useState("");
  const [notes, setNotes] = useState("");
  const [talk, setTalk] = useState("");
  const [speechWho, setSpeechWho] = useState("");
  const [speechText, setSpeechText] = useState("");
  const [query, setQuery] = useState("");
  const { note, ok, fail } = useNote();
  const [busy, setBusy] = useState(false);
  const [autosaving, setAutosaving] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [expandedIds, setExpandedIds] = useState<Set<string>>(() => new Set());
  const [jumpTarget, setJumpTarget] = useState<{ meetingId: string; lineId: string; seq: number } | null>(null);
  const notesHintId = useId();
  const searched = page?.query ?? "";
  const hasUnsavedNotes = Boolean(
    page?.live && page.consent.record && notes.trim() !== page.live.liveNotes.trim(),
  );

  const pageRef = useRef<MeetingsPage | null>(page);
  const notesRef = useRef(notes);
  const searchedRef = useRef(searched);
  const autosaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const autosaveInFlightRef = useRef<Promise<MeetingsPage | null> | null>(null);
  const failedNotesRef = useRef<string | null>(null);
  const mountedRef = useRef(true);
  const liveMeetingRef = useRef<HTMLDivElement | null>(null);
  const pastMeetingRefs = useRef<Map<string, HTMLDetailsElement>>(new Map());
  const lineRefs = useRef<Map<string, HTMLLIElement>>(new Map());

  const setLineRef = useCallback((lineId: string, el: HTMLLIElement | null) => {
    if (el) lineRefs.current.set(lineId, el);
    else lineRefs.current.delete(lineId);
  }, []);

  useEffect(() => {
    if (!jumpTarget) return;
    const meetingEl =
      pageRef.current?.live?.id === jumpTarget.meetingId
        ? liveMeetingRef.current
        : pastMeetingRefs.current.get(jumpTarget.meetingId);
    const lineEl = lineRefs.current.get(jumpTarget.lineId);
    if (lineEl) {
      lineEl.scrollIntoView?.({ behavior: "smooth", block: "nearest" });
    } else {
      meetingEl?.scrollIntoView?.({ behavior: "smooth", block: "nearest" });
    }
  }, [jumpTarget]);

  const clearAutosaveTimer = useCallback(() => {
    if (autosaveTimerRef.current !== null) {
      clearTimeout(autosaveTimerRef.current);
      autosaveTimerRef.current = null;
    }
  }, []);

  useEffect(() => {
    pageRef.current = page;
    notesRef.current = notes;
    searchedRef.current = searched;
  }, [page, notes, searched]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      clearAutosaveTimer();
      setDirtySource(MEETINGS_CLOSE_SOURCE, null, null);
    };
  }, [clearAutosaveTimer]);

  useEffect(() => {
    let live = true;
    getMeetings("").then(
      (got) => {
        if (!live) return;
        const loadedNotes = got.live?.liveNotes ?? "";
        pageRef.current = got;
        notesRef.current = loadedNotes;
        setPage(got);
        setNotes(loadedNotes);
        setQuery(got.query);
        ok(null);
      },
      (err) => {
        if (live) fail(err);
      },
    );
    return () => {
      live = false;
    };
  }, [fail, ok, attempt]);

  const saveLiveNotes = useCallback(
    async (snapshot: string, querySnapshot: string, doneMessage: string): Promise<MeetingsPage | null> => {
      const request = meetingsAct({ kind: "followNotes", notes: snapshot }, querySnapshot).then(
        (got) => {
          if (!mountedRef.current) return got;
          pageRef.current = got;
          setPage(got);
          failedNotesRef.current = null;
          // Apply server-normalized/redacted text only when no newer edits arrived while saving.
          if (got.live && notesRef.current === snapshot && got.live.liveNotes !== snapshot.trim()) {
            notesRef.current = got.live.liveNotes;
            setNotes(got.live.liveNotes);
          }
          const stillUnsaved = Boolean(
            got.live &&
              got.consent.record &&
              notesRef.current.trim() !== got.live.liveNotes.trim(),
          );
          if (!stillUnsaved) {
            setDirtySource(MEETINGS_CLOSE_SOURCE, null);
          }
          ok(doneMessage);
          return got;
        },
        (err) => {
          if (!mountedRef.current) return null;
          failedNotesRef.current = snapshot;
          fail(err);
          return null;
        },
      );
      autosaveInFlightRef.current = request;
      try {
        return await request;
      } finally {
        if (autosaveInFlightRef.current === request) {
          autosaveInFlightRef.current = null;
        }
      }
    },
    [fail, ok],
  );

  const flushSaveNotes = useCallback(async (): Promise<void> => {
    clearAutosaveTimer();
    failedNotesRef.current = null;
    if (autosaveInFlightRef.current) {
      await autosaveInFlightRef.current;
    }
    const current = pageRef.current;
    if (!current?.live || !current.consent.record) {
      setDirtySource(MEETINGS_CLOSE_SOURCE, null);
      return;
    }
    if (notesRef.current.trim() === current.live.liveNotes.trim()) {
      setDirtySource(MEETINGS_CLOSE_SOURCE, null);
      return;
    }
    await saveLiveNotes(notesRef.current, searchedRef.current, "Notes updated.");
  }, [clearAutosaveTimer, saveLiveNotes]);

  useEffect(() => {
    if (!hasUnsavedNotes) {
      setDirtySource(MEETINGS_CLOSE_SOURCE, null);
      return;
    }
    setDirtySource(MEETINGS_CLOSE_SOURCE, MEETINGS_CLOSE_LABEL, {
      save: flushSaveNotes,
      discard: () => {
        clearAutosaveTimer();
        const saved = pageRef.current?.live?.liveNotes ?? "";
        notesRef.current = saved;
        failedNotesRef.current = null;
        setNotes(saved);
        setDirtySource(MEETINGS_CLOSE_SOURCE, null);
      },
    });
  }, [hasUnsavedNotes, flushSaveNotes, clearAutosaveTimer]);

  useEffect(() => {
    clearAutosaveTimer();
    if (!page?.live || !page.consent.record || busy || autosaving || !hasUnsavedNotes) return;
    if (failedNotesRef.current === notes) return;

    const snapshot = notes;
    const querySnapshot = searched;
    autosaveTimerRef.current = setTimeout(() => {
      autosaveTimerRef.current = null;
      setAutosaving(true);
      void saveLiveNotes(snapshot, querySnapshot, "Notes autosaved.").finally(() => {
        if (mountedRef.current) setAutosaving(false);
      });
    }, NOTES_AUTOSAVE_MS);

    return () => {
      clearAutosaveTimer();
    };
  }, [page?.live, page?.consent.record, busy, autosaving, hasUnsavedNotes, notes, searched, clearAutosaveTimer, saveLiveNotes]);

  async function run(work: () => Promise<MeetingsPage>, done?: string): Promise<MeetingsPage | null> {
    setBusy(true);
    try {
      const got = await work();
      pageRef.current = got;
      setPage(got);
      ok(done ?? null);
      return got;
    } catch (err) {
      fail(err);
      await getMeetings(searched).then(
        (got) => {
          pageRef.current = got;
          setPage(got);
        },
        () => {},
      );
      return null;
    } finally {
      setBusy(false);
    }
  }

  async function allowJoin(e: MouseEvent, on: boolean) {
    if ((on && !pointer(e)) || busy) return;
    await run(() => meetingsAct({ kind: "setJoin", on }, searched), on ? "Join allowed." : "Join revoked.");
  }

  async function allowRecord(e: MouseEvent, on: boolean) {
    if ((on && !pointer(e)) || busy) return;
    if (!on) clearAutosaveTimer();
    await run(
      () => meetingsAct({ kind: "setRecord", on }, searched),
      on ? "Record allowed." : "Record revoked.",
    );
  }

  async function setRedactPii(on: boolean) {
    if (busy) return;
    await run(
      () => meetingsAct({ kind: "setRedactPii", on }, searched),
      on ? "PII redaction on." : "PII redaction off.",
    );
  }

  async function start(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    if (await run(() => meetingsAct({ kind: "start", title }, searched), "Meeting live.")) {
      setTitle("");
      notesRef.current = "";
      failedNotesRef.current = null;
      setNotes("");
    }
  }

  async function saveNotes(event: FormEvent) {
    event.preventDefault();
    if (busy || !page?.consent.record) return;
    clearAutosaveTimer();
    failedNotesRef.current = null;
    const got = await run(async () => {
      if (autosaveInFlightRef.current) await autosaveInFlightRef.current;
      return meetingsAct({ kind: "followNotes", notes: notesRef.current }, searched);
    }, "Notes updated.");
    if (got) {
      const saved = got.live?.liveNotes ?? notesRef.current;
      notesRef.current = saved;
      setNotes(saved);
      setDirtySource(MEETINGS_CLOSE_SOURCE, null);
    }
  }

  async function sendTalk(event: FormEvent) {
    event.preventDefault();
    if (!talk.trim() || busy) return;
    if (await run(() => meetingsAct({ kind: "talk", text: talk }, searched), "Talk saved.")) {
      setTalk("");
    }
  }

  async function addSpeech(event: FormEvent) {
    event.preventDefault();
    if (!speechText.trim() || busy) return;
    if (
      await run(
        () => meetingsAct({ kind: "speech", speaker: speechWho, text: speechText }, searched),
        "Speech saved.",
      )
    ) {
      setSpeechText("");
    }
  }

  async function endMeeting() {
    if (busy || !page?.live) return;
    clearAutosaveTimer();
    failedNotesRef.current = null;
    const got = await run(async () => {
      if (autosaveInFlightRef.current) await autosaveInFlightRef.current;
      const current = pageRef.current;
      const unsaved = Boolean(
        current?.live &&
          current.consent.record &&
          notesRef.current.trim() !== current.live.liveNotes.trim(),
      );
      if (unsaved) await meetingsAct({ kind: "followNotes", notes: notesRef.current }, searched);
      return meetingsAct({ kind: "end" }, searched);
    }, "Meeting ended.");
    if (got) {
      notesRef.current = "";
      setNotes("");
      setDirtySource(MEETINGS_CLOSE_SOURCE, null);
    }
  }

  async function search(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    await run(() => meetingsAct({ kind: "search", query }, query));
  }

  function editQuery(value: string) {
    setQuery(value);
    if (!value.trim()) {
      setPage((p) => (p && (p.hits.length > 0 || p.query) ? { ...p, hits: [], query: "" } : p));
    }
  }

  function selectHit(hit: MeetingHit) {
    setExpandedIds((prev) => {
      if (prev.has(hit.meetingId)) return prev;
      const next = new Set(prev);
      next.add(hit.meetingId);
      return next;
    });
    setJumpTarget((prev) => ({
      meetingId: hit.meetingId,
      lineId: hit.lineId,
      seq: (prev?.seq ?? 0) + 1,
    }));
  }

  const loaded = page !== null;

  return (
    <PageShell className="meetings journal" aria-label="Meetings">
      <PageHead title="Meetings">
        Live notes and Talk during a call. Transcripts stay on this computer, and you can search them after.
      </PageHead>

      <div className="rows" role="group" aria-label="Privacy and consent">
        <div className="consent-row" style={{ display: "flex", gap: 12, alignItems: "center", flexWrap: "wrap" }}>
          <div style={{ flex: "1 1 220px" }}>
            <strong>Join</strong>
            <p className="hint" style={{ margin: 0 }}>
              {JOIN_HINT}
            </p>
          </div>
          {page?.consent.join ? (
            <button type="button" disabled={busy} onClick={(e) => void allowJoin(e, false)}>
              Revoke
            </button>
          ) : (
            <button type="button" disabled={busy || !loaded} onClick={(e) => void allowJoin(e, true)}>
              Allow
            </button>
          )}
        </div>
        <div className="consent-row" style={{ display: "flex", gap: 12, alignItems: "center", flexWrap: "wrap" }}>
          <div style={{ flex: "1 1 220px" }}>
            <strong>Record</strong>
            <p className="hint" style={{ margin: 0 }}>
              {RECORD_HINT}
            </p>
          </div>
          {page?.consent.record ? (
            <button type="button" disabled={busy} onClick={(e) => void allowRecord(e, false)}>
              Revoke
            </button>
          ) : (
            <button type="button" disabled={busy || !loaded} onClick={(e) => void allowRecord(e, true)}>
              Allow
            </button>
          )}
        </div>
        <div className="consent-row">
          <Toggle
            checked={page?.consent.redactPii ?? false}
            disabled={busy || page == null}
            onChange={(on) => void setRedactPii(on)}
          >
            {REDACT_PII_TITLE}
          </Toggle>
          <p className="hint" style={{ margin: 0 }}>
            {REDACT_PII_HINT}
          </p>
        </div>
      </div>

      <StatusLine note={note} />
      {page === null && note?.error && (
        <button type="button" onClick={() => setAttempt((n) => n + 1)}>
          Try again
        </button>
      )}

      {!page?.live && (
        <form className="journal-add" onSubmit={(e) => void start(e)}>
          <label>
            Meeting title
            <input
              value={title}
              placeholder="Weekly standup"
              onChange={(e) => setTitle(e.target.value)}
            />
          </label>
          <button type="submit" disabled={busy || !page?.consent.join}>
            Start meeting
          </button>
          {page && !page.consent.join && <p className="hint">{JOIN_NEEDED}</p>}
        </form>
      )}

      {page?.live && (
        <div ref={liveMeetingRef} className="live-meeting" aria-label={`Live: ${page.live.title}`}>
          <h3>
            Live · {page.live.title}
          </h3>
          {!page.consent.record && <p className="hint">{RECORD_NEEDED}</p>}
          <form className="journal-add" onSubmit={(e) => void saveNotes(e)}>
            <label>
              Live notes
              <textarea
                value={notes}
                rows={4}
                readOnly={!page.consent.record}
                aria-describedby={!page.consent.record ? notesHintId : undefined}
                placeholder="Decisions and action items as they land…"
                onChange={(e) => {
                  if (!page.consent.record) return;
                  const next = e.target.value;
                  failedNotesRef.current = null;
                  notesRef.current = next;
                  setNotes(next);
                }}
              />
            </label>
            <button type="submit" disabled={busy || autosaving || !page.consent.record}>
              Save notes
            </button>
            {!page.consent.record && (
              <p id={notesHintId} className="hint">
                {NOTES_READONLY_HINT}
              </p>
            )}
            {page.consent.record && autosaving && (
              <span className="hint" role="status">
                Saving…
              </span>
            )}
            {page.consent.record && !autosaving && hasUnsavedNotes && (
              <span className="hint">Unsaved changes</span>
            )}
          </form>
          <form className="journal-add" onSubmit={(e) => void sendTalk(e)}>
            <label>
              In-meeting Talk
              <input
                value={talk}
                placeholder={`Ask ${PRODUCT_NAME} during the meeting…`}
                onChange={(e) => setTalk(e.target.value)}
              />
            </label>
            <button type="submit" disabled={busy || !talk.trim() || !page.consent.record}>
              Talk
            </button>
          </form>
          <form className="journal-add" onSubmit={(e) => void addSpeech(e)}>
            <label>
              Speaker
              <input
                value={speechWho}
                placeholder="Name"
                onChange={(e) => setSpeechWho(e.target.value)}
              />
            </label>
            <label>
              Speech line
              <input
                value={speechText}
                placeholder="What they said"
                onChange={(e) => setSpeechText(e.target.value)}
              />
            </label>
            <button type="submit" disabled={busy || !speechText.trim() || !page.consent.record}>
              Add speech
            </button>
          </form>
          <LineList
            lines={page.live.transcript}
            highlightedLineId={jumpTarget?.lineId ?? null}
            setLineRef={setLineRef}
          />
          <button type="button" disabled={busy} onClick={() => void endMeeting()}>
            End meeting
          </button>
        </div>
      )}

      <form className="journal-add" onSubmit={(e) => void search(e)}>
        <label>
          Search transcripts
          <input
            value={query}
            placeholder="Find a decision, name, or phrase"
            onChange={(e) => editQuery(e.target.value)}
          />
        </label>
        <button type="submit" disabled={busy || !query.trim()}>
          Search
        </button>
      </form>
      {page && searched.trim() && page.hits.length === 0 && (
        <p className="empty">No matches for “{searched.trim()}”.</p>
      )}
      {page && <HitList hits={page.hits} onSelect={selectHit} />}

      {page === null && !note && <p className="empty">Loading meetings…</p>}
      {page && !page.live && page.past.length === 0 && page.hits.length === 0 && (
        <p className="empty">{page.consent.join && page.consent.record ? MEETINGS_EMPTY_READY : MEETINGS_EMPTY}</p>
      )}
      {page && page.past.length > 0 && (
        <div aria-label="Past meetings" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
          <h3>Past</h3>
          {page.past.map((m) => {
            const actionItems = m.actionItems ?? [];
            const isOpen = expandedIds.has(m.id);
            return (
              <details
                key={m.id}
                ref={(el) => {
                  if (el) pastMeetingRefs.current.set(m.id, el);
                  else pastMeetingRefs.current.delete(m.id);
                }}
                open={isOpen}
                onToggle={(e) => {
                  const nextOpen = e.currentTarget.open;
                  setExpandedIds((prev) => {
                    if (prev.has(m.id) === nextOpen) return prev;
                    const next = new Set(prev);
                    if (nextOpen) next.add(m.id);
                    else next.delete(m.id);
                    return next;
                  });
                }}
                style={{
                  border: "1px solid var(--border)",
                  borderRadius: "var(--radius-sm)",
                  padding: "8px 12px",
                  background: "var(--panel)",
                }}
              >
                <summary style={{ cursor: "pointer" }}>
                  <strong>{m.title}</strong>
                  {" · "}
                  <span className="hint">{meetingWhen(m.startedMs, m.endedMs)}</span>
                  {" · "}
                  <span className="hint">{actionCountLabel(actionItems.length)}</span>
                </summary>
                <div style={{ paddingTop: 8 }}>
                  <LineList
                    lines={m.transcript}
                    highlightedLineId={jumpTarget?.lineId ?? null}
                    setLineRef={setLineRef}
                  />
                  <ActionItemList items={actionItems} />
                </div>
              </details>
            );
          })}
        </div>
      )}
    </PageShell>
  );
}
