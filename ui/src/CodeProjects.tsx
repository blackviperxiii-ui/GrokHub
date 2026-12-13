import { useEffect, useRef, useState, type FormEvent, type MouseEvent as ReactMouseEvent } from "react";
import {
  chatTabRestoreDeleted,
  claudeSessionImport,
  claudeSessionPick,
  claudeSessionsList,
  codeProjectLinkRemote,
  codeProjectNew,
  codeProjectOpen,
  codeProjectPick,
  codeProjectSetBranch,
  codeProjects,
  getQueue,
  workboardAddFromSession,
  type ChatRow,
  type ClaudeSessionRow,
  type CodeProject,
  type CodeProjects as ProjectList,
  type TodoWire,
} from "./api";
import { errorText } from "./errorText";
import { clearEditorDraft, codeEditorDirty, setEditorDirty } from "./features/code/editorDirty";
import { folderName, isCodeSession } from "./features/code/codeSessionHelpers";
export { folderName, isCodeSession };
import { ErrorCard } from "./features/page-boundary/ErrorCard";
import {
  archiveProjectSession,
  deleteProjectSession,
  deleteSessionQuestion,
  listArchivedProjectSessions,
  listProjectSessions,
  restoreProjectSession,
  sessionActionsLabel,
  type ProjectSession,
} from "./codeSessionArchive";
import { whenLabel } from "./when";
import { Menu, MenuItem } from "./Menu";
import { TodoPlan, summarizeTodos } from "./features/todos/TodoPlan";
import { useDismiss, useModalFocus } from "./ui";

export const PROJECTS_NONE_OPEN = "No project open";
export const PROJECTS_EMPTY = "No projects yet. Open a folder or start a new project.";
export const PROJECTS_NOT_LISTED = "This folder isn't in your project list yet.";
export const PROJECTS_MISSING = "folder not found";
export const SESSIONS_TITLE = "Sessions";
export const SESSIONS_EMPTY = "No sessions in this project yet.";
export const ARCHIVED_EMPTY = "No archived sessions.";
export const ARCHIVE = "Archive";
export const ADD_TO_BOARD = "Add to board";
export const RESTORE = "Restore";
export const DELETE_SESSION = "Delete";
export const CANCEL_DELETE = "Cancel";
/** Sessions shown before Show all. */
export const SESSIONS_SHOWN = 6;
export const PROJECTS_AGENT_BUSY = "The agent is still replying. Stop it or wait, then switch.";
export const PROJECTS_UNSAVED_ASK = "Save unsaved edits before changing projects?";
export const PROJECTS_UNSAVED_FAILED = "The edits weren't saved, so the project stayed open.";
export const LINK_REPO = "Link repo…";
export const RULES_NONE = "No rule files found";
export const IMPORT_CLAUDE = "Import Claude session";
export const IMPORT_CLAUDE_EMPTY =
  "No Claude Code sessions match this workspace. Pick a session file, or run Claude Code in this folder first.";
export const IMPORT_CLAUDE_PICK = "Pick session file…";
export const IMPORT_CLAUDE_LIST = "Claude Code sessions";

/** One-line preview for a Claude session row (turns + when). */
export function claudeSessionPreview(row: ClaudeSessionRow, now: Date = new Date()): string {
  const turns = row.turnCount === 1 ? "1 turn" : `${row.turnCount} turns`;
  return `${turns} · ${whenLabel(row.updatedMs, now)}`;
}



/** The open project's saved chats, newest first. */
export function projectSessions(chats: ChatRow[], project: string): ChatRow[] {
  return chats.filter((c) => c.project === project).sort((a, b) => b.updated - a.updated);
}

/** One-line source / branch / sync for the open project. */
export function projectLinkLine(project: CodeProject): string {
  const parts: string[] = [];
  if (project.remoteUrl) {
    parts.push(project.remoteUrl);
  } else {
    parts.push("Local folder");
  }
  const branch = project.activeBranch || project.preferredBranch;
  if (branch) {
    parts.push(`on ${branch}`);
  }
  if (project.preferredBranch && project.activeBranch && project.preferredBranch !== project.activeBranch) {
    parts.push(`PR base ${project.preferredBranch}`);
  }
  if (project.sync && (project.sync.ahead || project.sync.behind)) {
    parts.push(`${project.sync.ahead} ahead, ${project.sync.behind} behind`);
  }
  return parts.join(" · ");
}

