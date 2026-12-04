import { useEffect, useState, type FormEvent, type MouseEvent } from "react";
import {
  getMeetings,
  meetingsAct,
  type MeetingHit,
  type MeetingRow,
  type MeetingsPage,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import { Toggle } from "./Toggle";
import { PageShell } from "./LayoutPrimitives";
import { PageHead, StatusLine, useNote } from "./ui";

export const MEETINGS_EMPTY =
  "No past meetings yet. Allow Join and Record, start a meeting, follow notes, and use Talk.";
export const MEETINGS_EMPTY_READY = "No past meetings yet. Start one above and it will show up here.";
export const JOIN_NEEDED = "Allow Join above to start a meeting.";
export const RECORD_NEEDED = "Allow Record above to save notes, Talk and speech lines.";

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

function LineList({ lines }: { lines: MeetingRow["transcript"] }) {
  if (lines.length === 0) return <p className="empty">No transcript lines yet.</p>;
  return (
    <ul className="rows">
      {lines.map((line) => (
        <li key={line.id}>
          <strong>{kindLabel(line.kind)}</strong>
          {line.speaker ? ` · ${line.speaker}` : ""}
          {": "}
          {line.text}
        </li>
      ))}
    </ul>
  );
}

function ActionItemList({ items }: { items: NonNullable<MeetingRow["actionItems"]> }) {
  const [copy, setCopy] = useState<"idle" | "copied" | "failed">("idle");
  if (items.length === 0) {
    return <p className="empty">No action items.</p>;
  }
  const copyText = items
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
          const write = navigator.clipboard?.writeText(copyText);
          if (!write) {
            setCopy("failed");
            return;
          }
          write.then(
            () => setCopy("copied"),
            () => setCopy("failed"),
          );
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

function HitList({ hits }: { hits: MeetingHit[] }) {
  if (hits.length === 0) return null;
  return (
    <ul className="rows" aria-label="Search hits">
      {hits.map((hit) => (
        <li key={`${hit.meetingId}-${hit.lineId}`}>
          <strong>{hit.meetingTitle}</strong>
          {" · "}
          {kindLabel(hit.kind)}
          {hit.speaker ? ` · ${hit.speaker}` : ""}
          {": "}
          {hit.text}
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
  const [attempt, setAttempt] = useState(0);
  const searched = page?.query ?? "";

  useEffect(() => {
    let live = true;
    getMeetings("").then(
      (got) => {
        if (!live) return;
        setPage(got);
        setNotes(got.live?.liveNotes ?? "");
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

  async function run(work: () => Promise<MeetingsPage>, done?: string): Promise<MeetingsPage | null> {
    setBusy(true);
    try {
      const got = await work();
      setPage(got);
      ok(done ?? null);
      return got;
    } catch (err) {
      fail(err);
      await getMeetings(searched).then(setPage, () => {});
      return null;
    } finally {
      setBusy(false);
    }
  }

  async function allowJoin(e: MouseEvent, on: boolean) {
    if (!pointer(e) || busy) return;
    await run(() => meetingsAct({ kind: "setJoin", on }, searched), on ? "Join allowed." : "Join revoked.");
  }

  async function allowRecord(e: MouseEvent, on: boolean) {
    if (!pointer(e) || busy) return;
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
      setNotes("");
    }
  }

  async function saveNotes(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    const got = await run(() => meetingsAct({ kind: "followNotes", notes }, searched), "Notes updated.");
    if (got) setNotes(got.live?.liveNotes ?? notes);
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
    const unsaved = page.consent.record && notes.trim() !== page.live.liveNotes.trim();
    const got = await run(async () => {
      if (unsaved) await meetingsAct({ kind: "followNotes", notes }, searched);
      return meetingsAct({ kind: "end" }, searched);
    }, "Meeting ended.");
    if (got) setNotes("");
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
        <div className="live-meeting" aria-label={`Live: ${page.live.title}`}>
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
                placeholder="Decisions and action items as they land…"
                onChange={(e) => setNotes(e.target.value)}
              />
            </label>
            <button type="submit" disabled={busy || !page.consent.record}>
              Save notes
            </button>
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
          <LineList lines={page.live.transcript} />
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
      {page && <HitList hits={page.hits} />}

      {page === null && !note && <p className="empty">Loading meetings…</p>}
      {page && !page.live && page.past.length === 0 && page.hits.length === 0 && (
        <p className="empty">{page.consent.join && page.consent.record ? MEETINGS_EMPTY_READY : MEETINGS_EMPTY}</p>
      )}
      {page && page.past.length > 0 && (
        <div aria-label="Past meetings">
          <h3>Past</h3>
          {page.past.map((m) => (
            <article key={m.id}>
              <h4>{m.title}</h4>
              <p className="hint">{meetingWhen(m.startedMs, m.endedMs)}</p>
              <LineList lines={m.transcript} />
              <ActionItemList items={m.actionItems ?? []} />
            </article>
          ))}
        </div>
      )}
    </PageShell>
  );
}
