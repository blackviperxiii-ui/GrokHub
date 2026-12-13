import "@testing-library/jest-dom/vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  CodeBuiltin,
  CodeDeployPlan,
  CodeDiff,
  CodeFileListing,
  CodeRange,
  CodeRangeChanges,
  CodeRepo,
  VstackStatus,
} from "./api";

const api = vi.hoisted(() => ({
  codeRepo: vi.fn<() => Promise<CodeRepo>>(),
  codeDiff: vi.fn<(path: string) => Promise<CodeDiff>>(),
  codeRangeChanges: vi.fn<(range: CodeRange) => Promise<CodeRangeChanges>>(),
  codeRangeDiff: vi.fn<(path: string, range: CodeRange) => Promise<CodeDiff>>(),
  codeTurnMark: vi.fn(() => Promise.resolve()),
  codeBuiltins: vi.fn<() => Promise<CodeBuiltin[]>>(),
  codeTestPlan: vi.fn<(command?: string | null) => Promise<{ command: string; remembered: string | null }>>(),
  codeTestRun: vi.fn<(command: string) => Promise<{ command: string; exit: number; output: string; cut: boolean }>>(),
  codeRunStop: vi.fn<() => Promise<boolean>>(),
  codeFilesList: vi.fn<(path: string) => Promise<CodeFileListing>>(),
  codeFileRead: vi.fn(),
  codeFileWrite: vi.fn(),
  onCodeRun: vi.fn(() => Promise.resolve(() => {})),
  codeShipPlan: vi.fn((action: "push" | "pr") =>
    Promise.resolve({
      action,
      branch: "beta",
      command: "git push --porcelain origin HEAD:refs/heads/beta",
      blocked: null,
      autoBase: "beta",
      appMade: false,
      prUrl: null,
      skipsHook: false,
    }),
  ),
  codeShipRun: vi.fn(),
  codeNewBranch: vi.fn(),
  codeActivity: vi.fn(() => Promise.resolve([])),
  codeDeployPlan: vi.fn<() => Promise<CodeDeployPlan>>(),
  codeDeployRun: vi.fn<(command: string) => Promise<{ command: string; exit: number; output: string; cut: boolean }>>(),
  onCodeDeployRun: vi.fn(() => Promise.resolve(() => {})),
  codeSessionBind: vi.fn<(conversationId: string) => Promise<string>>(),
  codeSessionLead: vi.fn<(conversationId: string) => Promise<boolean>>(),
  codeSessionLeft: vi.fn<(conversationId: string) => Promise<{ goal: string; next: string; blocker: string } | null>>(),
  codeSessionResume: vi.fn<(conversationId: string) => Promise<string>>(),
  codePanelState: vi.fn(),
  codePanelSettingsSave: vi.fn(),
  codePanelBackupRestore: vi.fn(),
  boardWatchView: vi.fn(),
  boardWatchSave: vi.fn(),
  boardWatchBoards: vi.fn(),
  vstackSyncStatus: vi.fn(),
  vstackSyncNow: vi.fn(),
  loadChat: vi.fn(),
}));

vi.mock("./api", () => api);
// The conversation pane has its own tests; here it shows what it was told and
// reports a session and a reply the way the real one does.
vi.mock("./Chat", async () => {
  const { useEffect, useState } = await import("react");
  let made = 0;
  interface StubProps {
    embedded?: boolean;
    active?: boolean;
    prefill?: { text: string; conversationId?: string; send?: boolean; shown?: string };
    open?: { id: string };
    onConversation?: (id: string) => void;
    onBusy?: (busy: boolean) => void;
    onRan?: () => void;
    deleted?: { n: number };
  }
  function Chat({ embedded, active, prefill, open, onConversation, onBusy, onRan, deleted }: StubProps) {
    const [busy, setBusy] = useState(false);
    const id = open?.id ?? prefill?.conversationId ?? "shell-first";
    useEffect(() => onConversation?.(id), [id, onConversation]);
    useEffect(() => onBusy?.(busy), [busy, onBusy]);
    return (
      <div data-testid="agent-chat" data-embedded={String(embedded)} data-active={String(active)}>
        <span>session {id}</span>
        <span>{prefill?.send ? `sent [${prefill.text}]` : `box [${prefill?.text ?? ""}]`}</span>
        {prefill?.shown && <span>shown [{prefill.shown}]</span>}
        <span>deleted {deleted?.n ?? 0}</span>
        <button type="button" onClick={onRan}>
          stub slash
        </button>
        <button type="button" onClick={() => setBusy((now) => !now)}>
          stub reply
        </button>
      </div>
    );
  }
  return { Chat, newConversationId: () => `shell-new-${++made}` };
});
vi.mock("./Agents", () => ({
  Agents: (p: {
    conversationId?: string;
    active?: boolean;
    live?: boolean;
    onOpenChat?: () => void;
    onAsk?: (text: string) => void;
    onShipped?: () => void;
  }) => (
    <div
      data-testid="agent-tasks"
      data-active={String(p.active)}
      data-live={String(p.live)}
      data-links={String(Boolean(p.onOpenChat))}
      data-asks={String(Boolean(p.onAsk))}
    >
      tasks of {p.conversationId}
      <button type="button" onClick={() => p.onAsk?.("review the change")}>
        stub review
      </button>
      <button type="button" onClick={() => p.onShipped?.()}>
        stub committed
      </button>
    </div>
  ),
}));
// The terminal has its own tests; here it would only pull in its screen widget.
vi.mock("./CodeTerminal", () => ({ default: () => null }));
vi.mock("./CodeRevert", () => ({ CodeRevert: () => null }));
// The project bar has its own tests; here it is buttons that call back, and
// it shows what the tab tells it.
vi.mock("./CodeProjects", () => ({
  folderName: (path: string) => path.split("/").filter(Boolean).pop() ?? path,
  CodeProjects: (p: {
    onSwitched: () => void;
    onNewSession: () => void;
    onOpenSession: (id: string) => void;
    onFolder?: (folder: string) => void;
    agentBusy?: boolean;
    openSession?: string;
    refresh?: number;
  }) => (
    <div data-testid="bar" data-busy={String(p.agentBusy)} data-open={p.openSession} data-refresh={p.refresh}>
      <button type="button" onClick={p.onSwitched}>
        stub switch
      </button>
      <button type="button" onClick={p.onNewSession}>
        stub new session
      </button>
      <button type="button" onClick={() => p.onOpenSession("chat-7")}>
        stub open session
      </button>
      <button type="button" onClick={() => p.onFolder?.("/work/demo")}>
        stub folder demo
      </button>
      <button type="button" onClick={() => p.onFolder?.("/work/other")}>
        stub folder other
      </button>
    </div>
  ),
}));

import {
  AGENT_TITLE,
  Code,
  CODE_BUILTINS,
  CODE_CLEAN,
  CODE_NOT_REPO,
  CODE_SIDE_TAB_KEY,
  CODE_SIDE_TABS,
  CODE_TESTS,
  leftOffLine,
  overrideLabel,
  readSideTab,
  RESUME,
} from "./Code";
import { CODE_REVIEW_FALLBACK, CODE_REVIEW_JSON_SCHEMA, filterFindings, parseCodeReview } from "./codeReview";

const CODE_REVIEW_PROMPT =
  "Review the uncommitted changes in this workspace: what changed, anything risky, and what to test before committing. Reply with JSON only that matches this schema: " +
  CODE_REVIEW_JSON_SCHEMA;
const TURN_REVIEW_PROMPT =
  "Review the last turn's changes in this workspace: what changed, anything risky, and what to test before committing. Reply with JSON only that matches this schema: " +
  CODE_REVIEW_JSON_SCHEMA;

function repo(over: Partial<CodeRepo> = {}): CodeRepo {
  return {
    workspace: "/work/demo",
    isRepo: true,
    branch: "beta",
    upstream: "origin/beta",
    ahead: 1,
    behind: 0,
    files: [
      { path: "src/a.rs", status: "modified", staged: false },
      { path: "notes.md", status: "untracked", staged: false },
    ],
    more: false,
    ...over,
  };
}

/** The tab as the app holds it: mounted once, hidden while another tab shows. */
function Tab({ shown }: { shown: boolean }) {
  return (
    <Code shown={shown} onOpenSettings={() => {}} />
  );
}

/** Let every answer already on its way land before looking at the page. */
const settle = () => act(() => new Promise<void>((done) => setTimeout(done, 0)));


async function openSideTab(name: "Projects" | "Editor" | "Tests" | "Skills" | "Helpers" | "Settings") {
  await userEvent.click(await screen.findByRole("tab", { name }));
}

/** Projects stays mounted (often hidden) like Helpers; role queries skip hidden. */
function barButton(name: string) {
  return within(screen.getByTestId("bar")).getByRole("button", { name, hidden: true });
}

const VSTACK: VstackStatus = {
  repo: "https://github.com/blackviperxiii-ui/vstack",
  source: "bundled",
  version: "1.4.0",
  tag: "v1.4.0",
  commit: "11cca98b4a55da3118f51e749ac62faefbc21b3b",
  lastSyncMs: null,
  lastCheckMs: null,
  lastError: null,
  skillCount: 58,
};

