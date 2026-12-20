import { errorText } from "./errorText";
import { useCallback, useEffect, useState } from "react";
import {
  boardWatchBoards,
  boardWatchMark,
  boardWatchSave,
  boardWatchView,
  type BoardActivity,
  type BoardPick,
  type BoardStartedCard,
  type BoardWatchMark,
  type BoardWatchSave,
  type BoardWatchView,
} from "./api";
import { noteLink } from "./external";
import { ExternalLink } from "./ui";

export const BOARD_WATCH_TITLE = "Board watcher";
export const BOARD_WATCH_TOGGLE = "Watch the board for cards assigned to mine";
export const BOARD_WATCH_OFF =
  "Off until you turn it on. Turning it off stops polling within one tick and leaves claimed cards as they are.";
export const BOARD_WATCH_APPROVAL =
  "Starting a card assigned to mine is not a new approval. The watcher never approves.";
export const ACTIVITY_EMPTY = "No board activity yet.";
export const BOARDS_EMPTY = "Type a board name, then load the list.";
export const BOARD_WATCH_GITHUB_MINE = "Mine matches an assignee login or a label name.";
export const BOARD_WATCH_OBSIDIAN_MINE =
  "Mine matches a #tag on the card. The path you load is the vault folder.";
export const BOARD_WATCH_DONE_NOTE =
  "A PR the card's session opens is linked on the card. The card moves to Done when you press Done: the watcher does not check whether the PR merged yet.";

function providerLabel(id: string): string {
  switch (id) {
    case "notion":
      return "Notion";
    case "github":
      return "GitHub";
    case "obsidian":
      return "Obsidian";
    default:
      return id;
  }
}

function assigneeFields(
  provider: string,
  property: string,
  kind: string,
): { assigneeProperty: string; assigneeKind: string } {
  if (provider === "github") {
    return { assigneeProperty: "assignee", assigneeKind: "assignee" };
  }
  if (provider === "obsidian") {
    return { assigneeProperty: "tag", assigneeKind: "tag" };
  }
  return {
    assigneeProperty: property.trim() || "Assigned",
    assigneeKind: kind === "person" ? "person" : "select",
  };
}

function formatWhen(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "";
  try {
    return new Date(ms).toLocaleString(undefined, {
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
    });
  } catch {
    return "";
  }
}

function kindLabel(kind: string): string {
  switch (kind) {
    case "claimed":
      return "Claimed";
    case "started":
      return "Started";
    case "pr":
      return "PR opened";
    case "done":
      return "Done";
    case "blocked":
      return "Blocked";
    case "error":
    case "write_failed":
      return "Error";
    case "write_back":
      return "Write-back";
    case "polling_stopped":
      return "Polling stopped";
    case "skipped":
      return "Skipped";
    default:
      return kind;
  }
}

interface Draft {
  provider: string;
  boardId: string;
  mine: string;
  assigneeProperty: string;
  assigneeKind: string;
}

function draftFrom(view: BoardWatchView): Draft {
  const fields = assigneeFields(view.provider, view.assigneeProperty, view.assigneeKind);
  return {
    provider: view.provider || "notion",
    boardId: view.boardId,
    mine: view.mine,
    assigneeProperty: fields.assigneeProperty,
    assigneeKind: fields.assigneeKind,
  };
}

function saveBody(draft: Draft, enabled: boolean): BoardWatchSave {
  const fields = assigneeFields(draft.provider, draft.assigneeProperty, draft.assigneeKind);
  return {
    enabled,
    provider: draft.provider || "notion",
    boardId: draft.boardId.trim(),
    mine: draft.mine.trim(),
    assigneeProperty: fields.assigneeProperty,
    assigneeKind: fields.assigneeKind,
  };
}

interface Props {
  refresh?: number;
}

