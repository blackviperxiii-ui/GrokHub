import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CodeDiff, CodeRepo, VstackStatus } from "./api";
import { CODE_SIDE_TAB_KEY } from "./Code";

const api = vi.hoisted(() => ({
  codeRepo: vi.fn<() => Promise<CodeRepo>>(),
  codeDiff: vi.fn<(path: string) => Promise<CodeDiff>>(),
  codeRangeChanges: vi.fn(),
  codeRangeDiff: vi.fn(),
  codeTurnMark: vi.fn(() => Promise.resolve()),
  codeBuiltins: vi.fn(() => Promise.resolve([])),
  codeTestPlan: vi.fn(() => Promise.resolve({ command: "cargo test", remembered: null })),
  codeTestRun: vi.fn(),
  codeRunStop: vi.fn(() => Promise.resolve(true)),
  codeFilesList: vi.fn(() =>
    Promise.resolve({ path: "", entries: [{ name: "README.md", path: "README.md", dir: false }], more: false }),
  ),
  codeFileRead: vi.fn(),
  codeFileWrite: vi.fn(),
  onCodeRun: vi.fn(() => Promise.resolve(() => {})),
  codeShipPlan: vi.fn(),
  codeShipRun: vi.fn(),
  codeNewBranch: vi.fn(),
  codeActivity: vi.fn(() => Promise.resolve([])),
  codeDeployPlan: vi.fn(() =>
    Promise.resolve({
      deployEnabled: false,
      command: "",
      blocked: "Deploy is off for this project. Turn it on in Settings → Code.",
    }),
  ),
  codeDeployRun: vi.fn(),
  onCodeDeployRun: vi.fn(() => Promise.resolve(() => {})),
  codeSessionBind: vi.fn(() => Promise.resolve("/work/demo")),
  codeSessionLead: vi.fn(() => Promise.resolve(false)),
  codeSessionLeft: vi.fn(() => Promise.resolve(null)),
  codeSessionResume: vi.fn(),
  codePanelState: vi.fn(() =>
    Promise.resolve({
      workspace: "/work/demo",
      isRepo: true,
      branch: "beta",
      settings: { localOnlyNonstop: false, codeLocalOnly: false, backupRetentionWarn: 20 },
      backups: [],
      retentionWarnLimit: 20,
      retentionWarning: null,
    }),
  ),
  codePanelSettingsSave: vi.fn(),
  codePanelBackupRestore: vi.fn(),
  boardWatchView: vi.fn(() =>
    Promise.resolve({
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
    }),
  ),
  boardWatchSave: vi.fn(),
  boardWatchBoards: vi.fn(),
  vstackSyncStatus: vi.fn(),
  vstackSyncNow: vi.fn(),
  loadChat: vi.fn(() => Promise.resolve({ id: "shell-new-1", title: "Code", lines: [], earlier: 0 })),
}));

vi.mock("./api", () => api);

vi.mock("./Chat", async () => {
  const { useEffect, useState } = await import("react");
  function Chat({
    onConversation,
    onBusy,
  }: {
    onConversation?: (id: string) => void;
    onBusy?: (busy: boolean) => void;
  }) {
    const [busy, setBusy] = useState(false);
    useEffect(() => onConversation?.("shell-first"), [onConversation]);
    useEffect(() => onBusy?.(busy), [busy, onBusy]);
    return (
      <div data-testid="agent-chat">
        <button type="button" onClick={() => setBusy((now) => !now)}>
          stub reply
        </button>
      </div>
    );
  }
  return { Chat, newConversationId: () => "shell-new-1" };
});