/** Short list of rule file names in force. */
export function projectRulesLine(project: CodeProject): string {
  const rules = project.rules ?? [];
  if (rules.length === 0) return RULES_NONE;
  const names = rules.map((r) => r.path).slice(0, 6);
  const more = rules.length > names.length ? ` (+${rules.length - names.length})` : "";
  return `Rules: ${names.join(", ")}${more}`;
}

interface Props {
  /** The app works in another folder now: the rest of the tab reads it again. */
  onSwitched: () => void;
  onNewSession: () => void;
  onOpenSession: (id: string) => void;
  /** Prefill a Code thread with imported Claude session context. */
  onImportClaude?: (context: string) => void;
  /** The folder the app works in, each time the bar reads it. */
  onFolder?: (folder: string) => void;
  /** The agent window's reply is running: the project and the session stay. */
  agentBusy?: boolean;
  /** The session in the agent window, marked in the list. */
  openSession?: string;
  /** The session was deleted. The agent window leaves it when it is the one open. */
  onSessionDeleted?: (id: string) => void;
  /** A soft-deleted session was restored via Undo. */
  onSessionRestored?: (id: string) => void;
  /** A new value reads the open project and its sessions again (a reply
   * ended, or a command typed in the agent window ran). */
  refresh?: number;
}

/** The Code tab's project bar: the open project, the list to switch between,
 * Open folder and New project, and the open project's sessions. */
