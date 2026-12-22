import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent, type MouseEvent } from "react";
import {
  getSessionsBoard,
  sessionsBoardPin,
  sessionsBoardReshape,
  sessionsBoardStamp,
  type SessionsBoardPage,
  type SessionsFilter,
  type SessionsTile,
} from "./api";
import { openExternal } from "./external";
import { errorText } from "./errorText";
import { ErrorCard } from "./features/page-boundary/ErrorCard";
import { startPoll } from "./features/poll/startPoll";
import "./features/code/Code.css";

export const SESSIONS_EMPTY =
  "No conversations match this board yet. Chats from the last 72 hours land here by rules and pins.";
export const SESSIONS_FILTERED_EMPTY = "No conversations match these filters.";
export const SESSIONS_HELP =
  "Chats from the last 72 hours are sorted here automatically. Pin a chat to a column, filter the list, or describe how you want columns organized.";
export const STAMP_EVERY_MS = 3000;

function formatPrLabel(url: string, state: string): string {
  const num = url.match(/\/pull\/(\d+)/)?.[1];
  return num ? `PR #${num} · ${state}` : `PR · ${state}`;
}

const FILTERS: { id: SessionsFilter; label: string }[] = [
  { id: "everyone", label: "Everyone" },
  { id: "involvingMe", label: "Involving me" },
];

const RUN_LABEL: Record<string, string> = {
  waiting: "Needs input",
  failed: "Stuck",
  running: "Working",
  idle: "Idle",
};

