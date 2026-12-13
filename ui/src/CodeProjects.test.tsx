import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatRow, CodeProjects as ProjectList } from "./api";

const api = vi.hoisted(() => ({
  codeProjects: vi.fn<() => Promise<ProjectList>>(),
  codeProjectOpen: vi.fn<(path: string) => Promise<ProjectList>>(),
  codeProjectPick: vi.fn<() => Promise<ProjectList | null>>(),
  codeProjectNew: vi.fn<(name: string) => Promise<ProjectList>>(),
  codeProjectLinkRemote: vi.fn<(url: string, branch?: string | null) => Promise<ProjectList>>(),
  codeProjectSetBranch: vi.fn<(id: string, branch?: string | null) => Promise<ProjectList>>(),
  listChats: vi.fn<() => Promise<ChatRow[]>>(),
  claudeSessionsList: vi.fn<() => Promise<import("./api").ClaudeSessionRow[]>>(),
  claudeSessionImport: vi.fn<(path: string) => Promise<import("./api").ClaudeImport>>(),
  claudeSessionPick: vi.fn<() => Promise<import("./api").ClaudeImport | null>>(),
  getQueue: vi.fn<(conversationId: string) => Promise<import("./api").Queue>>(),
  chatTabRestoreDeleted: vi.fn<(id: string) => Promise<import("./api").ChatTab>>(),
  sessionToggleTodo: vi.fn<(conversationId: string, index: number, done: boolean) => Promise<import("./api").TodoWire[]>>(),
  workboardAddFromSession: vi.fn<(conversationId: string, title?: string) => Promise<import("./api").BoardPage>>(),
}));

const sessions = vi.hoisted(() => ({
  listProjectSessions: vi.fn<(project: string) => Promise<ChatRow[]>>(),
  listArchivedProjectSessions: vi.fn<(project: string) => Promise<ChatRow[]>>(),
  archiveProjectSession: vi.fn<(id: string) => Promise<ChatRow>>(),
  restoreProjectSession: vi.fn<(id: string) => Promise<ChatRow>>(),
  deleteProjectSession: vi.fn<(id: string) => Promise<void>>(),
}));

vi.mock("./api", () => api);
vi.mock("./codeSessionArchive", async () => {
  const actual = await vi.importActual<typeof import("./codeSessionArchive")>("./codeSessionArchive");
  return { ...actual, ...sessions };
});
vi.mock("./when", () => ({ whenLabel: (updated: number) => `at ${updated}` }));

import {
  CodeProjects,
  claudeSessionPreview,
  folderName,
  isCodeSession,
  projectLinkLine,
  projectRulesLine,
  projectSessions,
  ARCHIVE,
  ADD_TO_BOARD,
  ARCHIVED_EMPTY,
  DELETE_SESSION,
  IMPORT_CLAUDE,
  RESTORE,
  IMPORT_CLAUDE_EMPTY,
  IMPORT_CLAUDE_LIST,
  IMPORT_CLAUDE_PICK,
  LINK_REPO,
  PROJECTS_AGENT_BUSY,
  PROJECTS_EMPTY,
  PROJECTS_MISSING,
  PROJECTS_NONE_OPEN,
  PROJECTS_NOT_LISTED,
  PROJECTS_UNSAVED_ASK,
  PROJECTS_UNSAVED_FAILED,
  RULES_NONE,
  SESSIONS_EMPTY,
} from "./CodeProjects";
import {
  isEditorDirty,
  readEditorDraft,
  registerEditorCloseHandlers,
  resetEditorDirtyForTests,
  setEditorDirty,
  writeEditorDraft,
} from "./features/code/editorDirty";

const harbor = {
  id: "p1",
  name: "Harbor",
  path: "/work/harbor",
  current: true,
  missing: false,
  remoteUrl: "https://github.com/org/harbor.git",
  preferredBranch: "beta",
  activeBranch: "feat",
  sync: { ahead: 1, behind: 0, upstream: "origin/feat" },
  rules: [
    { path: "AGENTS.md", kind: "agents" },
    { path: ".cursor/rules/ship.mdc", kind: "cursorRules" },
  ],
};
const dawn = { id: "p2", name: "Dawn", path: "/work/dawn", current: false, missing: false };
const lost = { id: "p3", name: "Lost", path: "/work/lost", current: false, missing: true };

function onHarbor(): ProjectList {
  return { bound: "/work/harbor", projects: [harbor, dawn, lost] };
}

function onDawn(): ProjectList {
  return { bound: "/work/dawn", projects: [{ ...harbor, current: false }, { ...dawn, current: true }, lost] };
}

function chat(id: string, project: string | null, updated: number): ChatRow {
  return { id, title: `Chat ${id}`, created: 1, updated, project };
}

const seeded = [chat("a", "p1", 10), chat("b", "p2", 30), chat("c", "p1", 20), chat("d", null, 40)];

function forProject(project: string, rows: ChatRow[] = seeded): ChatRow[] {
  return rows.filter((row) => row.project === project).sort((a, b) => b.updated - a.updated);
}