describe("Code tab", () => {
  beforeEach(() => {
    // Most cases below exercise the Editor workspace. First-launch default
    // (Projects) and persistence are covered in their own tests.
    localStorage.setItem(CODE_SIDE_TAB_KEY, "editor");
    api.codeRepo.mockReset();
    api.codeSessionBind.mockReset();
    api.codeSessionBind.mockResolvedValue("/work/demo");
    api.codeSessionLead.mockReset();
    api.codeSessionLead.mockResolvedValue(false);
    api.codeSessionLeft.mockReset();
    api.codeSessionLeft.mockResolvedValue(null);
    api.codeSessionResume.mockReset();
    api.codeDiff.mockReset();
    api.codeRangeChanges.mockReset();
    api.codeRangeDiff.mockReset();
    api.codeTurnMark.mockClear();
    localStorage.removeItem("code.diffLayout");
    api.codeBuiltins.mockReset();
    api.codeBuiltins.mockResolvedValue([]);
    api.vstackSyncStatus.mockReset();
    api.vstackSyncStatus.mockResolvedValue(VSTACK);
    api.vstackSyncNow.mockReset();
    api.vstackSyncNow.mockResolvedValue(VSTACK);
    api.codeTestPlan.mockReset();
    api.codeTestRun.mockReset();
    api.onCodeRun.mockReset();
    api.onCodeRun.mockResolvedValue(() => {});
    api.codeTestPlan.mockResolvedValue({ command: "cargo test", remembered: null });
    api.codeTestRun.mockResolvedValue({ command: "cargo test", exit: 0, output: "test ok\n", cut: false });
    api.codeRunStop.mockReset();
    api.codeRunStop.mockResolvedValue(true);
    api.codeFilesList.mockReset();
    api.codeFilesList.mockResolvedValue({ path: "", entries: [{ name: "README.md", path: "README.md", dir: false }], more: false });
    api.codeActivity.mockClear();
    api.codeDeployRun.mockReset();
    api.codeDeployPlan.mockReset();
    api.codeDeployPlan.mockResolvedValue({
      deployEnabled: false,
      command: "",
      blocked: "Deploy is off for this project. Turn it on in Settings → Code.",
    });
    api.codePanelState.mockReset();
    api.codePanelState.mockResolvedValue({
      workspace: "/work/demo",
      isRepo: true,
      branch: "beta",
      settings: {
        localOnlyNonstop: false,
        codeLocalOnly: false,
        backupRetentionWarn: 20,
      },
      backups: [],
      retentionWarnLimit: 20,
      retentionWarning: null,
    });
    api.codePanelSettingsSave.mockReset();
    api.codePanelBackupRestore.mockReset();
    api.boardWatchView.mockReset();
    api.boardWatchView.mockResolvedValue({
      enabled: false,
      projectId: "proj-1",
      projectName: "Example",
      provider: "notion",
      boardId: "",
      mine: "",
      assigneeProperty: "Assigned",
      assigneeKind: "select",
      providers: ["notion"],
      activities: [],
      cards: [],
    });
    api.boardWatchSave.mockReset();
    api.boardWatchBoards.mockReset();
    api.loadChat.mockReset();
    api.loadChat.mockResolvedValue({ id: "shell-new-1", title: "Code", lines: [], earlier: 0 });
  });

  afterEach(() => {
    Reflect.deleteProperty(window, "__TAURI_INTERNALS__");
  });

  it("shows the branch and changed files, and opens a diff", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+new\n", cut: false });
    render(<Code shown onOpenSettings={() => {}} />);
    expect(await screen.findByText(/On beta → origin\/beta · 1 ahead, 0 behind/)).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Diff layout" })).toBeNull();
    const list = screen.getByRole("list", { name: "Changed files" });
    expect(list.parentElement).toHaveClass("code-split", "code-split-single");
    await userEvent.click(screen.getByRole("button", { name: /src\/a\.rs/ }));
    expect(api.codeDiff).toHaveBeenCalledWith("src/a.rs");
    expect(await screen.findByLabelText("Diff of src/a.rs")).toHaveTextContent("+new");
    expect(screen.getByRole("group", { name: "Diff layout" })).toBeInTheDocument();
    expect(list.parentElement).not.toHaveClass("code-split-single");
  });

  it("Refresh reads the open diff again", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+first edit\n", cut: false });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /src\/a\.rs/ }));
    expect(await screen.findByLabelText("Diff of src/a.rs")).toHaveTextContent("+first edit");
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+second edit\n", cut: false });
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(screen.getByLabelText("Diff of src/a.rs")).toHaveTextContent("+second edit"));
    expect(api.codeDiff).toHaveBeenCalledTimes(2);
    expect(api.codeDiff).toHaveBeenLastCalledWith("src/a.rs");
  });

  it("coming back to the tab reads the open diff again", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+first edit\n", cut: false });
    const view = render(<Tab shown />);
    await userEvent.click(await screen.findByRole("button", { name: /src\/a\.rs/ }));
    expect(await screen.findByLabelText("Diff of src/a.rs")).toHaveTextContent("+first edit");
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+second edit\n", cut: false });
    view.rerender(<Tab shown={false} />);
    view.rerender(<Tab shown />);
    await waitFor(() => expect(screen.getByLabelText("Diff of src/a.rs")).toHaveTextContent("+second edit"));
    expect(api.codeDiff).toHaveBeenCalledTimes(2);
  });

  it("coming back closes the diff of a file that is no longer changed", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+first edit\n", cut: false });
    const view = render(<Tab shown />);
    await userEvent.click(await screen.findByRole("button", { name: /src\/a\.rs/ }));
    expect(await screen.findByLabelText("Diff of src/a.rs")).toHaveTextContent("+first edit");
    api.codeRepo.mockResolvedValue(repo({ files: [{ path: "notes.md", status: "untracked", staged: false }] }));
    view.rerender(<Tab shown={false} />);
    view.rerender(<Tab shown />);
    await waitFor(() => expect(screen.queryByRole("button", { name: /src\/a\.rs/ })).toBeNull());
    expect(screen.getByRole("button", { name: /notes\.md/ })).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByLabelText("Diff of src/a.rs")).toBeNull());
    expect(api.codeDiff).toHaveBeenCalledTimes(1);
  });

  it("a slow refresh does not replace the diff of a file picked after it", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+a edit\n", cut: false });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /src\/a\.rs/ }));
    expect(await screen.findByLabelText("Diff of src/a.rs")).toHaveTextContent("+a edit");
    let answerSlow: (diff: CodeDiff) => void = () => {};
    api.codeDiff.mockImplementationOnce(() => new Promise<CodeDiff>((done) => (answerSlow = done)));
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(api.codeDiff).toHaveBeenCalledTimes(2));
    api.codeDiff.mockResolvedValue({ path: "notes.md", text: "+a note\n", cut: false });
    await userEvent.click(screen.getByRole("button", { name: /notes\.md/ }));
    expect(await screen.findByLabelText("Diff of notes.md")).toHaveTextContent("+a note");
    answerSlow({ path: "src/a.rs", text: "-old\n+late answer\n", cut: false });
    await waitFor(() => expect(screen.getByRole("button", { name: "Refresh" })).toBeEnabled());
    expect(screen.getByLabelText("Diff of notes.md")).toHaveTextContent("+a note");
    expect(screen.queryByLabelText("Diff of src/a.rs")).toBeNull();
  });

  it("after a file fails to open, Refresh reads the diff on screen, not a file picked on the way", async () => {
    const files = [
      { path: "c.txt", status: "modified" as const, staged: false },
      { path: "src/a.rs", status: "modified" as const, staged: false },
      { path: "notes.md", status: "untracked" as const, staged: false },
    ];
    api.codeRepo.mockResolvedValue(repo({ files }));
    api.codeDiff.mockResolvedValue({ path: "c.txt", text: "+c edit\n", cut: false });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /c\.txt/ }));
    expect(await screen.findByLabelText("Diff of c.txt")).toHaveTextContent("+c edit");

    let answerSlow: (diff: CodeDiff) => void = () => {};
    api.codeDiff.mockImplementationOnce(() => new Promise<CodeDiff>((done) => (answerSlow = done)));
    await userEvent.click(screen.getByRole("button", { name: /src\/a\.rs/ }));
    api.codeDiff.mockRejectedValueOnce("git diff failed");
    await userEvent.click(screen.getByRole("button", { name: /notes\.md/ }));
    expect(await screen.findByText("git diff failed")).toBeInTheDocument();
    answerSlow({ path: "src/a.rs", text: "-old\n+a edit\n", cut: false });
    await settle();
    expect(screen.getByLabelText("Diff of c.txt")).toHaveTextContent("+c edit");

    api.codeDiff.mockImplementation((path) => Promise.resolve({ path, text: `+second edit of ${path}\n`, cut: false }));
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Refresh" })).toBeEnabled());
    expect(screen.getByLabelText("Diff of c.txt")).toHaveTextContent("+second edit of c.txt");
    expect(screen.queryByLabelText("Diff of src/a.rs")).toBeNull();
    expect(api.codeDiff.mock.calls.map(([path]) => path)).toEqual(["c.txt", "src/a.rs", "notes.md", "c.txt"]);
  });

  it("a file that fails to open does not drop a Refresh of the diff on screen", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+first\n", cut: false });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /src\/a\.rs/ }));
    expect(await screen.findByLabelText("Diff of src/a.rs")).toHaveTextContent("+first");

    let answerSlow: (diff: CodeDiff) => void = () => {};
    api.codeDiff.mockImplementationOnce(() => new Promise<CodeDiff>((done) => (answerSlow = done)));
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(api.codeDiff).toHaveBeenCalledTimes(2));
    api.codeDiff.mockRejectedValueOnce("git diff failed");
    await userEvent.click(screen.getByRole("button", { name: /notes\.md/ }));
    expect(await screen.findByText("git diff failed")).toBeInTheDocument();
    answerSlow({ path: "src/a.rs", text: "-old\n+second\n", cut: false });
    await waitFor(() => expect(screen.getByRole("button", { name: "Refresh" })).toBeEnabled());
    expect(screen.getByLabelText("Diff of src/a.rs")).toHaveTextContent("+second");
    expect(api.codeDiff.mock.calls.map(([path]) => path)).toEqual(["src/a.rs", "src/a.rs", "notes.md"]);
  });

  it("a file picked just before Refresh still opens", async () => {
    api.codeRepo.mockResolvedValue(repo());
    let answerSlow: (diff: CodeDiff) => void = () => {};
    api.codeDiff.mockImplementationOnce(() => new Promise<CodeDiff>((done) => (answerSlow = done)));
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+new\n", cut: false });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /src\/a\.rs/ }));
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Refresh" })).toBeEnabled());
    answerSlow({ path: "src/a.rs", text: "-old\n+new\n", cut: false });
    expect(await screen.findByLabelText("Diff of src/a.rs")).toHaveTextContent("+new");
    expect(screen.getByRole("button", { name: /src\/a\.rs/ })).toHaveAttribute("aria-pressed", "true");
  });

  it("keeps a typed test command when the tab shows again, and runs it", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeTestPlan.mockImplementation((typed) =>
      Promise.resolve({ command: typed ?? "cargo test", remembered: "cargo test" }),
    );
    const view = render(<Tab shown />);
    await openSideTab("Tests");
    const box = await screen.findByLabelText("Test command");
    await waitFor(() => expect(box).toHaveValue("cargo test"));
    await userEvent.clear(box);
    await userEvent.type(box, "cargo test -p nyx-core --lib perm");
    view.rerender(<Tab shown={false} />);
    view.rerender(<Tab shown />);
    await waitFor(() => expect(api.codeTestPlan).toHaveBeenCalledTimes(2));
    await settle();
    expect(screen.getByLabelText("Test command")).toHaveValue("cargo test -p nyx-core --lib perm");
    await userEvent.click(screen.getByRole("button", { name: "Run tests" }));
    await waitFor(() => expect(api.codeTestRun).toHaveBeenCalledTimes(1));
    expect(api.codeTestRun).toHaveBeenCalledWith("cargo test -p nyx-core --lib perm");
  });

  it("an untouched test command takes the fresh one when the tab shows again", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeTestPlan.mockResolvedValueOnce({ command: "cargo test", remembered: null });
    api.codeTestPlan.mockResolvedValue({ command: "npm test", remembered: "npm test" });
    const view = render(<Tab shown />);
    await openSideTab("Tests");
    await waitFor(() => expect(screen.getByLabelText("Test command")).toHaveValue("cargo test"));
    view.rerender(<Tab shown={false} />);
    view.rerender(<Tab shown />);
    await waitFor(() => expect(screen.getByLabelText("Test command")).toHaveValue("npm test"));
  });

  it("says so when the workspace isn't a repo or has no changes", async () => {
    api.codeRepo.mockResolvedValueOnce(repo({ isRepo: false, branch: null, files: [] }));
    const { unmount } = render(<Code shown onOpenSettings={() => {}} />);
    expect(await screen.findByText(CODE_NOT_REPO)).toBeInTheDocument();
    unmount();
    api.codeRepo.mockResolvedValueOnce(repo({ files: [] }));
    render(<Code shown onOpenSettings={() => {}} />);
    expect(await screen.findByText(CODE_CLEAN)).toBeInTheDocument();
    await openSideTab("Skills");
    expect(screen.queryByRole("button", { name: "Ask the agent to review" })).not.toBeInTheDocument();
  });

  it("sends a review task in a new session of the agent window with a concise shown label", async () => {
    api.codeRepo.mockResolvedValue(repo());
    render(<Code shown onOpenSettings={() => {}} />);
    const chat = screen.getByTestId("agent-chat");
    expect(chat).toHaveTextContent("session shell-first");
    await userEvent.click(await screen.findByRole("button", { name: "Ask the agent to review" }));
    await waitFor(() => expect(chat).toHaveTextContent(`sent [${CODE_REVIEW_PROMPT}]`));
    expect(chat).toHaveTextContent("shown [Review uncommitted changes]");
    expect(chat).not.toHaveTextContent("box [");
    expect(chat).not.toHaveTextContent("session shell-first");
    expect(chat).toHaveTextContent(/session shell-new-\d+/);
  });

  it("reviews the selected diff range when Last turn is chosen and hides Ask the agent to review while loading", async () => {
    api.codeRepo.mockResolvedValue(repo());
    let resolveTurn!: (value: CodeRangeChanges) => void;
    api.codeRangeChanges.mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveTurn = resolve;
        }),
    );
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Last turn" }));
    expect(screen.queryByRole("button", { name: "Ask the agent to review" })).not.toBeInTheDocument();
    resolveTurn({
      files: [{ path: "src/turn.rs", status: "modified", staged: false }],
      more: false,
      base: null,
    });
    expect(await screen.findByRole("button", { name: /src\/turn\.rs/ })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Ask the agent to review" }));
    const chat = screen.getByTestId("agent-chat");
    await waitFor(() => expect(chat).toHaveTextContent(`sent [${TURN_REVIEW_PROMPT}]`));
    expect(chat).toHaveTextContent("shown [Review last turn's changes]");
  });

  it("shows a load error and a Try again button that recovers", async () => {
    api.codeRepo.mockRejectedValueOnce("git isn't installed or couldn't start").mockResolvedValueOnce(repo({ files: [] }));
    render(<Code shown onOpenSettings={() => {}} />);
    const status = await screen.findByRole("status");
    expect(status).toHaveTextContent("git isn't installed");
    expect(status).toHaveClass("status--error");

    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText(/No changes since the last commit/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Try again" })).not.toBeInTheDocument();
  });

  const BUILTINS: CodeBuiltin[] = [
    {
      name: "qa-walkthrough",
      description: "Ultimate ship check.",
      body: "# QA Walkthrough\nWalk the app.",
      overriddenBy: null,
    },
    {
      name: "av-qa-walkthrough",
      description: "AV ship gate.",
      body: "# AV QA\nPlayback checks.",
      overriddenBy: null,
    },
    {
      name: "create-verification-skill",
      description: "Project skill that drives the real app.",
      body: "# Create verification skill",
      overriddenBy: null,
    },
    {
      name: "maintain-verification-skill",
      description: "Audit verify skill.",
      body: "# Maintain verification skill",
      overriddenBy: null,
    },
    {
      name: "follow-through",
      description: "Ledger, check-ins, stall detection, status updates; proven done and handoff. /follow-through",
      body: "# Follow Through\nLedger, check-ins.",
      overriddenBy: null,
    },
  ];

  it("shows the built-in skills on a clean repo, with no toggle, edit or Open folder", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeBuiltins.mockResolvedValue(BUILTINS);
    render(<Code shown onOpenSettings={() => {}} />);
    expect(await screen.findByText(CODE_CLEAN)).toBeInTheDocument();
    await openSideTab("Skills");
    expect(screen.getByRole("heading", { name: CODE_BUILTINS })).toBeInTheDocument();
    const list = screen.getByRole("list", { name: CODE_BUILTINS });
    expect(list.querySelectorAll("li button").length).toBe(5);
    expect(screen.getByRole("button", { name: /^qa-walkthrough/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^follow-through/ })).toBeInTheDocument();
    const skills = screen.getByRole("list", { name: CODE_BUILTINS });
    expect(skills.querySelector('[role="switch"]')).toBeNull();
    expect(skills.querySelector("textarea, input, [contenteditable]")).toBeNull();
    expect(screen.queryByRole("button", { name: /open folder/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /edit/i })).not.toBeInTheDocument();
  });

  it("a skills list that fails to load says why, and the tab stops saying Loading", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeBuiltins.mockRejectedValue("couldn't read the skills folder");
    render(<Code shown onOpenSettings={() => {}} />);
    expect(await screen.findByText("couldn't read the skills folder")).toBeInTheDocument();
    await openSideTab("Skills");
    expect(screen.queryByText("Loading skills…")).toBeNull();
  });

  it("opens a built-in and shows its body", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeBuiltins.mockResolvedValue(BUILTINS);
    render(<Code shown onOpenSettings={() => {}} />);
    await openSideTab("Skills");
    await userEvent.click(await screen.findByRole("button", { name: /^follow-through/ }));
    expect(await screen.findByLabelText("Built-in skill follow-through")).toHaveTextContent("# Follow Through");
    expect(screen.getByLabelText("Built-in skill follow-through")).toHaveTextContent("Ledger, check-ins.");
  });

  it("renders the overridden-by label on a shadowed built-in", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    const over = { scope: "project" as const, name: "follow-through" };
    api.codeBuiltins.mockResolvedValue(
      BUILTINS.map((row) => (row.name === "follow-through" ? { ...row, overriddenBy: over } : row)),
    );
    render(<Code shown onOpenSettings={() => {}} />);
    await openSideTab("Skills");
    expect(await screen.findByText(overrideLabel(over))).toBeInTheDocument();
    expect(screen.getByText("overridden by project skill follow-through")).toBeInTheDocument();
  });

  it("filters the full vstack list and refreshes it after Sync now", async () => {
    const many: CodeBuiltin[] = [
      ...Array.from({ length: 68 }, (_, i) => ({
        name: `skill-${String(i).padStart(2, "0")}`,
        description: "A vstack skill",
        body: "# Skill",
        overriddenBy: null,
      })),
      { name: "viper-mode", description: "Viper mode.", body: "# Viper", overriddenBy: null },
      { name: "qa-walkthrough", description: "Ship check.", body: "# QA", overriddenBy: null },
      { name: "arena", description: "Bake off designs.", body: "# Arena", overriddenBy: null },
    ];
    const refreshed = many.map((row) =>
      row.name === "arena" ? { ...row, description: "Bake off designs. refreshed" } : row,
    );
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeBuiltins.mockReset();
    api.codeBuiltins.mockResolvedValueOnce(many).mockResolvedValue(refreshed);
    api.vstackSyncNow.mockResolvedValue({
      ...VSTACK,
      source: "synced",
      version: "9.9.9",
      tag: "v9.9.9",
      commit: "abcdef1234567890abcd",
      skillCount: 71,
    });
    render(<Code shown onOpenSettings={() => {}} />);
    await openSideTab("Skills");
    expect(await screen.findByText("bundled v1.4.0 · 11cca98b4a55 · 58 skills")).toBeInTheDocument();
    const list = screen.getByRole("list", { name: CODE_BUILTINS });
    expect(list.querySelectorAll("li button").length).toBe(71);
    expect(screen.getByRole("button", { name: /^viper-mode/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^qa-walkthrough/ })).toBeInTheDocument();
    await userEvent.type(screen.getByLabelText("Filter built-in skills"), "arena");
    expect(screen.getByRole("list", { name: CODE_BUILTINS }).querySelectorAll("li button").length).toBe(1);
    await userEvent.click(screen.getByRole("button", { name: "Sync now" }));
    expect(api.vstackSyncNow).toHaveBeenCalledTimes(1);
    expect(api.codeBuiltins).toHaveBeenCalledTimes(2);
    expect(await screen.findByText("Bake off designs. refreshed")).toBeInTheDocument();
    expect(screen.getByText("synced v9.9.9 · abcdef123456 · 71 skills")).toBeInTheDocument();
  });

  it("names the app's own skills folder as app, not by its old source id", () => {
    expect(overrideLabel({ scope: "cabin", name: "deploy" })).toBe("overridden by app skill deploy");
    expect(overrideLabel({ scope: "user", name: "deploy" })).toBe("overridden by user skill deploy");
  });

  it("runs a new test command on the first click, with no confirm card", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    render(<Code shown onOpenSettings={() => {}} />);
    await openSideTab("Tests");
    expect(await screen.findByRole("heading", { name: CODE_TESTS })).toBeInTheDocument();
    expect(await screen.findByLabelText("Test command")).toHaveValue("cargo test");
    await userEvent.click(screen.getByRole("button", { name: "Run tests" }));
    expect(await screen.findByLabelText("Test output")).toHaveTextContent("test ok");
    expect(api.codeTestRun.mock.calls).toEqual([["cargo test"]]);
    expect(screen.queryByLabelText("Command to run")).toBeNull();
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
  });

  it("a changed test command runs on its first click too", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeTestPlan.mockResolvedValue({ command: "cargo test", remembered: "cargo test" });
    render(<Code shown onOpenSettings={() => {}} />);
    await openSideTab("Tests");
    const field = await screen.findByLabelText("Test command");
    await waitFor(() => expect(field).toHaveValue("cargo test"));
    await userEvent.clear(field);
    await userEvent.type(field, "cargo test -- --ignored");
    await userEvent.click(screen.getByRole("button", { name: "Run tests" }));
    await waitFor(() => expect(api.codeTestRun).toHaveBeenCalledTimes(1));
    expect(api.codeTestRun).toHaveBeenCalledWith("cargo test -- --ignored");
    expect(screen.queryByLabelText("Command to run")).toBeNull();
  });

  it("draws a changed file as a quiet row, and its diff as a region the keyboard can scroll", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+new\n", cut: false });
    render(<Code shown onOpenSettings={() => {}} />);
    const row = await screen.findByRole("button", { name: /src\/a\.rs/ });
    expect(row).toHaveClass("code-file", "quiet", "modified");
    await userEvent.click(row);
    const diff = await screen.findByRole("region", { name: "Diff of src/a.rs" });
    expect(diff).toHaveAttribute("tabindex", "0");
    expect(diff).toHaveTextContent("+new");
  });

  it("marks the changed-files list as the one that scrolls beside the diff", async () => {
    api.codeRepo.mockResolvedValue(repo());
    render(<Code shown onOpenSettings={() => {}} />);
    expect(await screen.findByRole("list", { name: "Changed files" })).toHaveClass("rows", "code-changed");
  });

  it("shows a diff as numbered hunks with added and removed lines told apart", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockResolvedValue({
      path: "src/a.rs",
      text: "--- a/src/a.ts\n+++ b/src/a.ts\n@@ -4,2 +4,2 @@ fn\n-const foo = 1;\n+const bar = 1;\n export {};\n",
      cut: false,
    });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /src\/a\.rs/ }));
    const diff = await screen.findByRole("region", { name: "Diff of src/a.rs" });
    expect(diff).toHaveTextContent("@@ -4,2 +4,2 @@ fn");
    const removed = diff.querySelector('[data-kind="del"].diff-text');
    const added = diff.querySelector('[data-kind="add"].diff-text');
    expect(removed).toHaveClass("diff-del");
    expect(removed).toHaveTextContent("-const foo = 1;");
    expect(added).toHaveClass("diff-add");
    expect(added).toHaveTextContent("+const bar = 1;");
    expect(diff.querySelector("tr.diff-del")).toHaveTextContent("4-const foo = 1;");
    expect(diff.querySelector("tr.diff-add")).toHaveTextContent("4+const bar = 1;");
  });

  it("Split puts the removed line in the old column and its replacement in the new one, and stays picked", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "@@ -1 +1 @@\n-foo\n+bar\n", cut: false });
    const { unmount } = render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /src\/a\.rs/ }));
    const unified = await screen.findByRole("region", { name: "Diff of src/a.rs" });
    expect(unified.querySelectorAll("tr.diff-row")).toHaveLength(2);
    expect(unified.querySelector('[data-side="old"]')).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Split" }));
    const split = screen.getByRole("region", { name: "Diff of src/a.rs" });
    const rows = split.querySelectorAll("tr.diff-row");
    expect(rows).toHaveLength(1);
    expect(rows[0].querySelector('[data-side="old"]')).toHaveTextContent("-foo");
    expect(rows[0].querySelector('[data-side="new"]')).toHaveTextContent("+bar");
    expect(localStorage.getItem("code.diffLayout")).toBe("split");
    unmount();

    render(<Code shown onOpenSettings={() => {}} />);
    expect(await screen.findByRole("button", { name: /src\/a\.rs/ })).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Diff layout" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: /src\/a\.rs/ }));
    expect(await screen.findByRole("button", { name: "Split" })).toHaveAttribute("aria-pressed", "true");
  });

  it("still says so when a file has no text changes", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "", cut: false });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /src\/a\.rs/ }));
    expect(await screen.findByRole("region", { name: "Diff of src/a.rs" })).toHaveTextContent(
      "No text changes (binary or mode change).",
    );
  });

  it("Last turn and Branch vs base list their own files and diffs", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeRangeChanges.mockImplementation((range) =>
      Promise.resolve(
        range === "turn"
          ? { files: [{ path: "c.txt", status: "modified", staged: false }], more: false, base: null }
          : {
              files: [
                { path: "a.txt", status: "modified", staged: false },
                { path: "d.txt", status: "added", staged: false },
              ],
              more: false,
              base: "origin/main",
            },
      ),
    );
    api.codeRangeDiff.mockResolvedValue({ path: "c.txt", text: "@@ -1 +1 @@\n-c1\n+c2\n", cut: false });
    render(<Code shown onOpenSettings={() => {}} />);
    await screen.findByRole("button", { name: /src\/a\.rs/ });

    await userEvent.click(screen.getByRole("button", { name: "Last turn" }));
    expect(api.codeRangeChanges).toHaveBeenLastCalledWith("turn");
    const list = await screen.findByRole("list", { name: "Changed files" });
    await waitFor(() => expect(within(list).getAllByRole("button").map((b) => b.textContent)).toEqual(["modified c.txt"]));
    await userEvent.click(within(list).getByRole("button", { name: /c\.txt/ }));
    expect(api.codeRangeDiff).toHaveBeenCalledWith("c.txt", "turn");
    expect(await screen.findByLabelText("Diff of c.txt")).toHaveTextContent("+c2");
    expect(api.codeDiff).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: "Branch vs base" }));
    expect(screen.queryByLabelText("Diff of c.txt")).toBeNull();
    expect(await screen.findByText("Against origin/main")).toBeInTheDocument();
    await waitFor(() =>
      expect(within(screen.getByRole("list", { name: "Changed files" })).getAllByRole("button").map((b) => b.textContent)).toEqual([
        "modified a.txt",
        "added d.txt",
      ]),
    );
  });

  it("says why a range can't be shown, and marks the turn when the agent starts", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeRangeChanges.mockRejectedValue("No agent turn has run in this project yet.");
    render(<Code shown onOpenSettings={() => {}} />);
    await screen.findByRole("button", { name: /src\/a\.rs/ });
    await userEvent.click(screen.getByRole("button", { name: "Last turn" }));
    expect(await screen.findByText("No agent turn has run in this project yet.")).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Changed files" })).toBeNull();

    expect(api.codeTurnMark).not.toHaveBeenCalled();
    await userEvent.click(screen.getAllByRole("button", { name: "stub reply" })[0]);
    expect(api.codeTurnMark).toHaveBeenCalledTimes(1);
  });

  it("gives the test output and a skill's body a role and a place in the tab order", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeBuiltins.mockResolvedValue([{ name: "follow-through", description: "Ledger.", body: "# Follow Through", overriddenBy: null }]);
    api.codeTestPlan.mockResolvedValue({ command: "cargo test", remembered: "cargo test" });
    render(<Code shown onOpenSettings={() => {}} />);
    await openSideTab("Tests");
    await waitFor(() => expect(screen.getByLabelText("Test command")).toHaveValue("cargo test"));
    await userEvent.click(screen.getByRole("button", { name: "Run tests" }));
    const output = await screen.findByRole("log", { name: "Test output" });
    expect(output).toHaveAttribute("tabindex", "0");
    expect(output).toHaveTextContent("test ok");
    await openSideTab("Skills");
    await userEvent.click(screen.getByRole("button", { name: /^follow-through/ }));
    expect(screen.getByRole("region", { name: "Built-in skill follow-through" })).toHaveAttribute("tabindex", "0");
  });

  it("a running test shows Stop beside it, and Stop ends the run", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeTestPlan.mockResolvedValue({ command: "cargo test", remembered: "cargo test" });
    let finish: (result: { command: string; exit: number; output: string; cut: boolean }) => void = () => {};
    api.codeTestRun.mockImplementationOnce(() => new Promise((done) => (finish = done)));
    render(<Code shown onOpenSettings={() => {}} />);
    await openSideTab("Tests");
    await waitFor(() => expect(screen.getByLabelText("Test command")).toHaveValue("cargo test"));
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Run tests" }));
    const running = await screen.findByRole("button", { name: "Running…" });
    expect(running).toBeDisabled();
    const stop = screen.getByRole("button", { name: "Stop" });
    expect(running.nextElementSibling).toBe(stop);
    await userEvent.click(stop);
    expect(api.codeRunStop).toHaveBeenCalledTimes(1);
    expect(api.codeRunStop).toHaveBeenCalledWith();
    await act(async () => finish({ command: "cargo test", exit: -1, output: "running 12 tests\n", cut: false }));
    expect(await screen.findByText("Tests stopped.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    expect(screen.getByRole("button", { name: "Run tests" })).toBeEnabled();
    expect(screen.getByRole("log", { name: "Test output" })).toHaveTextContent("running 12 tests");
  });

  it("shows load errors such as rejected codeTestPlan on the Tests tab", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeTestPlan.mockRejectedValueOnce("test plan unavailable");
    render(<Code shown onOpenSettings={() => {}} />);
    await openSideTab("Tests");
    const status = await screen.findByRole("status");
    expect(status).toHaveTextContent("test plan unavailable");
    expect(status).toHaveClass("status--error");
  });

  it("makes Run tests the call to action only once a command is set", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeTestPlan.mockResolvedValue({ command: "", remembered: "" });
    render(<Code shown onOpenSettings={() => {}} />);
    await openSideTab("Tests");
    const run = await screen.findByRole("button", { name: "Run tests" });
    expect(run).toBeDisabled();
    expect(run).not.toHaveClass("cta");
    // code-run keeps the label type the same in both states, so the row
    // does not reflow when the first character is typed.
    expect(run).toHaveClass("code-run");
    await userEvent.type(screen.getByLabelText("Test command"), "cargo test");
    expect(run).toBeEnabled();
    expect(run).toHaveClass("code-run cta");
  });

  it("says why a run could not be stopped", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeTestPlan.mockResolvedValue({ command: "cargo test", remembered: "cargo test" });
    api.codeTestRun.mockImplementationOnce(() => new Promise(() => {}));
    api.codeRunStop.mockRejectedValue("The run could not be stopped.");
    render(<Code shown onOpenSettings={() => {}} />);
    await openSideTab("Tests");
    await waitFor(() => expect(screen.getByLabelText("Test command")).toHaveValue("cargo test"));
    await userEvent.click(screen.getByRole("button", { name: "Run tests" }));
    await userEvent.click(await screen.findByRole("button", { name: "Stop" }));
    expect(await screen.findByRole("status")).toHaveTextContent("The run could not be stopped.");
    expect(screen.getByRole("button", { name: "Stop" })).toBeEnabled();
  });

  /** Start a run whose answer the test gives by hand, and wait for its Stop button. */
  async function startHeldRun() {
    let finish: (result: { command: string; exit: number; output: string; cut: boolean }) => void = () => {};
    api.codeTestRun.mockImplementationOnce(() => new Promise((done) => (finish = done)));
    await userEvent.click(screen.getByRole("button", { name: "Run tests" }));
    const stop = await screen.findByRole("button", { name: "Stop" });
    return { stop, finish: (exit: number, output: string) => act(async () => finish({ command: "cargo test", exit, output, cut: false })) };
  }

  /** The Tests section with a command that runs without asking. */
  async function testsReady() {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeTestPlan.mockResolvedValue({ command: "cargo test", remembered: "cargo test" });
    render(<Code shown onOpenSettings={() => {}} />);
    await openSideTab("Tests");
    await waitFor(() => expect(screen.getByLabelText("Test command")).toHaveValue("cargo test"));
  }

  it("a Stop that stopped nothing leaves the run's own exit code on screen", async () => {
    await testsReady();
    // Nothing was running any more, or the kill itself failed.
    api.codeRunStop.mockResolvedValue(false);
    const run = await startHeldRun();
    await userEvent.click(run.stop);
    expect(api.codeRunStop).toHaveBeenCalledTimes(1);
    await run.finish(101, "test result: FAILED. 3 failed\n");
    expect(await screen.findByRole("status")).toHaveTextContent(/^Tests exited with 101\.$/);
    expect(screen.getByRole("log", { name: "Test output" })).toHaveTextContent("test result: FAILED. 3 failed");
  });

  it("a run that fails after an earlier run was stopped shows its own exit code", async () => {
    await testsReady();
    const first = await startHeldRun();
    await userEvent.click(first.stop);
    await first.finish(-1, "running 12 tests\n");
    expect(await screen.findByRole("status")).toHaveTextContent(/^Tests stopped\.$/);

    const second = await startHeldRun();
    await second.finish(1, "test result: FAILED. 1 failed\n");
    expect(await screen.findByRole("status")).toHaveTextContent(/^Tests exited with 1\.$/);
    expect(api.codeRunStop).toHaveBeenCalledTimes(1);
  });

  it("a run that passes just as Stop is pressed is reported as passed", async () => {
    await testsReady();
    const run = await startHeldRun();
    await userEvent.click(run.stop);
    await run.finish(0, "test result: ok. 12 passed\n");
    expect(await screen.findByRole("status")).toHaveTextContent(/^Tests passed\.$/);
  });

  it("a Stop that failed does not label the run's later failure as stopped", async () => {
    await testsReady();
    api.codeRunStop.mockRejectedValue("The run could not be stopped.");
    const run = await startHeldRun();
    await userEvent.click(run.stop);
    expect(await screen.findByRole("status")).toHaveTextContent(/^The run could not be stopped\.$/);
    await run.finish(1, "test result: FAILED. 1 failed\n");
    expect(await screen.findByRole("status")).toHaveTextContent(/^Tests exited with 1\.$/);
  });

  it("a second Stop that finds nothing left to stop does not undo the first", async () => {
    await testsReady();
    const run = await startHeldRun();
    await userEvent.click(run.stop);
    // The run is on its way out: the desktop has nothing left to kill.
    api.codeRunStop.mockResolvedValueOnce(false);
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    api.codeRunStop.mockRejectedValueOnce("The run could not be stopped.");
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(api.codeRunStop).toHaveBeenCalledTimes(3);
    await run.finish(-1, "running 12 tests\n");
    expect(await screen.findByRole("status")).toHaveTextContent(/^Tests stopped\.$/);
  });

  it("a deploy that finishes reads the activity list again and keeps the Push and PR section as it was", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeDeployPlan.mockResolvedValue({
      deployEnabled: true,
      command: "npm run deploy",
      blocked: null,
    });
    api.codeDeployRun.mockResolvedValue({ command: "npm run deploy", exit: 0, output: "done\n", cut: false });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.type(await screen.findByLabelText("New branch"), "code/keep-me");
    await waitFor(() => expect(screen.getByRole("button", { name: "Deploy" })).toBeEnabled());
    expect(api.codeActivity).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByRole("button", { name: "Deploy" }));
    expect(await screen.findByText("Deploy finished.")).toBeInTheDocument();
    await waitFor(() => expect(api.codeActivity).toHaveBeenCalledTimes(2));
    await settle();
    expect(screen.getByLabelText("New branch")).toHaveValue("code/keep-me");
  });

  it("Refresh lists the editor's folder again", async () => {
    Object.assign(window, { __TAURI_INTERNALS__: {} });
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    render(<Code shown onOpenSettings={() => {}} />);
    expect(await screen.findByRole("option", { name: "README.md" })).toBeInTheDocument();
    expect(api.codeFilesList.mock.calls).toEqual([[""]]);
    // A file made outside the app.
    api.codeFilesList.mockResolvedValue({
      path: "",
      entries: ["README.md", "made-outside.txt"].map((name) => ({ name, path: name, dir: false })),
      more: false,
    });
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));
    expect(await screen.findByRole("option", { name: "made-outside.txt" })).toBeInTheDocument();
    expect(api.codeFilesList.mock.calls).toEqual([[""], [""]]);
  });

  it("a project switch starts the workspace afresh in the new folder", async () => {
    api.codeRepo.mockResolvedValueOnce(repo());
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+new\n", cut: false });
    api.codeTestPlan.mockResolvedValueOnce({ command: "cargo test", remembered: null });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: /src\/a\.rs/ }));
    expect(await screen.findByLabelText("Diff of src/a.rs")).toBeInTheDocument();
    await openSideTab("Tests");
    expect(screen.getByLabelText("Test command")).toHaveValue("cargo test");

    api.codeRepo.mockResolvedValue(repo({ branch: "main", upstream: null, ahead: 0, files: [{ path: "lib/b.ts", status: "added", staged: true }] }));
    api.codeTestPlan.mockResolvedValue({ command: "npm test", remembered: null });
    await userEvent.click(barButton("stub switch"));
    await openSideTab("Editor");
    expect(await screen.findByRole("button", { name: /lib\/b\.ts/ })).toBeInTheDocument();
    expect(screen.getByText("On main")).toBeInTheDocument();
    // Nothing of the old project stays: its file, its open diff, its test command.
    expect(screen.queryByRole("button", { name: /src\/a\.rs/ })).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Diff of src/a.rs")).not.toBeInTheDocument();
    await openSideTab("Tests");
    await waitFor(() => expect(screen.getByLabelText("Test command")).toHaveValue("npm test"));
  });

  it("New session starts a fresh chat and a session row opens its saved chat", async () => {
    api.codeRepo.mockResolvedValue(repo());
    render(<Code shown onOpenSettings={() => {}} />);
    const chat = screen.getByTestId("agent-chat");
    await userEvent.click(barButton("stub new session"));
    await waitFor(() => expect(chat).toHaveTextContent(/session shell-new-\d+/));
    expect(chat).toHaveTextContent("box []");
    await userEvent.click(barButton("stub open session"));
    await waitFor(() => expect(chat).toHaveTextContent("session chat-7"));
    expect(screen.getByTestId("bar")).toHaveAttribute("data-open", "chat-7");
    expect(screen.getByTestId("agent-tasks")).toHaveTextContent("tasks of chat-7");
  });

  it("gives a session its folder before the agent window opens it", async () => {
    api.codeRepo.mockResolvedValue(repo());
    let bound: (dir: string) => void = () => {};
    render(<Code shown onOpenSettings={() => {}} />);
    const chat = screen.getByTestId("agent-chat");
    api.codeSessionBind.mockImplementation(() => new Promise<string>((done) => (bound = done)));
    await userEvent.click(barButton("stub open session"));
    expect(api.codeSessionBind).toHaveBeenLastCalledWith("chat-7");
    // Until the folder is set the saved chat is not loaded.
    expect(chat).toHaveTextContent("session shell-first");
    await act(async () => bound("/work/demo"));
    expect(chat).toHaveTextContent("session chat-7");
  });

  it("opens a project session in the agent window and tells the app, even if Chat had that id", async () => {
    api.codeRepo.mockResolvedValue(repo());
    const onSession = vi.fn();
    render(<Code shown onOpenSettings={() => {}} onSession={onSession} />);
    expect(onSession).toHaveBeenLastCalledWith("shell-first");
    await userEvent.click(barButton("stub open session"));
    await settle();
    expect(api.codeSessionBind).toHaveBeenCalledWith("chat-7");
    expect(await screen.findByTestId("agent-chat")).toHaveTextContent("session chat-7");
    expect(onSession).toHaveBeenCalledWith("chat-7");
  });

  it("passes History's deletes to the agent window, and reads the project again after a typed command", async () => {
    api.codeRepo.mockResolvedValue(repo());
    render(<Code shown onOpenSettings={() => {}} deleted={{ id: "chat-7", ids: ["chat-7"], n: 3 }} />);
    expect(screen.getByTestId("agent-chat")).toHaveTextContent("deleted 3");
    const bar = screen.getByTestId("bar");
    const before = Number(bar.getAttribute("data-refresh"));
    await userEvent.click(screen.getByRole("button", { name: "stub slash" }));
    expect(Number(bar.getAttribute("data-refresh"))).toBe(before + 1);
  });

  
  it("puts Projects first, then Editor/Tests/Skills/Helpers/Settings, with Projects the default open tab", async () => {
    localStorage.removeItem(CODE_SIDE_TAB_KEY);
    expect(readSideTab()).toBe("projects");
    expect(CODE_SIDE_TABS.map((t) => t.id)).toEqual([
      "projects",
      "editor",
      "tests",
      "skills",
      "helpers",
      "settings",
    ]);
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeBuiltins.mockResolvedValue(BUILTINS);
    render(<Code shown onOpenSettings={() => {}} />);
    const tab = screen.getByRole("complementary", { name: "Agent window" }).closest(".code-tab")!;
    const children = [...tab.children].map((el) => el.className);
    expect(children[0]).toContain("code-agent");
    expect(children[1]).toContain("code-split-handle");
    expect(children.some((c) => c.includes("code-side") || c.includes("code"))).toBe(true);
    expect(screen.getByRole("separator", { name: "Resize agent and editor" })).toBeInTheDocument();
    const labels = screen.getAllByRole("tab").map((el) => el.textContent);
    expect(labels).toEqual(["Projects", "Editor", "Tests", "Skills", "Helpers", "Settings"]);
    expect(screen.getByRole("tab", { name: "Projects" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: "Editor" })).toHaveAttribute("aria-selected", "false");
    expect(screen.getByRole("tab", { name: "Tests" })).toHaveAttribute("aria-selected", "false");
    expect(screen.getByRole("tab", { name: "Skills" })).toHaveAttribute("aria-selected", "false");
    expect(screen.getByRole("tab", { name: "Helpers" })).toHaveAttribute("aria-selected", "false");
    expect(screen.getByRole("tab", { name: "Settings" })).toHaveAttribute("aria-selected", "false");
    expect(screen.getByTestId("bar").closest("[hidden]")).toBeNull();
    expect(screen.queryByRole("heading", { name: CODE_TESTS })).toBeNull();
    // Helpers stay mounted (hidden) so live updates continue off-tab.
    expect(screen.getByTestId("agent-tasks").closest("[hidden]")).not.toBeNull();
    await openSideTab("Tests");
    expect(localStorage.getItem(CODE_SIDE_TAB_KEY)).toBe("tests");
    expect(await screen.findByRole("heading", { name: CODE_TESTS })).toBeInTheDocument();
    expect(screen.queryByText(CODE_CLEAN)).toBeNull();
    expect(screen.getByTestId("bar").closest("[hidden]")).not.toBeNull();
    await openSideTab("Skills");
    expect(await screen.findByRole("heading", { name: CODE_BUILTINS })).toBeInTheDocument();
    await openSideTab("Helpers");
    expect(screen.getByTestId("agent-tasks").closest("[hidden]")).toBeNull();
    expect(screen.getByRole("complementary", { name: "Agent window" }).querySelector("[data-testid=agent-tasks]")).toBeNull();
    await openSideTab("Editor");
    expect(await screen.findByText(CODE_CLEAN)).toBeInTheDocument();
    await openSideTab("Projects");
    expect(screen.getByTestId("bar").closest("[hidden]")).toBeNull();
    expect(localStorage.getItem(CODE_SIDE_TAB_KEY)).toBe("projects");
  });

  it("restores the last side tab after restart when it was mid-session", async () => {
    localStorage.setItem(CODE_SIDE_TAB_KEY, "helpers");
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    render(<Code shown onOpenSettings={() => {}} />);
    expect(screen.getByRole("tab", { name: "Helpers" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByTestId("agent-tasks").closest("[hidden]")).toBeNull();
    expect(screen.getByTestId("bar").closest("[hidden]")).not.toBeNull();
  });

  it("remembers the agent column width after ArrowLeft on the split handle", async () => {
    localStorage.clear();
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    render(<Code shown onOpenSettings={() => {}} />);
    const handle = screen.getByRole("separator", { name: "Resize agent and editor" });
    expect(handle).toHaveAttribute("aria-valuenow", "50");
    handle.focus();
    await userEvent.keyboard("{ArrowLeft}");
    expect(Number(localStorage.getItem("code.agentWidthPct"))).toBe(48);
    expect(handle).toHaveAttribute("aria-valuenow", "48");
  });

  it("shows the agent window beside the workspace, with the folder its session works in", async () => {
    api.codeRepo.mockResolvedValue(repo());
    render(<Code shown onOpenSettings={() => {}} />);
    const pane = screen.getByRole("complementary", { name: "Agent window" });
    expect(within(pane).getByRole("heading", { name: AGENT_TITLE })).toBeInTheDocument();
    expect(within(pane).getByTestId("agent-chat")).toHaveAttribute("data-embedded", "true");
    expect(api.codeSessionBind).toHaveBeenCalledWith("shell-first");
    expect(await within(pane).findByText("Works in demo")).toHaveAttribute("title", "/work/demo");
    expect(leftOffLine({ goal: "Ship the note", next: "", blocker: "disk full" })).toBe("Blocked: disk full");
    // Helpers live in the Editor Helpers tab, not under the agent chat.
    expect(within(pane).queryByTestId("agent-tasks")).toBeNull();
    const tasks = screen.getByTestId("agent-tasks");
    expect(tasks).toHaveTextContent("tasks of shell-first");
    expect(tasks).toHaveAttribute("data-links", "false");
    await openSideTab("Helpers");
    expect(tasks.closest("[hidden]")).toBeNull();
  });

  it("Resume sends the saved checkpoint in the open session", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeSessionLeft.mockResolvedValue({ goal: "Ship the note", next: "Write the note", blocker: "" });
    const prompt = "Continue this Code tab session where it left off.\nGoal: Ship the note\nNext: Write the note";
    api.codeSessionResume.mockResolvedValue(prompt);
    render(<Code shown onOpenSettings={() => {}} />);
    const pane = screen.getByRole("complementary", { name: "Agent window" });
    expect(await within(pane).findByText("Next: Write the note")).toBeInTheDocument();
    await userEvent.click(within(pane).getByRole("button", { name: RESUME }));
    expect(api.codeSessionResume).toHaveBeenCalledWith("shell-first");
    await waitFor(() => {
      expect(within(pane).getByTestId("agent-chat")).toHaveTextContent(
        "sent [Continue this Code tab session where it left off. Goal: Ship the note Next: Write the note]",
      );
    });
  });

  it("shows an error alert when Resume fails and clears it on retry", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeSessionLeft.mockResolvedValue({ goal: "Ship the note", next: "Write the note", blocker: "" });
    api.codeSessionResume.mockRejectedValueOnce("checkpoint unreadable");
    api.codeSessionResume.mockResolvedValueOnce("Continue this Code tab session where it left off.");
    render(<Code shown onOpenSettings={() => {}} />);
    const pane = screen.getByRole("complementary", { name: "Agent window" });
    const resumeBtn = await within(pane).findByRole("button", { name: RESUME });
    await userEvent.click(resumeBtn);
    const alert = await within(pane).findByRole("alert");
    expect(alert).toHaveTextContent("checkpoint unreadable");

    await userEvent.click(resumeBtn);
    await waitFor(() => expect(within(pane).queryByRole("alert")).not.toBeInTheDocument());
  });

  it("holds the project and the sessions while the agent replies, then reads the sessions again", async () => {
    api.codeRepo.mockResolvedValue(repo());
    render(<Code shown onOpenSettings={() => {}} />);
    const bar = screen.getByTestId("bar");
    expect(bar).toHaveAttribute("data-busy", "false");
    const before = Number(bar.getAttribute("data-refresh"));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    expect(bar).toHaveAttribute("data-busy", "true");
    expect(await screen.findByRole("button", { name: "Ask the agent to review" })).toBeDisabled();
    expect(Number(bar.getAttribute("data-refresh"))).toBe(before);
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    expect(bar).toHaveAttribute("data-busy", "false");
    expect(Number(bar.getAttribute("data-refresh"))).toBe(before + 1);
    expect(screen.getByRole("button", { name: "Ask the agent to review" })).toBeEnabled();
  });

  it("starts a session in the new folder when the app's folder changes, but not under a running reply", async () => {
    api.codeRepo.mockResolvedValue(repo());
    render(<Code shown onOpenSettings={() => {}} />);
    const chat = screen.getByTestId("agent-chat");
    // The first read of the folder is where the tab starts, not a change.
    await userEvent.click(barButton("stub folder demo"));
    expect(chat).toHaveTextContent("session shell-first");
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    await userEvent.click(barButton("stub folder other"));
    expect(chat).toHaveTextContent("session shell-first");
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    api.codeSessionBind.mockResolvedValue("/work/demo");
    await userEvent.click(barButton("stub folder demo"));
    await waitFor(() => expect(chat).not.toHaveTextContent("session shell-first"));
    expect(await screen.findByText("Works in demo")).toBeInTheDocument();
  });

  it("tells the Tasks panel whether its session has a lead, after the session has its folder", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeSessionLead.mockImplementation((id) => Promise.resolve(id === "shell-first"));
    render(<Tab shown />);
    const chat = screen.getByTestId("agent-chat");
    const tasks = screen.getByTestId("agent-tasks");
    // Until the answer is in, the Tasks panel keeps its timed read.
    expect(tasks).toHaveAttribute("data-live", "false");
    await waitFor(() => expect(tasks).toHaveAttribute("data-live", "true"));
    expect(chat).not.toHaveAttribute("data-lead");
    expect(api.codeSessionLead).toHaveBeenLastCalledWith("shell-first");
    expect(api.codeSessionBind.mock.invocationCallOrder[0]).toBeLessThan(
      api.codeSessionLead.mock.invocationCallOrder[0],
    );
    // A saved chat opened here has none.
    await userEvent.click(barButton("stub open session"));
    await waitFor(() => expect(chat).toHaveTextContent("session chat-7"));
    await waitFor(() => expect(api.codeSessionLead).toHaveBeenLastCalledWith("chat-7"));
    await waitFor(() => expect(tasks).toHaveAttribute("data-live", "false"));
  });

  it("the Tasks panel's ask is sent in the lead's own session, and a session with no lead has none", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeSessionLead.mockImplementation((id) => Promise.resolve(id === "shell-first"));
    render(<Tab shown />);
    const chat = screen.getByTestId("agent-chat");
    const tasks = screen.getByTestId("agent-tasks");
    expect(tasks).toHaveAttribute("data-asks", "false");
    await waitFor(() => expect(tasks).toHaveAttribute("data-asks", "true"));
    await openSideTab("Helpers");
    await userEvent.click(screen.getByRole("button", { name: "stub review" }));
    // Sent, not left in the box, and the session is the one that was open.
    expect(chat).toHaveTextContent("sent [review the change]");
    expect(chat).toHaveTextContent("session shell-first");
    expect(tasks).toHaveTextContent("tasks of shell-first");
    await userEvent.click(barButton("stub open session"));
    await waitFor(() => expect(chat).toHaveTextContent("session chat-7"));
    await waitFor(() => expect(tasks).toHaveAttribute("data-asks", "false"));
  });

  it("a commit made in the Tasks panel reads the repo again, so the committed files leave the list", async () => {
    api.codeRepo.mockResolvedValue(repo());
    render(<Tab shown />);
    expect(await screen.findByRole("button", { name: /notes\.md/ })).toBeInTheDocument();
    api.codeRepo.mockResolvedValue(repo({ ahead: 2, files: [] }));
    await openSideTab("Helpers");
    await userEvent.click(screen.getByRole("button", { name: "stub committed" }));
    await openSideTab("Editor");
    expect(await screen.findByText(/On beta → origin\/beta · 2 ahead, 0 behind/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /notes\.md/ })).not.toBeInTheDocument();
  });

  it("keeps the agent window mounted and idle while another tab shows", async () => {
    api.codeRepo.mockResolvedValue(repo());
    const view = render(<Tab shown />);
    await userEvent.click(barButton("stub open session"));
    await waitFor(() => expect(screen.getByTestId("agent-chat")).toHaveTextContent("session chat-7"));
    view.rerender(<Tab shown={false} />);
    const chat = screen.getByTestId("agent-chat");
    expect(chat).toHaveAttribute("data-active", "false");
    expect(chat).toHaveTextContent("session chat-7");
    expect(screen.getByTestId("agent-tasks")).toHaveAttribute("data-active", "false");
    expect(chat.closest(".code-tab")).toHaveAttribute("hidden");
  });

  it("opens the Settings side tab and shows the Local route chip when Local models only is turned on", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codePanelSettingsSave.mockResolvedValue({
      workspace: "/work/demo",
      isRepo: true,
      branch: "beta",
      settings: {
        localOnlyNonstop: true,
        codeLocalOnly: true,
        backupRetentionWarn: 20,
      },
      backups: [],
      retentionWarnLimit: 20,
      retentionWarning: null,
    });
    render(<Tab shown />);
    expect(screen.queryByLabelText("Model route: Local")).toBeNull();
    await openSideTab("Settings");
    const toggle = await screen.findByRole("switch", {
      name: "Code tab only: local models and nonstop coding",
    });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    await userEvent.click(toggle);
    expect(await screen.findByLabelText("Model route: Local")).toHaveTextContent("Local");
  });

  const REVIEW_JSON = `{
    "verdict": "needs-attention",
    "summary": "One risky unwrap in the new parser.",
    "findings": [{
      "severity": "high",
      "title": "unwrap on user input",
      "body": "parse_review unwraps the JSON object.",
      "file": "src/review.rs",
      "line_start": 12,
      "line_end": 18,
      "confidence": 0.91,
      "recommendation": "Return markdown on parse failure.",
      "next_steps": ["Add a unit test for malformed JSON"]
    }, {
      "severity": "info",
      "title": "Naming",
      "body": "The helper name is fine.",
      "file": "src/lib.rs",
      "line_start": 3,
      "line_end": 3,
      "confidence": 0.4,
      "recommendation": "Leave as is.",
      "next_steps": []
    }]
  }`;

  it("parses structured review JSON and falls back when the reply is not JSON", () => {
    const parsed = parseCodeReview(REVIEW_JSON);
    expect(parsed).toEqual({
      kind: "structured",
      review: {
        verdict: "needs-attention",
        summary: "One risky unwrap in the new parser.",
        findings: [
          {
            severity: "high",
            title: "unwrap on user input",
            body: "parse_review unwraps the JSON object.",
            file: "src/review.rs",
            lineStart: 12,
            lineEnd: 18,
            confidence: 0.91,
            recommendation: "Return markdown on parse failure.",
            nextSteps: ["Add a unit test for malformed JSON"],
          },
          {
            severity: "info",
            title: "Naming",
            body: "The helper name is fine.",
            file: "src/lib.rs",
            lineStart: 3,
            lineEnd: 3,
            confidence: 0.4,
            recommendation: "Leave as is.",
            nextSteps: [],
          },
        ],
      },
    });
    if (parsed.kind !== "structured") throw new Error("expected structured");
    expect(filterFindings(parsed.review, "high")).toHaveLength(1);
    expect(filterFindings(parsed.review, "high")[0]?.title).toBe("unwrap on user input");
    expect(parseCodeReview("Looks good.\nNot JSON {")).toEqual({
      kind: "markdown",
      text: "Looks good.\nNot JSON {",
    });
  });

  it("renders a verdict badge, filters findings, and jumps to file:line_start", async () => {
    Object.assign(window, { __TAURI_INTERNALS__: {} });
    api.codeRepo.mockResolvedValue(repo());
    api.codeFileRead.mockReset();
    api.codeFileRead.mockResolvedValue({ path: "src/review.rs", text: "one\ntwo\nthree\n", root: "/work/demo" });
    api.loadChat.mockResolvedValue({
      id: "shell-new-1",
      title: "Code",
      lines: [
        { role: "user", text: CODE_REVIEW_PROMPT },
        { role: "assistant", text: REVIEW_JSON },
      ],
      earlier: 0,
    });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Ask the agent to review" }));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    expect(await screen.findByText("Needs attention")).toBeInTheDocument();
    expect(screen.getByText("One risky unwrap in the new parser.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "src/review.rs:12" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "src/lib.rs:3" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "High" }));
    expect(screen.getByRole("button", { name: "src/review.rs:12" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "src/lib.rs:3" })).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "src/review.rs:12" }));
    expect(await screen.findByText("Opened src/review.rs at line 12.")).toBeInTheDocument();
    expect(api.codeFileRead).toHaveBeenCalledWith("src/review.rs");
  });

  it("shows the markdown fallback when the review reply is not JSON", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.loadChat.mockResolvedValue({
      id: "shell-new-1",
      title: "Code",
      lines: [
        { role: "user", text: CODE_REVIEW_PROMPT },
        { role: "assistant", text: "Looks good overall." },
      ],
      earlier: 0,
    });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Ask the agent to review" }));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    expect(await screen.findByText(CODE_REVIEW_FALLBACK)).toBeInTheDocument();
    expect(screen.getByLabelText("Review as markdown")).toHaveTextContent("Looks good overall.");
    expect(screen.queryByText("Needs attention")).not.toBeInTheDocument();
  });

  it("a project switch drops the old project's review and does not reopen its finding", async () => {
    Object.assign(window, { __TAURI_INTERNALS__: {} });
    api.codeRepo.mockResolvedValue(repo());
    api.codeFileRead.mockReset();
    api.codeFileRead.mockResolvedValue({ path: "src/review.rs", text: "one\ntwo\nthree\n", root: "/work/demo" });
    api.loadChat.mockResolvedValue({
      id: "shell-new-1",
      title: "Code",
      lines: [
        { role: "user", text: CODE_REVIEW_PROMPT },
        { role: "assistant", text: REVIEW_JSON },
      ],
      earlier: 0,
    });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Ask the agent to review" }));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    await userEvent.click(await screen.findByRole("button", { name: "src/review.rs:12" }));
    expect(await screen.findByText("Opened src/review.rs at line 12.")).toBeInTheDocument();
    expect(api.codeFileRead).toHaveBeenCalledTimes(1);

    await userEvent.click(barButton("stub switch"));
    await settle();
    expect(await screen.findByRole("button", { name: "Ask the agent to review" })).toBeInTheDocument();
    expect(screen.queryByText("One risky unwrap in the new parser.")).not.toBeInTheDocument();
    expect(screen.queryByText("Opened src/review.rs at line 12.")).not.toBeInTheDocument();
    expect(api.codeFileRead).toHaveBeenCalledTimes(1);
  });

  it("a finding the editor cannot open shows the refusal, not that it opened", async () => {
    Object.assign(window, { __TAURI_INTERNALS__: {} });
    api.codeRepo.mockResolvedValue(repo());
    api.codeFileRead.mockReset();
    api.codeFileRead.mockRejectedValue("That path is outside the project.");
    const reply = JSON.stringify({
      verdict: "needs-attention",
      summary: "One finding outside the project.",
      findings: [
        {
          severity: "high",
          title: "Key file",
          body: "b",
          file: "../../.ssh/id_rsa",
          line_start: 1,
          line_end: 1,
          confidence: 0.9,
          recommendation: "r",
          next_steps: [],
        },
      ],
    });
    api.loadChat.mockResolvedValue({
      id: "shell-new-1",
      title: "Code",
      lines: [
        { role: "user", text: CODE_REVIEW_PROMPT },
        { role: "assistant", text: reply },
      ],
      earlier: 0,
    });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Ask the agent to review" }));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    await userEvent.click(await screen.findByRole("button", { name: "../../.ssh/id_rsa:1" }));
    expect(await screen.findByText("That path is outside the project.")).toBeInTheDocument();
    expect(api.codeFileRead).toHaveBeenCalledWith("../../.ssh/id_rsa");
    await settle();
    expect(screen.queryByText("Opened ../../.ssh/id_rsa at line 1.")).not.toBeInTheDocument();
  });

  it("a reply to another message is not read as the review the box was offering", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.loadChat.mockResolvedValue({
      id: "shell-new-1",
      title: "Code",
      lines: [
        { role: "user", text: "Rename the helper to parse_reply." },
        { role: "assistant", text: "Renamed the helper." },
      ],
      earlier: 0,
    });
    render(<Code shown onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Ask the agent to review" }));
    expect(screen.getByTestId("agent-chat")).toHaveTextContent(`sent [${CODE_REVIEW_PROMPT}]`);
    expect(screen.getByTestId("agent-chat")).toHaveTextContent("shown [Review uncommitted changes]");
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    await waitFor(() => expect(api.loadChat).toHaveBeenCalledTimes(1));
    await settle();
    expect(screen.queryByText(CODE_REVIEW_FALLBACK)).not.toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Code review" })).not.toBeInTheDocument();
  });

  it("navigates side tabs with ArrowRight, ArrowLeft, End, and Home", async () => {
    localStorage.removeItem(CODE_SIDE_TAB_KEY);
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    render(<Code shown onOpenSettings={() => {}} />);
    const projectsTab = screen.getByRole("tab", { name: "Projects" });
    projectsTab.focus();
    await userEvent.keyboard("{ArrowRight}");
    expect(screen.getByRole("tab", { name: "Editor" })).toHaveAttribute("aria-selected", "true");
    expect(document.activeElement).toBe(screen.getByRole("tab", { name: "Editor" }));
    await userEvent.keyboard("{End}");
    expect(screen.getByRole("tab", { name: "Settings" })).toHaveAttribute("aria-selected", "true");
    await userEvent.keyboard("{ArrowLeft}");
    expect(screen.getByRole("tab", { name: "Helpers" })).toHaveAttribute("aria-selected", "true");
    await userEvent.keyboard("{Home}");
    expect(projectsTab).toHaveAttribute("aria-selected", "true");
  });

  it("keeps Run tests the one primary CTA in Tests", async () => {
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeTestPlan.mockResolvedValue({ command: "npm test", remembered: null });
    render(<Code shown onOpenSettings={() => {}} />);
    await openSideTab("Tests");
    const runBtn = await screen.findByRole("button", { name: "Run tests" });
    expect(runBtn).toHaveClass("cta");
    await userEvent.click(runBtn);
    await waitFor(() => expect(api.codeTestRun).toHaveBeenCalledTimes(1));
    expect(document.querySelectorAll(".code-tests .cta")).toHaveLength(1);
  });

  it("keeps Editor toolbar buttons quiet so the canvas dominates and uses cta for error recovery", async () => {
    api.codeRepo.mockRejectedValueOnce("repo offline").mockResolvedValueOnce(repo());
    render(<Code shown onOpenSettings={() => {}} />);
    const retry = await screen.findByRole("button", { name: "Try again" });
    expect(retry).toHaveClass("cta");
    await userEvent.click(retry);
    const reviewBtn = await screen.findByRole("button", { name: "Ask the agent to review" });
    expect(reviewBtn).toHaveClass("quiet");
    expect(screen.getByRole("button", { name: "Refresh" })).toHaveClass("quiet");
  });

  it("preserves open diff and test output across side-tab switches", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+keep me\n", cut: false });
    api.codeTestPlan.mockResolvedValue({ command: "cargo test", remembered: "cargo test" });
    render(<Code shown onOpenSettings={() => {}} />);

    await userEvent.click(await screen.findByRole("button", { name: /src\/a\.rs/ }));
    expect(await screen.findByLabelText("Diff of src/a.rs")).toBeInTheDocument();

    await openSideTab("Tests");
    await waitFor(() => expect(screen.getByLabelText("Test command")).toHaveValue("cargo test"));
    await userEvent.click(screen.getByRole("button", { name: "Run tests" }));
    await waitFor(() => expect(api.codeTestRun).toHaveBeenCalledTimes(1));

    await openSideTab("Editor");
    expect(screen.getByLabelText("Diff of src/a.rs")).toBeVisible();
  });

  it("refreshes uncommitted changed files when an agent turn finishes and lets Diff jump into Editor", async () => {
    Object.assign(window, { __TAURI_INTERNALS__: {} });
    const initial = repo({ files: [{ path: "src/a.rs", status: "modified", staged: false }] });
    const afterTurn = repo({
      files: [
        { path: "src/a.rs", status: "modified", staged: false },
        { path: "src/new_file.rs", status: "added", staged: false },
      ],
    });
    api.codeRepo.mockResolvedValueOnce(initial).mockResolvedValue(afterTurn);
    api.codeDiff.mockResolvedValue({ path: "src/new_file.rs", text: "-old\n+pub fn hi() {}\n", cut: false });
    api.codeFileRead.mockResolvedValue({ path: "src/new_file.rs", text: "pub fn hi() {}\n", root: "/work/demo" });
    render(<Code shown onOpenSettings={() => {}} />);
    expect(await screen.findByRole("button", { name: /src\/a\.rs/ })).toBeInTheDocument();

    // Simulate agent turn start then finish.
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    await userEvent.click(await screen.findByRole("button", { name: /src\/new_file\.rs/ }));
    expect(await screen.findByLabelText("Diff of src/new_file.rs")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Open in Editor" }));
    await waitFor(() => expect(api.codeFileRead).toHaveBeenCalledWith("src/new_file.rs"));
  });

  it("resets split pane width on double-click and supports Enter, Clear, and Ask agent to fix in Tests", async () => {
    localStorage.setItem("code.agentWidthPct", "64");
    api.codeRepo.mockResolvedValue(repo({ files: [] }));
    api.codeTestPlan.mockResolvedValue({ command: "npm test", remembered: "npm test" });
    api.codeTestRun.mockResolvedValue({ command: "npm test", exit: 1, output: "FAIL src/foo.test.ts", cut: false });
    render(<Code shown onOpenSettings={() => {}} />);

    const handle = screen.getByRole("separator", { name: "Resize agent and editor" });
    expect(handle).toHaveAttribute("aria-valuenow", "64");
    await userEvent.dblClick(handle);
    expect(handle).toHaveAttribute("aria-valuenow", "50");
    expect(localStorage.getItem("code.agentWidthPct")).toBe("50");

    await openSideTab("Tests");
    const input = await screen.findByLabelText("Test command");
    await waitFor(() => expect(input).toHaveValue("npm test"));
    await userEvent.type(input, "{Enter}");
    await waitFor(() => expect(api.codeTestRun).toHaveBeenCalledWith("npm test"));
    expect(await screen.findByRole("status")).toHaveTextContent("Tests exited with 1.");

    await userEvent.click(screen.getByRole("button", { name: "Ask agent to fix" }));
    await waitFor(() => expect(screen.getByTestId("agent-chat")).toHaveTextContent("FAIL src/foo.test.ts"));

    await userEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(screen.queryByRole("log", { name: "Test output" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Ask agent to fix" })).toBeNull();
  });

  it("closes an open diff and lets Review dismiss or ask the agent to fix a finding", async () => {
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+new\n", cut: false });
    api.loadChat.mockResolvedValue({
      id: "shell-new-1",
      title: "Code",
      lines: [
        { role: "user", text: CODE_REVIEW_PROMPT },
        { role: "assistant", text: REVIEW_JSON },
      ],
      earlier: 0,
    });
    render(<Code shown onOpenSettings={() => {}} />);

    await userEvent.click(await screen.findByRole("button", { name: /src\/a\.rs/ }));
    expect(await screen.findByRole("region", { name: "Diff of src/a.rs" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Close diff" }));
    expect(screen.queryByRole("region", { name: "Diff of src/a.rs" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Ask the agent to review" }));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    await userEvent.click(screen.getByRole("button", { name: "stub reply" }));
    expect(await screen.findByText("Needs attention")).toBeInTheDocument();

    const fixButtons = screen.getAllByRole("button", { name: "Ask agent to fix" });
    await userEvent.click(fixButtons[0]);
    await waitFor(() =>
      expect(screen.getByTestId("agent-chat")).toHaveTextContent("src/review.rs:12"),
    );

    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText("Needs attention")).toBeNull();
  });
});