export function SessionsBoard({ onOpenChat }: { onOpenChat: (id: string) => void }) {
  const [page, setPage] = useState<SessionsBoardPage | null>(null);
  const pageRef = useRef<SessionsBoardPage | null>(null);
  const [filter, setFilter] = useState<SessionsFilter>("everyone");
  const [query, setQuery] = useState("");
  // The query the board shows; typed text counts only once applied.
  const [applied, setApplied] = useState("");
  const [agent, setAgent] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const reqIdRef = useRef(0);

  function applyPage(next: SessionsBoardPage) {
    pageRef.current = next;
    setPage(next);
  }

  function refresh(nextFilter = filter, nextQuery = applied) {
    const id = ++reqIdRef.current;
    return getSessionsBoard(nextFilter, nextQuery).then(
      (next) => {
        if (id !== reqIdRef.current) return;
        applyPage(next);
        setLoadError(null);
        setNote(null);
        setLoading(false);
      },
      (err) => {
        if (id !== reqIdRef.current) return;
        const msg = errorText(err);
        if (!pageRef.current) setLoadError(msg);
        else setNote(msg);
        setLoading(false);
      },
    );
  }

  useEffect(() => {
    let cancelled = false;
    const id = ++reqIdRef.current;
    getSessionsBoard(filter, applied)
      .then(
        (next) => {
          if (cancelled || id !== reqIdRef.current) return;
          applyPage(next);
          setLoadError(null);
        },
        (err) => {
          if (cancelled || id !== reqIdRef.current) return;
          setLoadError(errorText(err));
        },
      )
      .finally(() => {
        if (!cancelled && id === reqIdRef.current) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
    // First open only — filter/query changes go through Apply / filter buttons.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  function retryLoad() {
    setLoading(true);
    setLoadError(null);
    void refresh(filter, applied);
  }

  const stamp = page?.stamp;
  useEffect(() => {
    if (stamp === undefined) return;
    let cancelled = false;
    const stop = startPoll(() => {
      if (busyRef.current) return;
      const id = reqIdRef.current;
      sessionsBoardStamp().then(
        (current) => {
          if (cancelled || busyRef.current || id !== reqIdRef.current || current === stamp) return;
          getSessionsBoard(filter, applied).then(
            (next) => {
              if (!cancelled && !busyRef.current && id === reqIdRef.current) applyPage(next);
            },
            () => {},
          );
        },
        () => {},
      );
    }, { intervalMs: STAMP_EVERY_MS });
    return () => {
      cancelled = true;
      stop();
    };
  }, [stamp, filter, applied]);

  async function applyFilter(next: SessionsFilter) {
    if (busyRef.current) return;
    busyRef.current = true;
    setFilter(next);
    setBusy(true);
    try {
      await refresh(next, applied);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function applyQuery(event: FormEvent) {
    event.preventDefault();
    if (busyRef.current) return;
    busyRef.current = true;
    setApplied(query);
    setBusy(true);
    try {
      await refresh(filter, query);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function clearQuery() {
    if (!applied) {
      setQuery("");
      return;
    }
    if (busyRef.current) return;
    busyRef.current = true;
    setQuery("");
    setApplied("");
    setBusy(true);
    try {
      await refresh(filter, "");
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function clearFilters() {
    if (busyRef.current) return;
    busyRef.current = true;
    setFilter("everyone");
    setQuery("");
    setApplied("");
    setBusy(true);
    try {
      await refresh("everyone", "");
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function pin(tile: SessionsTile, columnId: string) {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const id = ++reqIdRef.current;
      const next = await sessionsBoardPin(tile.id, columnId, filter, applied);
      if (id === reqIdRef.current) applyPage(next);
      const label = next.columns.find((c) => c.id === columnId)?.label ?? columnId;
      setNote(columnId ? `Pinned to ${label}.` : "Pin cleared.");
    } catch (err) {
      setNote(errorText(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function askAgent(event: FormEvent) {
    event.preventDefault();
    if (!agent.trim() || busyRef.current) return;
    const sent = agent;
    busyRef.current = true;
    setBusy(true);
    try {
      const id = ++reqIdRef.current;
      const result = await sessionsBoardReshape(sent, filter, applied);
      if (id === reqIdRef.current) applyPage(result.page);
      setNote(result.note);
      setAgent((cur) => (cur === sent ? "" : cur));
    } catch (err) {
      setNote(errorText(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  // Tauri ignores target="_blank"; open the PR in the system browser.
  function openPr(event: MouseEvent<HTMLAnchorElement>, url: string) {
    event.preventDefault();
    void openExternal(url).catch((err) => setNote(errorText(err)));
  }

  function onAgentKey(event: KeyboardEvent<HTMLInputElement>) {
    if (event.nativeEvent.isComposing || event.keyCode === 229) return;
    if (event.key === "Enter") {
      event.preventDefault();
      void askAgent(event as unknown as FormEvent);
    }
  }

  return (
    <div className="sessions-board" aria-label="Sessions board">
      <p className="sessions-help">{SESSIONS_HELP}</p>
      <div className="sessions-toolbar">
        <div className="sessions-filters" role="group" aria-label="Personal filter">
          {FILTERS.map((f) => (
            <button
              key={f.id}
              type="button"
              className={filter === f.id ? "active" : undefined}
              aria-pressed={filter === f.id}
              disabled={busy}
              onClick={() => void applyFilter(f.id)}
            >
              {f.label}
            </button>
          ))}
        </div>
        <form className="sessions-query" onSubmit={applyQuery}>
          <label className="sr-only" htmlFor="sessions-query">
            Filter by title
          </label>
          <input
            id="sessions-query"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter by title"
            aria-busy={busy}
          />
          <button type="submit" disabled={busy}>
            Apply
          </button>
          {query || applied ? (
            <button type="button" className="quiet" disabled={busy} onClick={() => void clearQuery()}>
              Clear
            </button>
          ) : null}
        </form>
      </div>
      <form className="sessions-agent" onSubmit={askAgent}>
        <label htmlFor="sessions-agent">Organize columns</label>
        <input
          id="sessions-agent"
          value={agent}
          onChange={(e) => setAgent(e.target.value)}
          onKeyDown={onAgentKey}
          placeholder="rename working to Active · move done before needs-input · reset columns"
          aria-busy={busy}
          autoComplete="off"
        />
        <button type="submit" disabled={busy || !agent.trim()}>
          Organize
        </button>
      </form>
      {note ? (
        <p className="sessions-note" role="status">
          {note}
        </p>
      ) : null}
      {page ? (
        <>
          <p className="sessions-count">
            Showing {page.shown} of {page.total}
          </p>
          <div className="board-columns sessions-columns">
            {page.columns.map((col) => (
              <section key={col.id} className="board-column" aria-label={col.label}>
                <h2>
                  {col.label}
                  <span className="sessions-rule">{col.rule}</span>
                </h2>
                <div className="rows">
                  {col.tiles.length === 0 ? (
                    <p className="sessions-col-empty">None</p>
                  ) : (
                    col.tiles.map((tile) => (
                      <article key={tile.id} className="card board-card sessions-tile">
                        <button
                          type="button"
                          className="sessions-open"
                          onClick={() => onOpenChat(tile.id)}
                        >
                          <strong>{tile.title || "Untitled"}</strong>
                          <span className={`sessions-run run-${tile.run}`}>
                            {RUN_LABEL[tile.run] ?? tile.run}
                          </span>
                          {tile.preview ? <p>{tile.preview}</p> : null}
                        </button>
                        {tile.prs.length > 0 ? (
                          <ul className="sessions-prs">
                            {tile.prs.map((pr) => (
                              <li key={pr.url}>
                                <a
                                  href={pr.url}
                                  target="_blank"
                                  rel="noreferrer"
                                  onClick={(e) => openPr(e, pr.url)}
                                >
                                  {formatPrLabel(pr.url, pr.state)}
                                </a>
                              </li>
                            ))}
                          </ul>
                        ) : null}
                        <div className="sessions-pin-row">
                          <label className="sr-only" htmlFor={`pin-${tile.id}`}>
                            Pin {tile.title} to column
                          </label>
                          <select
                            id={`pin-${tile.id}`}
                            value={tile.pinned ? tile.columnId : ""}
                            disabled={busy}
                            onChange={(e) => void pin(tile, e.target.value)}
                          >
                            <option value="">Auto (rules)</option>
                            {page.columns.map((c) => (
                              <option key={c.id} value={c.id}>
                                Pin · {c.label}
                              </option>
                            ))}
                          </select>
                        </div>
                      </article>
                    ))
                  )}
                </div>
              </section>
            ))}
          </div>
          {page.shown === 0 ? (
            page.total > 0 ? (
              <div className="sessions-empty">
                <p>{SESSIONS_FILTERED_EMPTY}</p>
                <button
                  type="button"
                  className="quiet"
                  disabled={busy}
                  onClick={() => void clearFilters()}
                >
                  Clear filters
                </button>
              </div>
            ) : (
              <p className="sessions-empty">{SESSIONS_EMPTY}</p>
            )
          ) : null}
        </>
      ) : loading ? (
        <div
          className="sessions-skeleton"
          role="status"
          aria-busy="true"
          aria-label="Loading sessions board"
        >
          Loading sessions…
        </div>
      ) : loadError ? (
        <ErrorCard
          message={loadError}
          label="Sessions board error"
          retryLabel="Try again"
          onRetry={retryLoad}
        />
      ) : (
        <p className="sessions-empty">{SESSIONS_EMPTY}</p>
      )}
    </div>
  );
}