export function CodeProjects({
  onSwitched,
  onNewSession,
  onOpenSession,
  onImportClaude,
  onFolder,
  agentBusy = false,
  openSession,
  onSessionDeleted,
  onSessionRestored,
  refresh = 0,
}: Props) {
  const [list, setList] = useState<ProjectList | null>(null);
  const [liveState, setLiveState] = useState<{
    projectId?: string;
    rows: ProjectSession[];
    error: string | null;
  }>({ rows: [], error: null });
  const [archivedState, setArchivedState] = useState<{
    projectId?: string;
    rows: ProjectSession[];
    error: string | null;
  }>({ rows: [], error: null });
  const [picking, setPicking] = useState(false);
  const [naming, setNaming] = useState(false);
  const [linking, setLinking] = useState(false);
  const [branching, setBranching] = useState(false);
  const [importing, setImporting] = useState(false);
  const [claudeRows, setClaudeRows] = useState<ClaudeSessionRow[] | null>(null);
  const [name, setName] = useState("");
  const [remoteUrl, setRemoteUrl] = useState("");
  const [linkBranch, setLinkBranch] = useState("");
  const [workBranch, setWorkBranch] = useState("");
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [all, setAll] = useState(false);
  const [showArchived, setShowArchived] = useState(false);
  const [menu, setMenu] = useState<{ id: string; archived: boolean; at: { x: number; y: number } } | null>(null);
  const [confirm, setConfirm] = useState<ProjectSession | null>(null);
  const [undoDeleted, setUndoDeleted] = useState<ProjectSession | null>(null);
  const [reload, setReload] = useState(0);
  const [sessionTodos, setSessionTodos] = useState<Record<string, TodoWire[]>>({});
  const [todoLoad, setTodoLoad] = useState<Record<string, { status: "loaded" | "error"; error?: string }>>({});
  const [expandedSession, setExpandedSession] = useState<string | null>(null);
  // A project change waiting on what to do with the editor's unsaved edits.
  const [unsaved, setUnsaved] = useState<{ file: string; savable: boolean; job: () => Promise<ProjectList | null> } | null>(null);

  // Runs each time the tab shows, so a project bound in chat and a session
  // started since are both here.
  useEffect(() => {
    codeProjects().then(setList, (err) => setNote(String(err)));
  }, [refresh]);
  const bound = list?.bound;
  useEffect(() => {
    if (bound !== undefined) onFolder?.(bound);
  }, [bound, onFolder]);

  /** Run one change of project; `null` from it means nothing was picked.
   * `moves` is false for a change that keeps the same project open. */
  async function change(job: () => Promise<ProjectList | null>, moves = true) {
    if (busy) return;
    if (agentBusy) {
      setNote(PROJECTS_AGENT_BUSY);
      return;
    }
    // A new project remounts the editor: its unsaved edits are saved or
    // dropped first, never lost on the way.
    const edits = moves ? codeEditorDirty() : null;
    if (edits) {
      setUnsaved({ file: edits.label, savable: edits.handlers !== null, job });
      return;
    }
    await run(job);
  }

  async function saveThenChange() {
    const ask = unsaved;
    if (!ask) return;
    if (agentBusy) {
      setNote(PROJECTS_AGENT_BUSY);
      return;
    }
    setBusy(true);
    try {
      await codeEditorDirty()?.handlers?.save();
    } finally {
      setBusy(false);
    }
    if (codeEditorDirty()) {
      setNote(PROJECTS_UNSAVED_FAILED);
      return;
    }
    setUnsaved(null);
    await run(ask.job);
  }

  async function discardThenChange() {
    const ask = unsaved;
    if (!ask) return;
    if (agentBusy) {
      setNote(PROJECTS_AGENT_BUSY);
      return;
    }
    codeEditorDirty()?.handlers?.discard();
    clearEditorDraft();
    setEditorDirty(false, null);
    setUnsaved(null);
    await run(ask.job);
  }

  async function run(job: () => Promise<ProjectList | null>) {
    setBusy(true);
    setNote(null);
    try {
      const next = await job();
      if (!next) return;
      const moved = next.bound !== list?.bound;
      setList(next);
      setPicking(false);
      setNaming(false);
      setLinking(false);
      setBranching(false);
      setName("");
      setRemoteUrl("");
      setLinkBranch("");
      setWorkBranch("");
      setUndoDeleted(null);
      setAll(false);
      setShowArchived(false);
      setReload((n) => n + 1);
      if (moved) onSwitched();
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  function create(event: FormEvent) {
    event.preventDefault();
    const trimmed = name.trim();
    if (trimmed) void change(() => codeProjectNew(trimmed));
  }

  function linkRepo(event: FormEvent) {
    event.preventDefault();
    const url = remoteUrl.trim();
    if (!url) return;
    const branch = linkBranch.trim() || null;
    void change(() => codeProjectLinkRemote(url, branch));
  }

  function saveBranch(event: FormEvent) {
    event.preventDefault();
    const current = list?.projects.find((p) => p.current);
    if (!current) return;
    const branch = workBranch.trim() || null;
    void change(() => codeProjectSetBranch(current.id, branch), false);
  }

  async function openClaudeImport() {
    if (busy || !onImportClaude) return;
    if (agentBusy) {
      setNote(PROJECTS_AGENT_BUSY);
      return;
    }
    const next = !importing;
    setImporting(next);
    setNaming(false);
    setLinking(false);
    setBranching(false);
    setPicking(false);
    setNote(null);
    if (!next) {
      setClaudeRows(null);
      return;
    }
    setBusy(true);
    try {
      setClaudeRows(await claudeSessionsList());
    } catch (err) {
      setNote(String(err));
      setClaudeRows([]);
    } finally {
      setBusy(false);
    }
  }

  async function importClaudePath(path: string) {
    if (busy || !onImportClaude) return;
    if (agentBusy) {
      setNote(PROJECTS_AGENT_BUSY);
      return;
    }
    setBusy(true);
    setNote(null);
    try {
      const imported = await claudeSessionImport(path);
      onImportClaude(imported.context);
      setImporting(false);
      setClaudeRows(null);
    } catch (err) {
      setNote(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function pickClaudeFile() {
    if (busy || !onImportClaude) return;
    if (agentBusy) {
      setNote(PROJECTS_AGENT_BUSY);
      return;
    }
    setBusy(true);
    setNote(null);
    try {
      const imported = await claudeSessionPick();
      if (!imported) return;
      onImportClaude(imported.context);
      setImporting(false);
      setClaudeRows(null);
    } catch (err) {
      setNote(String(err));
    } finally {
      setBusy(false);
    }
  }

  const current = list?.projects.find((p) => p.current);
  const projectId = current?.id;
  const live = liveState.projectId === projectId ? liveState.rows : [];
  const archived = archivedState.projectId === projectId ? archivedState.rows : [];
  const liveError = liveState.projectId === projectId ? liveState.error : null;
  const archivedError = archivedState.projectId === projectId ? archivedState.error : null;

  function setLiveRows(update: (rows: ProjectSession[]) => ProjectSession[]) {
    setLiveState((s) => ({
      projectId,
      rows: update(s.projectId === projectId ? s.rows : []),
      error: null,
    }));
  }

  function setArchivedRows(update: (rows: ProjectSession[]) => ProjectSession[]) {
    setArchivedState((s) => ({
      projectId,
      rows: update(s.projectId === projectId ? s.rows : []),
      error: null,
    }));
  }

  useEffect(() => {
    if (!projectId) return;
    let cancel = false;
    listProjectSessions(projectId).then(
      (rows) => {
        if (!cancel) setLiveState({ projectId, rows, error: null });
      },
      (err) => {
        if (!cancel) {
          setLiveState((s) => ({
            projectId,
            rows: s.projectId === projectId ? s.rows : [],
            error: errorText(err),
          }));
        }
      },
    );
    listArchivedProjectSessions(projectId).then(
      (rows) => {
        if (!cancel) setArchivedState({ projectId, rows, error: null });
      },
      (err) => {
        if (!cancel) {
          setArchivedState((s) => ({
            projectId,
            rows: s.projectId === projectId ? s.rows : [],
            error: errorText(err),
          }));
        }
      },
    );
    return () => {
      cancel = true;
    };
  }, [projectId, refresh, reload]);

  function byUpdated(rows: ProjectSession[]): ProjectSession[] {
    return [...rows].sort((a, b) => b.updated - a.updated || a.id.localeCompare(b.id));
  }

  async function archive(row: ProjectSession) {
    setMenu(null);
    setLiveRows((rows) => rows.filter((item) => item.id !== row.id));
    setArchivedRows((rows) => byUpdated([...rows.filter((item) => item.id !== row.id), row]));
    try {
      await archiveProjectSession(row.id);
    } catch (err) {
      setNote(String(err));
      setReload((n) => n + 1);
    }
  }

  async function addToBoard(row: ProjectSession) {
    setMenu(null);
    setNote(null);
    try {
      await workboardAddFromSession(row.id, row.title || undefined);
      setNote("Added session to Workboard.");
    } catch (err) {
      setNote(String(err));
    }
  }

  async function restore(row: ProjectSession) {
    setMenu(null);
    setShowArchived(false);
    setArchivedRows((rows) => rows.filter((item) => item.id !== row.id));
    setLiveRows((rows) => byUpdated([...rows.filter((item) => item.id !== row.id), row]));
    try {
      await restoreProjectSession(row.id);
    } catch (err) {
      setNote(String(err));
      setReload((n) => n + 1);
    }
  }

  async function confirmDelete() {
    if (!confirm) return;
    const row = confirm;
    setConfirm(null);
    setMenu(null);
    setLiveRows((rows) => rows.filter((item) => item.id !== row.id));
    setArchivedRows((rows) => rows.filter((item) => item.id !== row.id));
    try {
      await deleteProjectSession(row.id);
      setUndoDeleted(row);
      setNote(null);
      onSessionDeleted?.(row.id);
    } catch (err) {
      setNote(errorText(err));
      setReload((n) => n + 1);
    }
  }

  async function undoDelete() {
    if (!undoDeleted) return;
    const row = undoDeleted;
    setUndoDeleted(null);
    setNote(null);
    try {
      await chatTabRestoreDeleted(row.id);
      setLiveRows((rows) => byUpdated([...rows.filter((item) => item.id !== row.id), row]));
      onSessionRestored?.(row.id);
      setReload((n) => n + 1);
    } catch (err) {
      setNote(errorText(err));
    }
  }

  function openMenu(event: ReactMouseEvent, id: string, archivedRow: boolean) {
    event.preventDefault();
    event.stopPropagation();
    const rect = event.currentTarget.getBoundingClientRect();
    const at = event.type === "contextmenu" ? { x: event.clientX, y: event.clientY } : { x: rect.left, y: rect.bottom };
    setMenu({ id, archived: archivedRow, at });
  }

  const sessions = live;
  const menuRow = menu
    ? (menu.archived ? archived : live).find((row) => row.id === menu.id) ?? null
    : null;
  const shown = all ? sessions : sessions.slice(0, SESSIONS_SHOWN);

  useEffect(() => {
    if (!expandedSession || typeof getQueue !== "function") return;
    let cancel = false;
    const id = expandedSession;
    Promise.resolve(getQueue(id)).then(
      (queue) => {
        if (cancel) return;
        setSessionTodos((prev) => ({ ...prev, [id]: queue?.todos ?? [] }));
        setTodoLoad((prev) => ({ ...prev, [id]: { status: "loaded" } }));
      },
      (err) => {
        if (cancel) return;
        setTodoLoad((prev) => ({ ...prev, [id]: { status: "error", error: errorText(err) } }));
      },
    );
    return () => {
      cancel = true;
    };
  }, [expandedSession, refresh, reload]);
  // With nothing open the list is the start of the tab.
  const showList = list !== null && (picking || !bound);
  const emptyWorkspace = list !== null && list.projects.length === 0 && !bound;
  return (
    <div className="code-projects">
      {!emptyWorkspace && (
        <header className="code-head">
          <div className="code-projects-summary">
            <div className="card-title">
              {list === null && !note ? "Loading projects…" : (current?.name ?? (bound ? folderName(bound) : PROJECTS_NONE_OPEN))}
            </div>
            {bound && <div className="note code-project-path">{bound}</div>}
            {current && (
              <>
                <div className="note">{projectLinkLine(current)}</div>
                <div className="note">{projectRulesLine(current)}</div>
              </>
            )}
          </div>
          <div className="card-buttons code-projects-actions">
            {bound && list && list.projects.length > 0 && (
              <button type="button" className="quiet" aria-expanded={picking} onClick={() => setPicking((open) => !open)}>
                Switch project
              </button>
            )}
            <button
              type="button"
              className={!current && !bound ? "cta" : "quiet"}
              onClick={() => void change(codeProjectPick)}
              disabled={busy}
            >
              Open folder…
            </button>
            <button
              type="button"
              className="quiet"
              aria-expanded={linking}
              onClick={() => {
                setLinking((open) => !open);
                setLinkBranch("");
                setRemoteUrl("");
                setNaming(false);
                setBranching(false);
              }}
            >
              {LINK_REPO}
            </button>
            <button
              type="button"
              className="quiet"
              aria-expanded={naming}
              onClick={() => {
                setNaming((open) => !open);
                setLinking(false);
                setBranching(false);
              }}
            >
              New project
            </button>
            {current && (
              <button
                type="button"
                className="quiet"
                aria-expanded={branching}
                onClick={() => {
                  setBranching((open) => !open);
                  setWorkBranch("");
                  setLinking(false);
                  setNaming(false);
                }}
              >
                Set branch…
              </button>
            )}
          </div>
        </header>
      )}
      {undoDeleted && (
        <p className="note" role="status">
          Moved to Recently deleted ·{" "}
          <button type="button" className="quiet" onClick={() => void undoDelete()}>
            Undo
          </button>
        </p>
      )}
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
      {unsaved && (
        <div className="card confirm-window" role="group" aria-label={PROJECTS_UNSAVED_ASK}>
          <p>
            {PROJECTS_UNSAVED_ASK}{" "}
            {unsaved.savable
              ? `${unsaved.file} has edits that aren't saved.`
              : `${unsaved.file} has edits that can't be saved from here.`}
          </p>
          <div className="card-buttons">
            {unsaved.savable && (
              <button type="button" onClick={() => void saveThenChange()} disabled={busy}>
                Save
              </button>
            )}
            <button type="button" className="danger" onClick={() => void discardThenChange()} disabled={busy}>
              Discard
            </button>
            <button type="button" className="quiet" onClick={() => setUnsaved(null)} disabled={busy}>
              Cancel
            </button>
          </div>
        </div>
      )}
      {naming && (
        <form className="code-test-row code-inline-form" onSubmit={create}>
          <label>
            Project name
            <input value={name} autoFocus autoComplete="off" disabled={busy} onChange={(e) => setName(e.target.value)} />
          </label>
          <button type="submit" disabled={busy || !name.trim()}>
            Create
          </button>
          <button type="button" className="quiet" onClick={() => setNaming(false)} disabled={busy}>
            Cancel
          </button>
        </form>
      )}
      {linking && (
        <form className="code-test-row code-inline-form" onSubmit={linkRepo}>
          <label>
            Repo URL
            <input
              value={remoteUrl}
              autoFocus
              autoComplete="off"
              placeholder="https://github.com/org/app.git"
              disabled={busy}
              onChange={(e) => setRemoteUrl(e.target.value)}
            />
          </label>
          <label>
            Preferred branch
            <input
              value={linkBranch}
              autoComplete="off"
              placeholder="beta (optional)"
              disabled={busy}
              onChange={(e) => setLinkBranch(e.target.value)}
            />
          </label>
          <button type="submit" disabled={busy || !remoteUrl.trim()}>
            Link
          </button>
          <button type="button" className="quiet" onClick={() => setLinking(false)} disabled={busy}>
            Cancel
          </button>
        </form>
      )}
      {current && branching && !linking && !naming && (
        <form className="code-test-row code-inline-form" onSubmit={saveBranch}>
          <label>
            Working branch
            <input
              value={workBranch}
              autoFocus
              autoComplete="off"
              placeholder={current.preferredBranch ?? "beta"}
              disabled={busy}
              onChange={(e) => setWorkBranch(e.target.value)}
            />
          </label>
          <button type="submit" disabled={busy}>
            Set branch
          </button>
          <button type="button" className="quiet" onClick={() => setBranching(false)} disabled={busy}>
            Cancel
          </button>
        </form>
      )}
      {showList &&
        (list.projects.length === 0 ? (
          <div className="code-empty-state">
            <div className="card-title">{PROJECTS_NONE_OPEN}</div>
            <p className="empty">{PROJECTS_EMPTY}</p>
            <p className="note">Open a local folder, link a repository, or create a workspace to inspect diffs, edit files, and run sessions.</p>
            <div className="card-buttons code-empty-actions">
              <button type="button" className="cta" onClick={() => void change(codeProjectPick)} disabled={busy}>
                Open folder…
              </button>
              <button
                type="button"
                className="quiet"
                aria-expanded={linking}
                onClick={() => {
                  setLinking((open) => !open);
                  setNaming(false);
                }}
              >
                {LINK_REPO}
              </button>
              <button
                type="button"
                className="quiet"
                aria-expanded={naming}
                onClick={() => {
                  setNaming((open) => !open);
                  setLinking(false);
                }}
              >
                New project
              </button>
            </div>
          </div>
        ) : (
          <ul className="rows code-project-list" aria-label="Projects">
            {list.projects.map((p) => (
              <li key={p.id}>
                <button
                  type="button"
                  className="code-skill quiet"
                  aria-current={p.current ? "true" : undefined}
                  disabled={busy || p.current}
                  onClick={() => void change(() => codeProjectOpen(p.path))}
                >
                  <span className="card-title">{p.name}</span>
                  <span className="note">
                    {p.path}
                    {p.current ? " · open" : p.missing ? ` · ${PROJECTS_MISSING}` : ""}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        ))}
      {bound && list && !current && (
        <p className="note code-projects-unlisted">
          {PROJECTS_NOT_LISTED}{" "}
          <button
            type="button"
            className="quiet code-projects-add"
            onClick={() => void change(() => codeProjectOpen(bound))}
            disabled={busy}
          >
            Add to projects
          </button>
        </p>
      )}
      {current && (
        <div className="code-sessions">
          <div className="code-head">
            <h3>{SESSIONS_TITLE}</h3>
            <div className="card-buttons">
              <button
                type="button"
                className="quiet"
                aria-pressed={showArchived}
                onClick={() => setShowArchived((open) => !open)}
              >
                {`Archived (${archived.length})`}
              </button>
              {onImportClaude && (
                <button
                  type="button"
                  className="quiet"
                  aria-expanded={importing}
                  disabled={agentBusy || busy}
                  onClick={() => void openClaudeImport()}
                >
                  {IMPORT_CLAUDE}
                </button>
              )}
              <button type="button" className="cta" onClick={onNewSession} disabled={agentBusy}>
                New session
              </button>
            </div>
          </div>
          {importing && (
            <div className="code-claude-import" aria-label={IMPORT_CLAUDE_LIST}>
              <div className="code-head">
                <h4>{IMPORT_CLAUDE_LIST}</h4>
                <button type="button" className="quiet" disabled={busy} onClick={() => void pickClaudeFile()}>
                  {IMPORT_CLAUDE_PICK}
                </button>
              </div>
              {claudeRows === null ? (
                <p className="note">Loading…</p>
              ) : claudeRows.length === 0 ? (
                <p className="note">{IMPORT_CLAUDE_EMPTY}</p>
              ) : (
                <ul className="rows code-project-list" aria-label={IMPORT_CLAUDE_LIST}>
                  {claudeRows.map((row) => (
                    <li key={row.path}>
                      <button
                        type="button"
                        className="code-skill quiet"
                        disabled={busy || agentBusy}
                        onClick={() => void importClaudePath(row.path)}
                      >
                        <span className="card-title">{row.title}</span>
                        <span className="note">{claudeSessionPreview(row)}</span>
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}
          {showArchived ? (
            archivedError ? (
              <ErrorCard
                message={archivedError}
                label="Archived Code sessions error"
                onRetry={() => {
                  setArchivedState((s) => ({ ...s, error: null }));
                  setReload((n) => n + 1);
                }}
              />
            ) : archived.length === 0 ? (
              <p className="note">{ARCHIVED_EMPTY}</p>
            ) : (
              <ul className="rows code-project-list" aria-label="Archived">
                {archived.map((c) => (
                  <li
                    key={c.id}
                    className="code-session-row"
                    onContextMenu={(event) => openMenu(event, c.id, true)}
                  >
                    <div className="code-skill">
                      <span className="card-title">{c.title || "Untitled chat"}</span>
                      <span className="note">{whenLabel(c.updated)}</span>
                    </div>
                    <button type="button" className="quiet" onClick={() => void restore(c)}>
                      {RESTORE}
                    </button>
                    <button type="button" className="danger" onClick={() => setConfirm(c)}>
                      {DELETE_SESSION}
                    </button>
                  </li>
                ))}
              </ul>
            )
          ) : liveError ? (
            <ErrorCard
              message={liveError}
              label="Code sessions error"
              onRetry={() => {
                setLiveState((s) => ({ ...s, error: null }));
                setReload((n) => n + 1);
              }}
            />
          ) : sessions.length === 0 ? (
            <p className="note">{SESSIONS_EMPTY}</p>
          ) : (
            <ul className="rows code-project-list" aria-label={SESSIONS_TITLE}>
              {shown.map((c) => {
                const title = c.title || "Untitled chat";
                const todos = sessionTodos[c.id] ?? [];
                const todoState = todoLoad[c.id];
                const summary = summarizeTodos(todos);
                const openTodos = expandedSession === c.id;
                return (
                  <li key={c.id} className="code-session-row" onContextMenu={(event) => openMenu(event, c.id, false)}>
                    <button
                      type="button"
                      className="code-skill quiet"
                      aria-current={c.id === openSession ? "true" : undefined}
                      disabled={agentBusy && c.id !== openSession}
                      onClick={() => onOpenSession(c.id)}
                    >
                      <span className="card-title">{title}</span>
                      <span className="note">{whenLabel(c.updated)}</span>
                    </button>
                    <button
                      type="button"
                      className="quiet todo-plan-pill"
                      aria-label={summary.total > 0 ? `Plan for ${title}: ${summary.done}/${summary.total}` : `Plan for ${title}`}
                      aria-expanded={openTodos}
                      onClick={() => setExpandedSession((cur) => (cur === c.id ? null : c.id))}
                    >
                      {summary.total > 0 ? `${summary.done}/${summary.total}` : "Plan"}
                    </button>
                    <button
                      type="button"
                      className="quiet code-session-more"
                      aria-label={sessionActionsLabel(title)}
                      aria-haspopup="menu"
                      aria-expanded={menu?.id === c.id && !menu.archived}
                      onClick={(event) => openMenu(event, c.id, false)}
                    >
                      …
                    </button>
                    {openTodos && (
                      <div className="code-session-todos">
                        {summary.total > 0 ? (
                          <TodoPlan
                            todos={todos}
                            conversationId={c.id}
                            surface="code"
                            onTodos={(next) => setSessionTodos((prev) => ({ ...prev, [c.id]: next }))}
                            onAddToBoard={() => void addToBoard(c)}
                            onError={setNote}
                          />
                        ) : todoState?.status === "error" ? (
                          <p className="note warn" role="status">
                            {todoState.error}
                          </p>
                        ) : todoState?.status === "loaded" ? (
                          <p className="note">No plan steps yet.</p>
                        ) : (
                          <p className="note" role="status">
                            Loading plan…
                          </p>
                        )}
                      </div>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
          {!showArchived && sessions.length > SESSIONS_SHOWN && (
            <button type="button" className="quiet" aria-expanded={all} onClick={() => setAll((open) => !open)}>
              {all ? "Show fewer" : `Show all ${sessions.length}`}
            </button>
          )}
        </div>
      )}
      {menu && menuRow && (
        <SessionMenu
          at={menu.at}
          archived={menu.archived}
          onClose={() => setMenu(null)}
          onAddToBoard={() => void addToBoard(menuRow)}
          onArchive={() => void archive(menuRow)}
          onRestore={() => void restore(menuRow)}
          onDelete={() => {
            setMenu(null);
            setConfirm(menuRow);
          }}
        />
      )}
      {confirm && (
        <DeleteSessionDialog title={confirm.title || "Untitled chat"} onCancel={() => setConfirm(null)} onDelete={() => void confirmDelete()} />
      )}
    </div>
  );
}

function SessionMenu({
  at,
  archived,
  onClose,
  onAddToBoard,
  onArchive,
  onRestore,
  onDelete,
}: {
  at: { x: number; y: number };
  archived: boolean;
  onClose: () => void;
  onAddToBoard: () => void;
  onArchive: () => void;
  onRestore: () => void;
  onDelete: () => void;
}) {
  const ref = useDismiss<HTMLDivElement>(true, onClose);
  const first = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    first.current?.focus();
  }, []);
  return (
    <Menu
      ref={ref}
      className="feed-menu tab-menu"
      aria-label="Session actions"
      style={{ left: at.x, top: at.y }}
      onClose={onClose}
    >
      {archived ? (
        <MenuItem
          ref={first}
          onClick={() => {
            onClose();
            onRestore();
          }}
        >
          {RESTORE}
        </MenuItem>
      ) : (
        <>
          <MenuItem
            ref={first}
            onClick={() => {
              onClose();
              onArchive();
            }}
          >
            {ARCHIVE}
          </MenuItem>
          <MenuItem
            onClick={() => {
              onClose();
              onAddToBoard();
            }}
          >
            {ADD_TO_BOARD}
          </MenuItem>
        </>
      )}
      <MenuItem
        className="danger"
        onClick={() => {
          onClose();
          onDelete();
        }}
      >
        {DELETE_SESSION}
      </MenuItem>
    </Menu>
  );
}

function DeleteSessionDialog({ title, onCancel, onDelete }: { title: string; onCancel: () => void; onDelete: () => void }) {
  const cancel = useRef<HTMLButtonElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const question = deleteSessionQuestion(title);
  useModalFocus(box);
  useEffect(() => {
    cancel.current?.focus();
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape") onCancel();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onCancel]);
  return (
    <div className="fix-backdrop" onClick={onCancel}>
      <div
        ref={box}
        className="card fix-window confirm-window"
        role="alertdialog"
        aria-modal="true"
        aria-label={question}
        onClick={(event) => event.stopPropagation()}
      >
        <h2>{question}</h2>
        <p>Moves the session to Recently deleted for 30 days.</p>
        <div className="card-buttons">
          <button ref={cancel} type="button" className="quiet" onClick={onCancel}>
            {CANCEL_DELETE}
          </button>
          <button type="button" className="danger" onClick={onDelete}>
            {DELETE_SESSION}
          </button>
        </div>
      </div>
    </div>
  );
}