export function BoardWatchPanel({ refresh = 0 }: Props) {
  const [view, setView] = useState<BoardWatchView | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [boards, setBoards] = useState<BoardPick[]>([]);
  const [query, setQuery] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const apply = useCallback((next: BoardWatchView) => {
    setView(next);
    setDraft(draftFrom(next));
    setError(null);
  }, []);

  useEffect(() => {
    let active = true;
    boardWatchView().then(
      (next) => {
        if (!active || !next) return;
        apply(next);
      },
      (err) => {
        if (!active) return;
        setError(errorText(err));
      },
    );
    return () => {
      active = false;
    };
  }, [apply, refresh]);

  async function persist(enabled: boolean, body: Draft) {
    if (!view || busy) return;
    setBusy(true);
    setError(null);
    try {
      const next = await boardWatchSave(saveBody(body, enabled));
      apply(next);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function markCard(row: BoardStartedCard, state: BoardWatchMark["state"]) {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      apply(await boardWatchMark({ projectId: row.projectId, cardId: row.card.id, state }));
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function loadBoards() {
    if (!draft || busy) return;
    setBusy(true);
    setError(null);
    try {
      const rows = await boardWatchBoards(draft.provider, query);
      setBoards(rows);
      const first = rows[0];
      if (first) {
        setDraft((cur) => (cur && !cur.boardId && cur.provider === draft.provider ? { ...cur, boardId: first.id } : cur));
      }
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  const boardOptions = boards.slice();
  if (draft?.boardId && !boardOptions.some((row) => row.id === draft.boardId)) {
    boardOptions.unshift({ id: draft.boardId, title: draft.boardId });
  }
  const log = view ? [...view.activities].reverse() : [];

  return (
    <section className="board-watch" aria-label={BOARD_WATCH_TITLE}>
      <header className="code-head">
        <div>
          <h4>{BOARD_WATCH_TITLE}</h4>
          <p className="note">
            {view?.projectName ? view.projectName : "Open project"}
            {view?.projectId ? "" : " has no saved project yet."}
          </p>
        </div>
      </header>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      {!view && error && (
        <button
          type="button"
          className="quiet"
          onClick={() => {
            setError(null);
            boardWatchView().then(
              (next) => {
                if (next) apply(next);
              },
              (err) => setError(errorText(err)),
            );
          }}
        >
          Try again
        </button>
      )}
      {view && draft && (
        <>
          <div className="code-settings-card">
            <div className="code-toggle-row">
              <div className="code-toggle-copy">
                <div className="code-toggle-title">
                  <span>{BOARD_WATCH_TOGGLE}</span>
                </div>
                <p className="note">{BOARD_WATCH_OFF}</p>
                <p className="code-safety-rule">{BOARD_WATCH_APPROVAL}</p>
              </div>
              <button
                type="button"
                role="switch"
                aria-checked={view.enabled}
                aria-label={BOARD_WATCH_TOGGLE}
                className={`code-switch${view.enabled ? " on" : ""}`}
                disabled={busy || !view.projectId}
                onClick={() => void persist(!view.enabled, draft)}
              >
                {view.enabled ? "On" : "Off"}
              </button>
            </div>
            <div className="board-watch-fields">
              <label>
                Provider
                <select
                  aria-label="Board provider"
                  value={draft.provider}
                  disabled={busy}
                  onChange={(event) => {
                    const provider = event.target.value;
                    const fields = assigneeFields(provider, "Assigned", "select");
                    setBoards([]);
                    setDraft({
                      ...draft,
                      provider,
                      boardId: "",
                      assigneeProperty: fields.assigneeProperty,
                      assigneeKind: fields.assigneeKind,
                    });
                  }}
                >
                  {view.providers.map((id) => (
                    <option key={id} value={id}>
                      {providerLabel(id)}
                    </option>
                  ))}
                </select>
              </label>
              <div className="board-watch-fields">
                <span>Find a board</span>
                <span className="board-watch-search">
                  <input
                    aria-label="Find a board"
                    value={query}
                    disabled={busy}
                    onChange={(event) => setQuery(event.target.value)}
                  />
                  <button type="button" className="quiet" disabled={busy} onClick={() => void loadBoards()}>
                    Load boards
                  </button>
                </span>
              </div>
              <label>
                Board
                <select
                  aria-label="Board"
                  value={draft.boardId}
                  disabled={busy || boardOptions.length === 0}
                  onChange={(event) => setDraft({ ...draft, boardId: event.target.value })}
                >
                  {boardOptions.length === 0 && <option value="">{BOARDS_EMPTY}</option>}
                  {boardOptions.map((row) => (
                    <option key={row.id} value={row.id}>
                      {row.title}
                    </option>
                  ))}
                </select>
              </label>
              <label>
                Assignee column
                <input
                  aria-label="Assignee column"
                  value={draft.assigneeProperty}
                  disabled={busy || draft.provider === "github" || draft.provider === "obsidian"}
                  onChange={(event) => setDraft({ ...draft, assigneeProperty: event.target.value })}
                />
              </label>
              <label>
                Assignee kind
                <select
                  aria-label="Assignee kind"
                  value={draft.assigneeKind}
                  disabled={busy || draft.provider === "github" || draft.provider === "obsidian"}
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      assigneeKind: event.target.value === "person" ? "person" : "select",
                    })
                  }
                >
                  {draft.provider === "github" ? (
                    <option value="assignee">Assignee or label</option>
                  ) : draft.provider === "obsidian" ? (
                    <option value="tag">Tag</option>
                  ) : (
                    <>
                      <option value="select">Select</option>
                      <option value="person">Person</option>
                    </>
                  )}
                </select>
              </label>
              {draft.provider === "github" ? <p className="note">{BOARD_WATCH_GITHUB_MINE}</p> : null}
              {draft.provider === "obsidian" ? (
                <p className="note">{BOARD_WATCH_OBSIDIAN_MINE}</p>
              ) : null}
              <label>
                Mine
                <input
                  aria-label="Mine"
                  value={draft.mine}
                  disabled={busy}
                  onChange={(event) => setDraft({ ...draft, mine: event.target.value })}
                />
              </label>
              <button
                type="button"
                disabled={busy || !view.projectId}
                onClick={() => void persist(view.enabled, draft)}
              >
                Save board
              </button>
            </div>
          </div>
          {view.cards.length > 0 && (
            <section aria-label="Started cards">
              <h4>Started cards</h4>
              <p className="note">{BOARD_WATCH_DONE_NOTE}</p>
              <ul className="board-watch-cards">
                {view.cards.map((row) => (
                  <StartedRow key={row.key} row={row} busy={busy} onMark={markCard} />
                ))}
              </ul>
            </section>
          )}
          <section aria-label="Board watcher activity">
            <h4>Activity</h4>
            {log.length === 0 ? (
              <p className="note">{ACTIVITY_EMPTY}</p>
            ) : (
              <ul className="board-watch-log">
                {log.map((row, i) => (
                  <ActivityRow key={`${log.length - 1 - i}-${row.atMs}-${row.kind}-${row.cardId}`} row={row} />
                ))}
              </ul>
            )}
          </section>
        </>
      )}
    </section>
  );
}

function StartedRow({
  row,
  busy,
  onMark,
}: {
  row: BoardStartedCard;
  busy: boolean;
  onMark: (row: BoardStartedCard, state: BoardWatchMark["state"]) => Promise<void>;
}) {
  const title = row.card.title || row.card.id;
  return (
    <li>
      <span>{title}</span>
      {row.card.url ? <ExternalLink href={noteLink(row.card.url)}>card</ExternalLink> : null}
      {row.prUrl ? <ExternalLink href={row.prUrl}>PR</ExternalLink> : null}
      <button
        type="button"
        className="quiet"
        disabled={busy}
        aria-label={`Mark ${title} done`}
        onClick={() => void onMark(row, "done")}
      >
        Done
      </button>
      <button
        type="button"
        className="quiet"
        disabled={busy}
        aria-label={`Mark ${title} blocked`}
        onClick={() => void onMark(row, "blocked")}
      >
        Blocked
      </button>
    </li>
  );
}

function ActivityRow({ row }: { row: BoardActivity }) {
  const when = formatWhen(row.atMs);
  const stamp = Number.isFinite(row.atMs) ? new Date(row.atMs).toISOString() : "";
  return (
    <li>
      <time dateTime={stamp}>{when}</time>
      <span>{kindLabel(row.kind)}</span>
      <span>{row.detail}</span>
      {row.url ? <ExternalLink href={noteLink(row.url)}>card</ExternalLink> : null}
    </li>
  );
}