function sessionButtons(list: HTMLElement): HTMLElement[] {
  return within(list)
    .getAllByRole("button")
    .filter((button) => button.classList.contains("code-skill"));
}

function show() {
  const calls = {
    onSwitched: vi.fn(),
    onNewSession: vi.fn(),
    onOpenSession: vi.fn(),
    onImportClaude: vi.fn(),
  };
  render(<CodeProjects {...calls} />);
  return calls;
}

describe("CodeProjects", () => {
  beforeEach(() => {
    resetEditorDirtyForTests();
    localStorage.clear();
    for (const fn of Object.values(api)) fn.mockReset();
    api.codeProjects.mockResolvedValue(onHarbor());
    api.listChats.mockResolvedValue(seeded);
    sessions.listProjectSessions.mockImplementation(async (project: string) => forProject(project));
    sessions.listArchivedProjectSessions.mockResolvedValue([]);
    sessions.archiveProjectSession.mockImplementation(async (id: string) => {
      const row = seeded.find((item) => item.id === id);
      return row ?? chat(id, "p1", 1);
    });
    sessions.restoreProjectSession.mockImplementation(async (id: string) => {
      const row = seeded.find((item) => item.id === id);
      return row ?? chat(id, "p1", 1);
    });
    sessions.deleteProjectSession.mockResolvedValue(undefined);
    api.chatTabRestoreDeleted.mockResolvedValue({
      id: "c",
      title: "Chat c",
      pinned: false,
      updated: 20,
      main: false,
    });
    api.claudeSessionsList.mockResolvedValue([]);
    api.claudeSessionImport.mockResolvedValue({
      title: "Fix the auth bug",
      cwd: "/work/harbor",
      turns: [{ role: "user", text: "fix auth" }],
      files: ["/work/harbor/src/auth.rs"],
      context: "## Imported Claude Code session\n\nTitle: Fix the auth bug\n",
    });
    api.claudeSessionPick.mockResolvedValue(null);
    api.workboardAddFromSession.mockResolvedValue({
      columns: [],
      archived: [],
      stamp: 1,
      swept: null,
      queueNote: null,
    });
  });

  it("names the open project and lists only its sessions, newest first", async () => {
    const calls = show();
    expect(await screen.findByText("Harbor")).toBeInTheDocument();
    expect(screen.getByText("/work/harbor")).toBeInTheDocument();
    expect(screen.getByText(/https:\/\/github.com\/org\/harbor.git · on feat · PR base beta · 1 ahead, 0 behind/)).toBeInTheDocument();
    expect(screen.getByText(/Rules: AGENTS.md, \.cursor\/rules\/ship\.mdc/)).toBeInTheDocument();
    const rows = sessionButtons(await screen.findByRole("list", { name: "Sessions" }));
    expect(rows.map((r) => r.textContent)).toEqual(["Chat cat 20", "Chat aat 10"]);
    await userEvent.click(rows[0]);
    expect(calls.onOpenSession).toHaveBeenCalledWith("c");
    await userEvent.click(screen.getByRole("button", { name: "New session" }));
    expect(calls.onNewSession).toHaveBeenCalledTimes(1);
    // The project list stays folded until asked for.
    expect(screen.queryByRole("list", { name: "Projects" })).not.toBeInTheDocument();
  });

  it("links a remote repo URL and opens the clone", async () => {
    api.codeProjectLinkRemote.mockResolvedValue({
      bound: "/work/app",
      projects: [
        { ...harbor, current: false },
        {
          id: "p9",
          name: "app",
          path: "/work/app",
          current: true,
          missing: false,
          remoteUrl: "https://github.com/org/app.git",
          preferredBranch: "beta",
          activeBranch: "beta",
          rules: [{ path: "AGENTS.md", kind: "agents" }],
        },
      ],
    });
    const calls = show();
    await userEvent.click(await screen.findByRole("button", { name: LINK_REPO }));
    await userEvent.type(screen.getByLabelText("Repo URL"), "https://github.com/org/app.git");
    await userEvent.type(screen.getByLabelText("Preferred branch"), "beta");
    await userEvent.click(screen.getByRole("button", { name: "Link" }));
    expect(api.codeProjectLinkRemote).toHaveBeenCalledWith("https://github.com/org/app.git", "beta");
    expect(await screen.findByText("/work/app")).toBeInTheDocument();
    expect(calls.onSwitched).toHaveBeenCalledTimes(1);
  });

  it("switches to another project, shows its sessions and tells the tab", async () => {
    api.codeProjectOpen.mockResolvedValue(onDawn());
    const calls = show();
    await userEvent.click(await screen.findByRole("button", { name: "Switch project" }));
    const list = screen.getByRole("list", { name: "Projects" });
    expect(within(list).getByRole("button", { name: /Harbor/ })).toBeDisabled();
    expect(within(list).getByRole("button", { name: /Lost/ })).toHaveTextContent(PROJECTS_MISSING);
    await userEvent.click(within(list).getByRole("button", { name: /Dawn/ }));
    expect(api.codeProjectOpen).toHaveBeenCalledWith("/work/dawn");
    await waitFor(() => expect(calls.onSwitched).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("list", { name: "Projects" })).not.toBeInTheDocument();
    const rows = sessionButtons(screen.getByRole("list", { name: "Sessions" }));
    expect(rows.map((r) => r.textContent)).toEqual(["Chat bat 30"]);
    expect(screen.getByText("/work/dawn")).toBeInTheDocument();
  });

  it("asks before a project change throws away the editor's unsaved edits, and saves them first", async () => {
    api.codeProjectOpen.mockResolvedValue(onDawn());
    const save = vi.fn(async () => setEditorDirty(false, null));
    registerEditorCloseHandlers({ save, discard: vi.fn() });
    setEditorDirty(true, "README.md");
    const calls = show();
    await userEvent.click(await screen.findByRole("button", { name: "Switch project" }));
    const list = screen.getByRole("list", { name: "Projects" });
    await userEvent.click(within(list).getByRole("button", { name: /Dawn/ }));
    const ask = screen.getByRole("group", { name: PROJECTS_UNSAVED_ASK });
    expect(ask).toHaveTextContent("README.md has edits that aren't saved.");
    expect(api.codeProjectOpen).not.toHaveBeenCalled();

    await userEvent.click(within(ask).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("group", { name: PROJECTS_UNSAVED_ASK })).toBeNull();
    expect(api.codeProjectOpen).not.toHaveBeenCalled();
    expect(isEditorDirty()).toBe(true);

    await userEvent.click(within(list).getByRole("button", { name: /Dawn/ }));
    await userEvent.click(
      within(screen.getByRole("group", { name: PROJECTS_UNSAVED_ASK })).getByRole("button", { name: "Save" }),
    );
    expect(save).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(api.codeProjectOpen).toHaveBeenCalledWith("/work/dawn"));
    await waitFor(() => expect(calls.onSwitched).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("group", { name: PROJECTS_UNSAVED_ASK })).toBeNull();
  });

  it("keeps the project when the editor's save fails", async () => {
    const save = vi.fn(async () => {});
    registerEditorCloseHandlers({ save, discard: vi.fn() });
    setEditorDirty(true, "README.md");
    const calls = show();
    await userEvent.click(await screen.findByRole("button", { name: "Switch project" }));
    await userEvent.click(within(screen.getByRole("list", { name: "Projects" })).getByRole("button", { name: /Dawn/ }));
    await userEvent.click(
      within(screen.getByRole("group", { name: PROJECTS_UNSAVED_ASK })).getByRole("button", { name: "Save" }),
    );
    expect(save).toHaveBeenCalledTimes(1);
    expect(await screen.findByText(PROJECTS_UNSAVED_FAILED)).toBeInTheDocument();
    expect(screen.getByRole("group", { name: PROJECTS_UNSAVED_ASK })).toBeInTheDocument();
    expect(api.codeProjectOpen).not.toHaveBeenCalled();
    expect(calls.onSwitched).not.toHaveBeenCalled();
  });

  it("Discard drops the edits and their draft, then changes project", async () => {
    api.codeProjectOpen.mockResolvedValue(onDawn());
    const discard = vi.fn();
    registerEditorCloseHandlers({ save: vi.fn(async () => {}), discard });
    setEditorDirty(true, "README.md");
    writeEditorDraft({ path: "README.md", text: "x# Demo\n", saved: "# Demo\n", root: "/work/harbor" });
    const calls = show();
    await userEvent.click(await screen.findByRole("button", { name: "Switch project" }));
    await userEvent.click(within(screen.getByRole("list", { name: "Projects" })).getByRole("button", { name: /Dawn/ }));
    await userEvent.click(
      within(screen.getByRole("group", { name: PROJECTS_UNSAVED_ASK })).getByRole("button", { name: "Discard" }),
    );
    expect(discard).toHaveBeenCalledTimes(1);
    expect(isEditorDirty()).toBe(false);
    expect(readEditorDraft()).toBeNull();
    expect(api.codeProjectOpen).toHaveBeenCalledWith("/work/dawn");
    await waitFor(() => expect(calls.onSwitched).toHaveBeenCalledTimes(1));
  });

  it("offers no Save for edits whose editor can't save them", async () => {
    setEditorDirty(true, "README.md");
    show();
    await userEvent.click(await screen.findByRole("button", { name: "Open folder…" }));
    const ask = screen.getByRole("group", { name: PROJECTS_UNSAVED_ASK });
    expect(ask).toHaveTextContent("README.md has edits that can't be saved from here.");
    expect(within(ask).queryByRole("button", { name: "Save" })).toBeNull();
    expect(api.codeProjectPick).not.toHaveBeenCalled();
  });

  it("opens a picked folder, and a closed picker changes nothing", async () => {
    api.codeProjectPick.mockResolvedValueOnce(null);
    const calls = show();
    await userEvent.click(await screen.findByRole("button", { name: "Open folder…" }));
    await waitFor(() => expect(api.codeProjectPick).toHaveBeenCalledTimes(1));
    expect(calls.onSwitched).not.toHaveBeenCalled();
    expect(screen.getByText("/work/harbor")).toBeInTheDocument();

    api.codeProjectPick.mockResolvedValueOnce(onDawn());
    await userEvent.click(screen.getByRole("button", { name: "Open folder…" }));
    expect(await screen.findByText("/work/dawn")).toBeInTheDocument();
    expect(calls.onSwitched).toHaveBeenCalledTimes(1);
  });

  it("makes a new project from a name and opens it", async () => {
    api.codeProjectNew.mockResolvedValue({
      bound: "/work/night-watch",
      projects: [{ ...harbor, current: false }, { id: "p9", name: "Night watch", path: "/work/night-watch", current: true, missing: false }],
    });
    const calls = show();
    await userEvent.click(await screen.findByRole("button", { name: "New project" }));
    expect(screen.getByRole("button", { name: "Create" })).toBeDisabled();
    await userEvent.type(screen.getByLabelText("Project name"), "  Night watch {Enter}");
    expect(api.codeProjectNew).toHaveBeenCalledWith("Night watch");
    expect(await screen.findByText("/work/night-watch")).toBeInTheDocument();
    expect(screen.queryByLabelText("Project name")).not.toBeInTheDocument();
    expect(screen.getByText(SESSIONS_EMPTY)).toBeInTheDocument();
    expect(calls.onSwitched).toHaveBeenCalledTimes(1);
  });

  it("starts on the project list when no project is open", async () => {
    api.codeProjects.mockResolvedValue({ bound: "", projects: [{ ...harbor, current: false }] });
    show();
    expect(await screen.findByText(PROJECTS_NONE_OPEN)).toBeInTheDocument();
    expect(within(screen.getByRole("list", { name: "Projects" })).getByRole("button", { name: /Harbor/ })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Switch project" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "New session" })).not.toBeInTheDocument();
  });

  it("says so when there are no projects at all", async () => {
    api.codeProjects.mockResolvedValue({ bound: "", projects: [] });
    show();
    expect(await screen.findByText(PROJECTS_EMPTY)).toBeInTheDocument();
  });

  it("offers to add an open folder that is not in the list", async () => {
    api.codeProjects.mockResolvedValue({ bound: "/tmp/scratch", projects: [{ ...harbor, current: false }] });
    api.codeProjectOpen.mockResolvedValue({
      bound: "/tmp/scratch",
      projects: [{ ...harbor, current: false }, { id: "p8", name: "scratch", path: "/tmp/scratch", current: true, missing: false }],
    });
    const calls = show();
    expect(await screen.findByText(PROJECTS_NOT_LISTED, { exact: false })).toBeInTheDocument();
    expect(screen.getByText("scratch")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Add to projects" }));
    expect(api.codeProjectOpen).toHaveBeenCalledWith("/tmp/scratch");
    expect(await screen.findByRole("button", { name: "New session" })).toBeInTheDocument();
    // The folder did not change, so the rest of the tab is left as it is.
    expect(calls.onSwitched).not.toHaveBeenCalled();
  });

  it("shows why a switch failed and stays on the open project", async () => {
    api.codeProjectOpen.mockRejectedValue("The project list couldn't be read, so nothing was changed.");
    const calls = show();
    await userEvent.click(await screen.findByRole("button", { name: "Switch project" }));
    await userEvent.click(screen.getByRole("button", { name: /Dawn/ }));
    expect(await screen.findByRole("status")).toHaveTextContent("The project list couldn't be read, so nothing was changed.");
    expect(screen.getByText("/work/harbor")).toBeInTheDocument();
    expect(calls.onSwitched).not.toHaveBeenCalled();
  });

  it("folds a long session list until Show all", async () => {
    const many = Array.from({ length: 8 }, (_, i) => chat(`s${i}`, "p1", i + 1));
    sessions.listProjectSessions.mockResolvedValue(many);
    sessions.listArchivedProjectSessions.mockResolvedValue([chat("old", "p1", 1), chat("older", "p1", 2)]);
    show();
    const list = await screen.findByRole("list", { name: "Sessions" });
    expect(sessionButtons(list)).toHaveLength(6);
    expect(await screen.findByRole("button", { name: "Archived (2)" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Show all 8" }));
    expect(sessionButtons(list)).toHaveLength(8);
  });

  it("holds the project and the other sessions while the agent replies", async () => {
    const calls = {
      onSwitched: vi.fn(),
      onNewSession: vi.fn(),
      onOpenSession: vi.fn(),
      onImportClaude: vi.fn(),
    };
    render(<CodeProjects {...calls} agentBusy openSession="c" />);
    const rows = sessionButtons(await screen.findByRole("list", { name: "Sessions" }));
    expect(rows[0]).toHaveAttribute("aria-current", "true");
    expect(rows[0]).toBeEnabled();
    expect(rows[1]).not.toHaveAttribute("aria-current");
    expect(rows[1]).toBeDisabled();
    expect(screen.getByRole("button", { name: "New session" })).toBeDisabled();
    expect(screen.getByRole("button", { name: IMPORT_CLAUDE })).toBeDisabled();
    await userEvent.click(screen.getByRole("button", { name: "Switch project" }));
    await userEvent.click(within(screen.getByRole("list", { name: "Projects" })).getByRole("button", { name: /Dawn/ }));
    expect(screen.getByRole("status")).toHaveTextContent(PROJECTS_AGENT_BUSY);
    expect(api.codeProjectOpen).not.toHaveBeenCalled();
    expect(calls.onSwitched).not.toHaveBeenCalled();
  });

  it("lists matching Claude sessions and imports one into the Code thread", async () => {
    api.claudeSessionsList.mockResolvedValue([
      {
        id: "sess-a",
        title: "Fix the auth bug",
        cwd: "/work/harbor",
        path: "/home/user/.claude/projects/-work-harbor/sess-a.jsonl",
        turnCount: 3,
        updatedMs: 1_700_000_000_000,
        matchesWorkspace: true,
      },
    ]);
    const calls = show();
    await userEvent.click(await screen.findByRole("button", { name: IMPORT_CLAUDE }));
    expect(api.claudeSessionsList).toHaveBeenCalledTimes(1);
    const list = await screen.findByRole("list", { name: IMPORT_CLAUDE_LIST });
    expect(within(list).getByText("Fix the auth bug")).toBeInTheDocument();
    expect(within(list).getByText(/3 turns · at 1700000000000/)).toBeInTheDocument();
    await userEvent.click(within(list).getByRole("button", { name: /Fix the auth bug/ }));
    expect(api.claudeSessionImport).toHaveBeenCalledWith(
      "/home/user/.claude/projects/-work-harbor/sess-a.jsonl",
    );
    await waitFor(() =>
      expect(calls.onImportClaude).toHaveBeenCalledWith(
        expect.stringContaining("Imported Claude Code session"),
      ),
    );
    expect(screen.queryByRole("list", { name: IMPORT_CLAUDE_LIST })).not.toBeInTheDocument();
  });

  it("shows an empty Claude picker and can pick a session file", async () => {
    api.claudeSessionsList.mockResolvedValue([]);
    api.claudeSessionPick.mockResolvedValueOnce({
      title: "Picked",
      turns: [],
      files: [],
      context: "## Imported Claude Code session\n\nTitle: Picked\n",
    });
    const calls = show();
    await userEvent.click(await screen.findByRole("button", { name: IMPORT_CLAUDE }));
    expect(await screen.findByText(IMPORT_CLAUDE_EMPTY)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: IMPORT_CLAUDE_PICK }));
    expect(api.claudeSessionPick).toHaveBeenCalledTimes(1);
    await waitFor(() =>
      expect(calls.onImportClaude).toHaveBeenCalledWith(expect.stringContaining("Title: Picked")),
    );
  });

  it("tells the tab the app's folder, and reads the project and its sessions again when told", async () => {
    const calls = {
      onSwitched: vi.fn(),
      onNewSession: vi.fn(),
      onOpenSession: vi.fn(),
      onImportClaude: vi.fn(),
    };
    const onFolder = vi.fn();
    const view = render(<CodeProjects {...calls} onFolder={onFolder} refresh={1} />);
    await waitFor(() => expect(onFolder).toHaveBeenCalledWith("/work/harbor"));
    expect(sessions.listProjectSessions).toHaveBeenCalledWith("p1");
    // A command typed in the agent window moved the app to Dawn meanwhile.
    api.codeProjects.mockResolvedValue(onDawn());
    sessions.listProjectSessions.mockImplementation(async (project: string) =>
      project === "p2" ? [chat("z", "p2", 50)] : [],
    );
    view.rerender(<CodeProjects {...calls} onFolder={onFolder} refresh={2} />);
    expect(await screen.findByRole("button", { name: /^Chat z/ })).toBeInTheDocument();
    expect(sessions.listProjectSessions).toHaveBeenCalledWith("p2");
    expect(api.codeProjects).toHaveBeenCalledTimes(2);
    // The folder is reported from an effect after the project list lands, which
    // can commit after the chat list, so wait for it rather than read it once.
    await waitFor(() => expect(onFolder).toHaveBeenLastCalledWith("/work/dawn"));
    expect(calls.onSwitched).not.toHaveBeenCalled();
  });

  it("offers Archive and Delete from the overflow button and the context menu", async () => {
    show();
    const list = await screen.findByRole("list", { name: "Sessions" });
    const actions = within(list).getByRole("button", { name: "Session actions for Chat c" });
    expect(actions).toHaveAttribute("aria-haspopup", "menu");
    actions.focus();
    expect(actions).toHaveFocus();
    await userEvent.click(actions);
    expect(screen.getByRole("menuitem", { name: ARCHIVE })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: DELETE_SESSION })).toBeInTheDocument();
    await userEvent.keyboard("{Escape}");
    fireEvent.contextMenu(sessionButtons(list)[0]);
    expect(screen.getByRole("menuitem", { name: ARCHIVE })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: DELETE_SESSION })).toBeInTheDocument();
  });

  it("flips the session menu at the bottom-right via the shared Menu and Home/End walk items", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 400 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 300 });
    const spy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.getAttribute("role") === "menu") {
        const left = Number.parseFloat(this.style.left || "350");
        const top = Number.parseFloat(this.style.top || "250");
        return {
          left,
          top,
          width: 160,
          height: 140,
          right: left + 160,
          bottom: top + 140,
          x: left,
          y: top,
          toJSON: () => ({}),
        } as DOMRect;
      }
      return {
        left: 350,
        right: 380,
        top: 220,
        bottom: 250,
        width: 30,
        height: 30,
        x: 350,
        y: 220,
        toJSON: () => ({}),
      } as DOMRect;
    });
    show();
    const list = await screen.findByRole("list", { name: "Sessions" });
    fireEvent.contextMenu(sessionButtons(list)[0], { clientX: 350, clientY: 250 });
    const menu = await screen.findByRole("menu", { name: "Session actions" });
    expect(menu).toHaveAttribute("data-align", "end");
    expect(menu).toHaveAttribute("data-side", "top");
    const box = menu.getBoundingClientRect();
    expect(box.left).toBeGreaterThanOrEqual(8);
    expect(box.top).toBeGreaterThanOrEqual(8);
    expect(box.right).toBeLessThanOrEqual(window.innerWidth - 8);
    expect(box.bottom).toBeLessThanOrEqual(window.innerHeight - 8);
    const first = screen.getByRole("menuitem", { name: ARCHIVE });
    const last = screen.getByRole("menuitem", { name: DELETE_SESSION });
    first.focus();
    await userEvent.keyboard("{End}");
    expect(last).toHaveFocus();
    await userEvent.keyboard("{Home}");
    expect(first).toHaveFocus();
    spy.mockRestore();
  });

  it("moves an archived session to Archived and restores it in updated order", async () => {
    show();
    const list = await screen.findByRole("list", { name: "Sessions" });
    fireEvent.contextMenu(sessionButtons(list)[0]);
    await userEvent.click(screen.getByRole("menuitem", { name: ARCHIVE }));
    expect(sessions.archiveProjectSession).toHaveBeenCalledWith("c");
    expect(sessionButtons(screen.getByRole("list", { name: "Sessions" })).map((row) => row.textContent)).toEqual([
      "Chat aat 10",
    ]);
    await userEvent.click(screen.getByRole("button", { name: "Archived (1)" }));
    const archived = screen.getByRole("list", { name: "Archived" });
    expect(within(archived).getByText("Chat c")).toBeInTheDocument();
    await userEvent.click(within(archived).getByRole("button", { name: RESTORE }));
    expect(sessions.restoreProjectSession).toHaveBeenCalledWith("c");
    const back = sessionButtons(screen.getByRole("list", { name: "Sessions" }));
    expect(back.map((row) => row.textContent)).toEqual(["Chat cat 20", "Chat aat 10"]);
  });

  it("keeps the row when Delete is cancelled and removes it when Delete is confirmed", async () => {
    const calls = show();
    const list = await screen.findByRole("list", { name: "Sessions" });
    await userEvent.click(within(list).getByRole("button", { name: "Session actions for Chat c" }));
    await userEvent.click(screen.getByRole("menuitem", { name: DELETE_SESSION }));
    const dialog = screen.getByRole("alertdialog", { name: "Delete Chat c?" });
    expect(dialog).toHaveTextContent("Delete Chat c?");
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(sessions.deleteProjectSession).not.toHaveBeenCalled();
    expect(sessionButtons(screen.getByRole("list", { name: "Sessions" }))).toHaveLength(2);

    await userEvent.click(within(list).getByRole("button", { name: "Session actions for Chat c" }));
    await userEvent.click(screen.getByRole("menuitem", { name: DELETE_SESSION }));
    await userEvent.click(within(screen.getByRole("alertdialog", { name: "Delete Chat c?" })).getByRole("button", { name: DELETE_SESSION }));
    expect(sessions.deleteProjectSession).toHaveBeenCalledTimes(1);
    expect(sessions.deleteProjectSession).toHaveBeenCalledWith("c");
    expect(calls.onOpenSession).not.toHaveBeenCalled();
    await waitFor(() => expect(sessionButtons(screen.getByRole("list", { name: "Sessions" }))).toHaveLength(1));
    expect(screen.queryByRole("list", { name: "Archived" })).not.toBeInTheDocument();

    const status = await screen.findByRole("status");
    expect(status).toHaveTextContent("Moved to Recently deleted");
    await userEvent.click(within(status).getByRole("button", { name: "Undo" }));
    expect(api.chatTabRestoreDeleted).toHaveBeenCalledWith("c");
    await waitFor(() => expect(sessionButtons(screen.getByRole("list", { name: "Sessions" }))).toHaveLength(2));
  });

  it("tells the tab when the open session is deleted and hides it from Archived", async () => {
    const onSessionDeleted = vi.fn();
    render(
      <CodeProjects
        onSwitched={vi.fn()}
        onNewSession={vi.fn()}
        onOpenSession={vi.fn()}
        openSession="c"
        onSessionDeleted={onSessionDeleted}
      />,
    );
    const list = await screen.findByRole("list", { name: "Sessions" });
    await userEvent.click(within(list).getByRole("button", { name: "Session actions for Chat c" }));
    await userEvent.click(screen.getByRole("menuitem", { name: DELETE_SESSION }));
    await userEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: DELETE_SESSION }));
    await waitFor(() => expect(onSessionDeleted).toHaveBeenCalledWith("c"));
    await userEvent.click(screen.getByRole("button", { name: "Archived (0)" }));
    expect(screen.getByText(ARCHIVED_EMPTY)).toBeInTheDocument();
    expect(screen.queryByText("Chat c")).not.toBeInTheDocument();
  });

  it("elevates Open folder as the single primary action in empty state and New session when open", async () => {
    api.codeProjects.mockResolvedValueOnce({ bound: "", projects: [] });
    const first = show();
    expect(await screen.findByText(PROJECTS_EMPTY)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Open folder…" })).toHaveClass("cta");
    expect(screen.getByRole("button", { name: LINK_REPO })).toHaveClass("quiet");
    expect(screen.getByRole("button", { name: "New project" })).toHaveClass("quiet");
    expect(document.querySelectorAll(".code-projects .cta")).toHaveLength(1);

    api.codeProjects.mockResolvedValueOnce(onHarbor());
    const second = render(<CodeProjects {...first} refresh={1} />);
    expect(await within(second.container).findByRole("button", { name: "New session" })).toHaveClass("cta");
    expect(within(second.container).getByRole("button", { name: "Switch project" })).toHaveClass("quiet");
    expect(second.container.querySelectorAll(".code-projects .cta")).toHaveLength(1);
  });

  it("toggles Working branch behind Set branch… and saves the branch override", async () => {
    api.codeProjectSetBranch.mockResolvedValue(onHarbor());
    show();
    await screen.findByText("Harbor");
    expect(screen.queryByLabelText("Working branch")).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Set branch…" }));
    const input = screen.getByLabelText("Working branch");
    await userEvent.type(input, "release");
    await userEvent.click(screen.getByRole("button", { name: "Set branch" }));
    expect(api.codeProjectSetBranch).toHaveBeenCalledWith("p1", "release");
  });

  it("sets the branch without asking about unsaved edits, since the project stays open", async () => {
    api.codeProjectSetBranch.mockResolvedValue(onHarbor());
    setEditorDirty(true, "README.md");
    show();
    await userEvent.click(await screen.findByRole("button", { name: "Set branch…" }));
    await userEvent.type(screen.getByLabelText("Working branch"), "release");
    await userEvent.click(screen.getByRole("button", { name: "Set branch" }));
    expect(api.codeProjectSetBranch).toHaveBeenCalledWith("p1", "release");
    expect(screen.queryByRole("group", { name: PROJECTS_UNSAVED_ASK })).toBeNull();
  });
});