vi.mock("./Agents", () => ({ Agents: () => <div data-testid="agent-tasks" /> }));
vi.mock("./CodeTerminal", () => ({ default: () => null }));
vi.mock("./CodeRevert", () => ({ CodeRevert: () => null }));
vi.mock("./CodeEditor", () => ({ default: () => null }));
vi.mock("./BoardWatchPanel", () => ({ BoardWatchPanel: () => null }));
vi.mock("./CodePanelSettings", () => ({ CodePanelSettings: () => null }));
vi.mock("./ReviewPanel", () => ({ CodeReviewPanel: () => null }));
vi.mock("./VstackSync", () => ({ VstackSyncBar: () => null }));
vi.mock("./CodeDeploy", () => ({ CodeDeploy: () => null }));
vi.mock("./CodeProjects", () => ({
  folderName: (path: string) => path.split("/").filter(Boolean).pop() ?? path,
  CodeProjects: () => <div data-testid="bar" />,
}));
vi.mock("./features/diff/DiffView", () => ({
  DiffView: (props: { diff: { path: string; text: string } }) => (
    <div aria-label={`Diff of ${props.diff.path}`}>{props.diff.text}</div>
  ),
  readDiffLayout: () => "unified" as const,
  writeDiffLayout: () => {},
}));

/** Memo child: counts only when refreshKey / onShipped identity change. */
const shipRenders = vi.hoisted(() => ({ n: 0 }));
vi.mock("./CodeShip", async () => {
  const React = await import("react");
  const CodeShip = React.memo(function CodeShip(props: {
    refreshKey: number;
    onShipped: () => void;
  }) {
    shipRenders.n += 1;
    return (
      <div data-testid="code-ship" data-refresh={props.refreshKey}>
        ship
      </div>
    );
  });
  return { CodeShip };
});

import { Code } from "./Code";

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

function repo(): CodeRepo {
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
  };
}

describe("Code React Compiler child skips", () => {
  beforeEach(() => {
    localStorage.setItem(CODE_SIDE_TAB_KEY, "editor");
    localStorage.removeItem("code.diffLayout");
    shipRenders.n = 0;
    api.codeRepo.mockReset();
    api.codeRepo.mockResolvedValue(repo());
    api.codeDiff.mockReset();
    api.codeDiff.mockResolvedValue({ path: "src/a.rs", text: "-old\n+new\n", cut: false });
    api.codeBuiltins.mockResolvedValue([]);
    api.vstackSyncStatus.mockResolvedValue(VSTACK);
    api.vstackSyncNow.mockResolvedValue(VSTACK);
    api.codeSessionBind.mockResolvedValue("/work/demo");
    api.codeSessionLead.mockResolvedValue(false);
    api.codeSessionLeft.mockResolvedValue(null);
    api.codePanelState.mockResolvedValue({
      workspace: "/work/demo",
      isRepo: true,
      branch: "beta",
      settings: { localOnlyNonstop: false, codeLocalOnly: false, backupRetentionWarn: 20 },
      backups: [],
      retentionWarnLimit: 20,
      retentionWarning: null,
    });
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
    api.loadChat.mockResolvedValue({ id: "shell-new-1", title: "Code", lines: [], earlier: 0 });
    api.codeDeployPlan.mockResolvedValue({
      deployEnabled: false,
      command: "",
      blocked: "Deploy is off for this project. Turn it on in Settings → Code.",
    });
    api.onCodeRun.mockResolvedValue(() => {});
    api.codeFilesList.mockResolvedValue({
      path: "",
      entries: [{ name: "README.md", path: "README.md", dir: false }],
      more: false,
    });
  });

  it("CodeShip skips while agentBusy flips (onShipped identity)", async () => {
    render(<Code shown onOpenSettings={() => {}} />);
    expect(await screen.findByTestId("code-ship")).toBeInTheDocument();
    const baseline = shipRenders.n;
    const reply = await screen.findByRole("button", { name: "stub reply" });
    for (let i = 0; i < 20; i++) {
      await userEvent.click(reply);
    }
    await waitFor(() => expect(screen.getByTestId("agent-chat")).toBeInTheDocument());
    // eslint-disable-next-line no-console
    console.log(
      JSON.stringify({
        metric: "shipBusyFlip",
        baseline,
        after: shipRenders.n,
        delta: shipRenders.n - baseline,
      }),
    );
    // Before `"use memo"` on CodeWorkspace this was 20; compiler keeps onShipped stable.
    expect(shipRenders.n - baseline).toBe(0);
  });
});

