import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Settings, SlashHit } from "../../api";
import type { ChatProject, ChatSessionLeft } from "../projects/api";

const api = vi.hoisted(() => ({
  sendChat: vi.fn(),
  getSettings: vi.fn<() => Promise<Settings>>(),
  slashHits: vi.fn<(draft: string, opts?: { conversationId?: string; codeSession?: boolean }) => Promise<SlashHit[]>>(),
  runSlash: vi.fn(),
  closeChat: vi.fn(),
  codeProjects: vi.fn(),
  chatProjectGet: vi.fn<(conversationId: string) => Promise<ChatProject | null>>(),
  chatProjectAttach: vi.fn(),
  chatProjectPick: vi.fn(),
  chatProjectDetach: vi.fn(),
  chatProjectFiles: vi.fn<(conversationId: string, query?: string) => Promise<string[]>>(),
  chatSessionLeft: vi.fn<(conversationId: string) => Promise<ChatSessionLeft | null>>(),
  chatSessionResume: vi.fn<(conversationId: string) => Promise<string>>(),
  chatRangeChanges: vi.fn(),
  chatConflicts: vi.fn(),
  shipStatus: vi.fn(),
}));

vi.mock("../../api", async () => {
  const { chatTabApiStubs } = await import("../../chatTabApiStubs");
  return {
    ...chatTabApiStubs(),
    quickChips: () => Promise.resolve([]),
    chipOutcome: () => Promise.resolve(true),
    sendChat: api.sendChat,
    getSettings: api.getSettings,
    slashHits: api.slashHits,
    runSlash: api.runSlash,
    closeChat: api.closeChat,
    codeProjects: api.codeProjects,
    shipStatus: api.shipStatus,
    getStartChat: () => Promise.resolve(null),
    loadChat: vi.fn(),
    onChatEvent: () => Promise.resolve(() => {}),
    helperQuestions: () => Promise.resolve([]),
    onEventGap: () => Promise.resolve(() => {}),
    onFileDrop: () => Promise.resolve(() => {}),
    stageAttachment: vi.fn(),
    stageAttachmentPaths: vi.fn(),
    pickAttachments: vi.fn(),
    removeAttachment: vi.fn(),
  };
});

vi.mock("../projects/api", () => ({
  chatProjectGet: api.chatProjectGet,
  chatProjectAttach: api.chatProjectAttach,
  chatProjectPick: api.chatProjectPick,
  chatProjectDetach: api.chatProjectDetach,
  chatProjectFiles: api.chatProjectFiles,
  chatSessionLeft: api.chatSessionLeft,
  chatSessionResume: api.chatSessionResume,
}));

vi.mock("../chat-actions/api", () => ({
  chatTurnMark: () => Promise.resolve(),
  chatRangeChanges: api.chatRangeChanges,
  chatRangeDiff: vi.fn(),
  chatTurnHunk: vi.fn(),
  chatTurnUndoAll: vi.fn(),
  chatRewindSteps: () => Promise.resolve([]),
  chatRewindRestore: vi.fn(),
  chatTurnUndo: vi.fn(),
  chatTurnKeep: vi.fn(),
  chatRevertList: () => Promise.resolve([]),
  chatRevertPlan: vi.fn(),
  chatRevertRun: vi.fn(),
  chatConflicts: api.chatConflicts,
  chatConflictPick: vi.fn(),
  chatConflictResolved: vi.fn(),
}));

import { Chat } from "../../Chat";

const SETTINGS: Settings = {
  closeToTray: true,
  hasApiKey: true,
  workspace: "",
  workspacePath: "/home/user",
  approvals: "always",
  desktopControl: false,
  theme: "system",
  version: "3.16.0",
  summonHotkey: false,
  notifications: true,
  dockPanels: false,
  dockLayout: { panes: [{ tabs: ["chat"], active: 0, share: 1000, id: "pane-1" }], focused: 0 },
};

const REPO_PROJECT: ChatProject = {
  path: "/home/user/my-app",
  name: "my-app",
  branch: "feat-x",
  dirty: 2,
  isRepo: true,
  missing: false,
};