describe("helpers", () => {
  it("folderName takes the last part of either kind of path", () => {
    expect(folderName("/work/harbor/")).toBe("harbor");
    expect(folderName("C:\\Users\\user\\dawn")).toBe("dawn");
  });

  it("projectSessions keeps one project's chats, newest first", () => {
    const rows = [chat("a", "p1", 10), chat("b", "p2", 30), chat("c", "p1", 20)];
    expect(projectSessions(rows, "p1").map((r) => r.id)).toEqual(["c", "a"]);
    expect(projectSessions(rows, "p4")).toEqual([]);
  });

  it("isCodeSession is true only for non-Main project-bound chats", () => {
    expect(isCodeSession({ project: "p1" })).toBe(true);
    expect(isCodeSession({ project: "p1", main: true })).toBe(false);
    expect(isCodeSession({ project: null })).toBe(false);
    expect(isCodeSession({})).toBe(false);
  });

  it("projectLinkLine and projectRulesLine summarize the open project", () => {
    expect(projectLinkLine(harbor)).toBe(
      "https://github.com/org/harbor.git · on feat · PR base beta · 1 ahead, 0 behind",
    );
    expect(projectRulesLine(harbor)).toBe("Rules: AGENTS.md, .cursor/rules/ship.mdc");
    expect(projectLinkLine({ ...harbor, remoteUrl: null, sync: null, activeBranch: null })).toBe(
      "Local folder · on beta",
    );
    expect(projectRulesLine({ ...harbor, rules: [] })).toBe(RULES_NONE);
  });

  it("claudeSessionPreview shows turn count and when", () => {
    expect(
      claudeSessionPreview({
        id: "s1",
        title: "Auth",
        path: "/home/user/.claude/projects/-work-harbor/s1.jsonl",
        turnCount: 1,
        updatedMs: 42,
        matchesWorkspace: true,
      }),
    ).toBe("1 turn · at 42");
    expect(
      claudeSessionPreview({
        id: "s2",
        title: "Auth",
        path: "/home/user/.claude/projects/-work-harbor/s2.jsonl",
        turnCount: 3,
        updatedMs: 99,
        matchesWorkspace: true,
      }),
    ).toBe("3 turns · at 99");
  });

  it("offers Add to board in session actions and links the session", async () => {
    show();
    const list = await screen.findByRole("list", { name: "Sessions" });
    await userEvent.click(within(list).getByRole("button", { name: "Session actions for Chat c" }));
    await userEvent.click(screen.getByRole("menuitem", { name: ADD_TO_BOARD }));
    expect(api.workboardAddFromSession).toHaveBeenCalledWith("c", "Chat c");
  });

  it("loads Code session todos lazily on expand and toggles TodoPlan inline", async () => {
    api.getQueue.mockResolvedValue({
      tasks: [],
      todos: [
        { id: "1", content: "Inspect logs", status: "completed", how: "tail", state: "done" },
        { id: "2", content: "Fix bug", status: "in_progress", state: "running" },
      ],
    });
    api.sessionToggleTodo.mockResolvedValue([
      { id: "1", content: "Inspect logs", status: "completed", how: "tail" },
      { id: "2", content: "Fix bug", status: "completed" },
    ]);
    show();
    const pill = await screen.findByRole("button", { name: "Plan for Chat c" });
    expect(api.getQueue).not.toHaveBeenCalled();
    expect(pill).toHaveAttribute("aria-expanded", "false");
    await userEvent.click(pill);
    await waitFor(() => expect(api.getQueue).toHaveBeenCalledTimes(1));
    expect(api.getQueue).toHaveBeenCalledWith("c");
    const counted = await screen.findByRole("button", { name: "Plan for Chat c: 1/2" });
    expect(counted).toHaveAttribute("aria-expanded", "true");
    await userEvent.click(screen.getByRole("checkbox", { name: "Fix bug" }));
    expect(api.sessionToggleTodo).toHaveBeenCalledWith("c", 1, true);
  });

  it("shows ErrorCard with Retry instead of false empty state when listProjectSessions fails", async () => {
    sessions.listProjectSessions.mockRejectedValueOnce(new Error("sessions store unavailable"));
    show();
    const alert = await screen.findByRole("alert", { name: "Code sessions error" });
    expect(alert).toHaveTextContent("sessions store unavailable");
    expect(screen.queryByText(SESSIONS_EMPTY)).not.toBeInTheDocument();
    await userEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("list", { name: "Sessions" })).toBeInTheDocument();
  });

  it("isolates Preferred branch and Working branch inputs across forms", async () => {
    show();
    await screen.findByText("Harbor");
    await userEvent.click(screen.getByRole("button", { name: LINK_REPO }));
    await userEvent.type(screen.getByLabelText("Preferred branch"), "feat-link");
    await userEvent.click(screen.getByRole("button", { name: "Set branch…" }));
    const workInput = screen.getByLabelText("Working branch");
    expect(workInput).toHaveValue("");
    await userEvent.type(workInput, "feat-work");
    await userEvent.click(screen.getByRole("button", { name: LINK_REPO }));
    expect(screen.getByLabelText("Preferred branch")).toHaveValue("");
  });

  it("shows archived load errors separately on the Archived tab and notifies Undo restore", async () => {
    const onSessionRestored = vi.fn();
    sessions.listArchivedProjectSessions.mockRejectedValueOnce(new Error("archive index corrupt"));
    render(<CodeProjects onSwitched={() => {}} onNewSession={() => {}} onOpenSession={() => {}} onSessionRestored={onSessionRestored} />);
    expect(await screen.findByRole("list", { name: "Sessions" })).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: /Archived/ }));
    const alert = await screen.findByRole("alert", { name: "Archived Code sessions error" });
    expect(alert).toHaveTextContent("archive index corrupt");
    await userEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    await userEvent.click(screen.getByRole("button", { name: /Archived/ }));

    await userEvent.click(await screen.findByRole("button", { name: "Session actions for Chat c" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Delete" }));
    await userEvent.click(
      within(screen.getByRole("alertdialog", { name: "Delete Chat c?" })).getByRole("button", {
        name: "Delete",
      }),
    );
    await userEvent.click(await screen.findByRole("button", { name: "Undo" }));
    expect(onSessionRestored).toHaveBeenCalledWith("c");
  });

  it("shows empty message and error status when expanding an empty or failing Plan", async () => {
    api.getQueue
      .mockResolvedValueOnce({ tasks: [], todos: [] })
      .mockRejectedValueOnce(new Error("queue unavailable"));
    show();
    const pill = await screen.findByRole("button", { name: "Plan for Chat c" });
    await userEvent.click(pill);
    expect(await screen.findByText("No plan steps yet.")).toBeVisible();

    const otherPill = screen.getByRole("button", { name: "Plan for Chat a" });
    await userEvent.click(otherPill);
    expect(await screen.findByRole("status")).toHaveTextContent("queue unavailable");
  });
});