describe("Chat-to-Code mentions, picker, slash aliases, and session resume", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    api.getSettings.mockResolvedValue(SETTINGS);
    api.sendChat.mockResolvedValue("end_turn");
    api.closeChat.mockResolvedValue(undefined);
    api.codeProjects.mockResolvedValue({ projects: [], active: null });
    api.chatProjectGet.mockResolvedValue(null);
    api.chatProjectFiles.mockResolvedValue(["src/App.tsx", "src/Chat.tsx"]);
    api.chatSessionLeft.mockResolvedValue(null);
    api.chatSessionResume.mockResolvedValue("Continue this project chat where it left off.\nGoal: Ship mentions");
    api.chatRangeChanges.mockResolvedValue({
      range: "turn",
      files: [],
      base: "beta",
      unmarked: false,
    });
    api.chatConflicts.mockResolvedValue({ operation: null, finish: null, files: [] });
    api.shipStatus.mockResolvedValue({
      blocked: [],
      checks: { branch: "feat-x", review: { state: "clean" }, tests: { state: "noCommand" }, secrets: [] },
      commit: null,
      shipped: null,
    });
    api.slashHits.mockImplementation(async (draft, opts) => {
      const disabled = opts?.codeSession ? null : "Attach a git project to this chat first.";
      const all: SlashHit[] = [
        { cmd: "/diff", hint: "Open Changes card", insert: "/diff", runOnPick: true, disabled },
        { cmd: "/commit", hint: "Open Ship card", insert: "/commit", runOnPick: true, disabled },
      ];
      const q = draft.trim().toLowerCase();
      return all.filter((h) => h.cmd.startsWith(q));
    });
  });

  it("shows a composer hint when @file is typed without an attached project", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    const box = screen.getByLabelText("Message");
    await userEvent.type(box, "check @file");
    expect(screen.getByText("Attach a project to use @file mentions.")).toBeVisible();
    expect(screen.getByRole("button", { name: "Attach project" })).toBeVisible();
    expect(screen.queryByRole("button", { name: "Pick a project file" })).toBeNull();
  });

  it("shows disabled tooltip on /diff and /commit when no project is attached", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    const box = screen.getByLabelText("Message");
    await userEvent.type(box, "/diff");
    const opt = await screen.findByRole("option", { name: /\/diff/ });
    expect(opt).toHaveAttribute("aria-disabled", "true");
    expect(opt).toHaveAttribute("title", "Attach a git project to this chat first.");
    const anchor = opt.querySelector(".gh-tooltip-anchor");
    expect(anchor).not.toBeNull();
    fireEvent.pointerEnter(anchor!, { pointerType: "mouse" });
    expect(await screen.findByRole("tooltip")).toHaveTextContent("Attach a git project to this chat first.");
  });

  it("inserts @file:rel/path from the project file picker and inline @file: autocomplete", async () => {
    api.chatProjectGet.mockResolvedValue(REPO_PROJECT);
    render(<Chat onOpenSettings={() => {}} />);
    const pickBtn = await screen.findByRole("button", { name: "Pick a project file" });
    await userEvent.click(pickBtn);
    await userEvent.click(await screen.findByRole("option", { name: "src/App.tsx" }));
    const box = screen.getByLabelText("Message");
    expect(box).toHaveValue("@file:src/App.tsx ");

    // Inline @file: mention completion also replaces the prefix with @file:rel/path.
    api.chatProjectFiles.mockResolvedValue(["src/Chat.tsx"]);
    await userEvent.type(box, "and @file:src/Ch");
    const inlineOpt = await screen.findByRole("option", { name: "src/Chat.tsx" });
    await userEvent.click(inlineOpt);
    expect(box).toHaveValue("@file:src/App.tsx and @file:src/Chat.tsx ");
  });

  it("opens Changes on /diff and Ship on /commit when a git project is attached", async () => {
    api.chatProjectGet.mockResolvedValue(REPO_PROJECT);
    render(<Chat onOpenSettings={() => {}} />);
    await screen.findByRole("toolbar", { name: "Project actions" });
    const box = screen.getByLabelText("Message");

    await userEvent.type(box, "/diff{Enter}");
    expect(await screen.findByRole("group", { name: "Changes" })).toBeVisible();

    await userEvent.type(box, "/commit{Enter}");
    expect(await screen.findByRole("group", { name: "Ship" })).toBeVisible();
  });

  it("shows the session resume chip on a project chat with a checkpoint and resumes on click", async () => {
    api.chatProjectGet.mockResolvedValue(REPO_PROJECT);
    api.chatSessionLeft.mockResolvedValue({
      goal: "Ship mentions",
      next: "Wire project file picker",
      blocker: "",
    });
    render(<Chat onOpenSettings={() => {}} />);
    expect(await screen.findByText("Wire project file picker")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Resume session" }));
    await waitFor(() =>
      expect(api.sendChat).toHaveBeenCalledWith(
        expect.stringMatching(/^shell-/),
        "Continue this project chat where it left off.\nGoal: Ship mentions",
        undefined,
      ),
    );
  });
});
