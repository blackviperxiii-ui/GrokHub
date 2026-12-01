import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatEnvelope, ReactionEntry, ReplyRef, Settings, Transcript } from "./api";

const api = vi.hoisted(() => ({
  handler: null as ((envelope: ChatEnvelope) => void) | null,
  reactionStore: new Map<string, ReactionEntry[]>(),
  sendChat: vi.fn<
    (
      id: string,
      text: string,
      mode?: string,
      attachments?: string[],
      untyped?: string[],
      replyTo?: ReplyRef | null,
    ) => Promise<string>
  >(),
  toggleMessageReaction: vi.fn<(id: string, msgId: string, emoji: string) => Promise<ReactionEntry[]>>(),
  getSettings: vi.fn<() => Promise<Settings>>(),
  getStartChat: vi.fn<() => Promise<Transcript | null>>(),
  loadChat: vi.fn<(id: string, limit?: number) => Promise<Transcript>>(),
}));

vi.mock("./modelWait", () => ({
  modelResume: vi.fn(() => Promise.resolve(null)),
  onModelBack: () => Promise.resolve(() => {}),
}));

vi.mock("./autoSetupApi", () => ({
  settingAsk: vi.fn(() => Promise.resolve(null)),
}));

vi.mock("./api", () => ({
  getQueue: () => Promise.resolve({ todos: [], tasks: [] }),
  onTasksChanged: () => Promise.resolve(() => {}),
  workboardAddFromSession: () => Promise.resolve({ columns: [], archived: [], stamp: 1, swept: null, queueNote: null }),
  steerTask: () => Promise.resolve({ todos: [], tasks: [] }),
  stopTask: () => Promise.resolve({ todos: [], tasks: [] }),
  commandBoxApprove: vi.fn(),
  hubSendApprove: vi.fn(),
  getDeviceGlance: vi.fn(() => Promise.resolve(null)),
  sendChat: api.sendChat,
  toggleMessageReaction: api.toggleMessageReaction,
  companionNote: vi.fn(() => Promise.resolve({ game: "", note: "" })),
  companionSetNote: vi.fn(),
  answerElicit: vi.fn(),
  getSettings: api.getSettings,
  getBehavior: vi.fn(() =>
    Promise.resolve({
      closeToTray: true,
      behavior: {
        autocomplete: false,
        composerGlow: false,
        suggestions: false,
        quietStart: "",
        quietEnd: "",
        dailyTokenBudget: 0,
        lane: "coding",
      },
      budgets: [],
    }),
  ),
  composerGhostSuggest: vi.fn(() => Promise.resolve("")),
  saveSettings: vi.fn(),
  answerPermission: vi.fn(),
  cancelChat: vi.fn(),
  chatPicture: vi.fn(),
  steerChat: vi.fn(),
  readTurn: vi.fn(),
  sideChat: vi.fn(),
  tellMain: vi.fn(),
  closeChat: vi.fn(() => Promise.resolve()),
  clearChat: vi.fn(() => Promise.resolve(null)),
  forgetMessage: vi.fn(() => Promise.resolve(true)),
  getStartChat: api.getStartChat,
  loadChat: api.loadChat,
  slashHits: vi.fn(() => Promise.resolve([])),
  runSlash: vi.fn(),
  exportChat: vi.fn(),
  openSaved: vi.fn(),
  revealSaved: vi.fn(),
  quickChips: vi.fn(() => Promise.resolve([])),
  chipOutcome: vi.fn(() => Promise.resolve(true)),
  decisionInbox: vi.fn(() => Promise.resolve([])),
  answerInbox: vi.fn(() => Promise.resolve("answered")),
  replyPick: vi.fn(() => Promise.resolve()),
  listChats: vi.fn(() => Promise.resolve([])),
  goalAct: vi.fn(() =>
    Promise.resolve({ board: { today: [], mine: [], suggested: [], season: { label: "", done: 0, trophies: [], badges: [] } } }),
  ),
  codeSessionPlan: vi.fn(() => Promise.resolve(null)),
  getHangoutMode: vi.fn(() => Promise.resolve("type" as const)),
  setHangoutMode: vi.fn(),
  listChatTabs: vi.fn(() => Promise.resolve([])),
  listArchivedChats: vi.fn(() => Promise.resolve([])),
  listDeletedChats: vi.fn(() => Promise.resolve([])),
  chatTabSwitch: vi.fn(),
  chatTabPin: vi.fn(),
  chatTabRename: vi.fn(),
  chatTabArchive: vi.fn(),
  chatTabUnarchive: vi.fn(),
  chatTabSoftDelete: vi.fn(),
  chatTabRestoreDeleted: vi.fn(),
  onChatEvent: (handler: (envelope: ChatEnvelope) => void) => {
    api.handler = handler;
    return Promise.resolve(() => {});
  },
  helperQuestions: () => Promise.resolve([]),
  onEventGap: () => Promise.resolve(() => {}),
  transcribe: vi.fn(async () => ({ words: "", line: null })),
  onFileDrop: () => Promise.resolve(() => {}),
  stageAttachment: vi.fn(),
  stageAttachmentPaths: vi.fn(),
  removeAttachment: vi.fn(),
  viewState: () => ({}),
  saveViewState: () => Promise.resolve(),
  subscribeDesktop: () => () => {},
  addAutomation: vi.fn(),
  screenshotOffer: vi.fn(() => Promise.resolve(null)),
  dismissScreenshotOffer: vi.fn(() => Promise.resolve()),
  acceptScreenshotOffer: vi.fn(),
  voiceLiveStart: vi.fn(),
  voiceLiveChat: vi.fn(),
  voiceLiveStop: vi.fn(),
  voiceLivePush: vi.fn(),
  voiceLiveListen: vi.fn(),
  voiceLivePlaying: vi.fn(),
  voiceLiveFinish: vi.fn(),
  voiceLiveHear: vi.fn(),
  voiceReplyFeed: vi.fn(),
  voiceReplyFinish: vi.fn(),
  voiceReplyHush: vi.fn(),
  voiceSpeak: vi.fn(),
  getVoiceRoute: vi.fn(() => Promise.resolve({ mode: "auto", host: "", status: "off" })),
  setVoiceRoute: vi.fn(),
  downloadModels: vi.fn(),
  isWebApp: () => false,
  getNyxFace: vi.fn(() => Promise.resolve({ enabled: false, mood: "neutral", url: null })),
}));

import { Chat } from "./Chat";

const SETTINGS: Settings = {
  closeToTray: true,
  hasApiKey: true,
  workspace: "",
  workspacePath: "/home/me",
  approvals: "ask",
  desktopControl: false,
  theme: "system",
  version: "3.1.0",
  summonHotkey: false,
  notifications: true,
  dockPanels: false,
  dockLayout: { panes: [{ tabs: ["chat"], active: 0, share: 1000, id: "pane-1" }], focused: 0 },
};

const TRANSCRIPT: Transcript = {
  id: "shell-chat-1",
  title: "First question",
  earlier: 0,
  lines: [
    { id: "m-0", role: "user", text: "First question" },
    { id: "m-1", role: "assistant", text: "First answer from Grok" },
  ],
};

describe("Chat quoted replies and emoji reactions", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    api.handler = null;
    api.reactionStore.clear();
    api.getSettings.mockResolvedValue(SETTINGS);
    api.getStartChat.mockResolvedValue(TRANSCRIPT);
    api.loadChat.mockResolvedValue({ ...TRANSCRIPT, id: "shell-code-1" });
    api.sendChat.mockResolvedValue("end_turn");
    api.toggleMessageReaction.mockImplementation(async (convId, msgId, emoji) => {
      const key = `${convId}:${msgId}`;
      const prev = api.reactionStore.get(key) ?? [];
      const exists = prev.some((r) => r.emoji === emoji);
      const next = exists
        ? prev.filter((r) => r.emoji !== emoji)
        : [
            ...prev,
            {
              messageId: msgId,
              emoji,
              tsMs: 1700000000000,
              ...(msgId === "m-1" ? { model: "grok-4.20", route: "xai/medium" } : {}),
            },
          ];
      api.reactionStore.set(key, next);
      return next;
    });
  });

  it("quotes a selected message above the composer, sends reply context, and jumps to the original on click", async () => {
    render(<Chat onOpenSettings={() => {}} />);

    const targetBubble = await screen.findByText("First answer from Grok");
    const targetBlock = targetBubble.closest("[data-msg-id='m-1']") as HTMLElement;
    expect(targetBlock).not.toBeNull();
    const scrollSpy = vi.fn();
    targetBlock.scrollIntoView = scrollSpy;

    fireEvent.click(within(targetBlock).getByRole("button", { name: "Reply to message" }));
    const banner = screen.getByRole("region", { name: "Replying to message" });
    expect(banner).toHaveTextContent("Replying to Assistant");
    expect(banner).toHaveTextContent("First answer from Grok");

    fireEvent.click(screen.getByRole("button", { name: "Cancel reply" }));
    expect(screen.queryByRole("region", { name: "Replying to message" })).toBeNull();

    fireEvent.click(within(targetBlock).getByRole("button", { name: "Reply to message" }));
    const input = screen.getByLabelText("Message");
    fireEvent.change(input, { target: { value: "Follow-up question" } });
    fireEvent.submit(input.closest("form")!);

    await waitFor(() =>
      expect(api.sendChat).toHaveBeenCalledWith(
        "shell-chat-1",
        "Follow-up question",
        undefined,
        [],
        [],
        { id: "m-1", role: "assistant", text: "First answer from Grok" },
      ),
    );
    expect(screen.queryByRole("region", { name: "Replying to message" })).toBeNull();

    const quoteBtn = await screen.findByRole("button", {
      name: /Jump to quoted message: First answer from Grok/,
    });
    fireEvent.click(quoteBtn);
    expect(scrollSpy).toHaveBeenCalled();
    expect(targetBlock).toHaveClass("msg-jump-highlight");
  });

  it("supports quick reactions, searchable full emoji picker, and tap-to-remove on user and agent messages", async () => {
    render(<Chat onOpenSettings={() => {}} />);

    await screen.findByText("First answer from Grok");
    const userBlock = document.querySelector("[data-msg-id='m-0']") as HTMLElement;
    const agentBlock = document.querySelector("[data-msg-id='m-1']") as HTMLElement;

    // Quick-react 🔥 on user message
    fireEvent.click(within(userBlock).getByRole("button", { name: "React 🔥" }));
    await waitFor(() =>
      expect(api.toggleMessageReaction).toHaveBeenCalledWith("shell-chat-1", "m-0", "🔥"),
    );
    expect(within(userBlock).getByRole("button", { name: "Remove reaction 🔥" })).toBeInTheDocument();

    // Quick-react 👍 on agent message
    fireEvent.click(within(agentBlock).getByRole("button", { name: "React 👍" }));
    await waitFor(() =>
      expect(api.toggleMessageReaction).toHaveBeenCalledWith("shell-chat-1", "m-1", "👍"),
    );
    expect(within(agentBlock).getByRole("button", { name: "Remove reaction 👍" })).toBeInTheDocument();

    // Open searchable picker, search "rocket", pick 🚀
    fireEvent.click(within(agentBlock).getByRole("button", { name: "More emojis" }));
    const search = within(agentBlock).getByLabelText("Search emojis");
    fireEvent.change(search, { target: { value: "rocket" } });
    fireEvent.click(within(agentBlock).getByRole("button", { name: /React with rocket/ }));

    await waitFor(() =>
      expect(api.toggleMessageReaction).toHaveBeenCalledWith("shell-chat-1", "m-1", "🚀"),
    );
    expect(within(agentBlock).getByRole("button", { name: "Remove reaction 🚀" })).toBeInTheDocument();

    // Tap 👍 pill again to remove it while 🚀 remains
    fireEvent.click(within(agentBlock).getByRole("button", { name: "Remove reaction 👍" }));
    await waitFor(() =>
      expect(within(agentBlock).queryByRole("button", { name: "Remove reaction 👍" })).toBeNull(),
    );
    expect(within(agentBlock).getByRole("button", { name: "Remove reaction 🚀" })).toBeInTheDocument();
  });

  it("works inside embedded Code agent view for quoted replies and reactions", async () => {
    render(<Chat embedded open={{ id: "shell-code-1", n: 1 }} onOpenSettings={() => {}} />);

    const agentMsg = await screen.findByText("First answer from Grok");
    const agentBlock = agentMsg.closest("[data-msg-id='m-1']") as HTMLElement;

    fireEvent.click(within(agentBlock).getByRole("button", { name: "React ❤️" }));
    await waitFor(() =>
      expect(api.toggleMessageReaction).toHaveBeenCalledWith("shell-code-1", "m-1", "❤️"),
    );
    expect(within(agentBlock).getByRole("button", { name: "Remove reaction ❤️" })).toBeInTheDocument();

    fireEvent.click(within(agentBlock).getByRole("button", { name: "Reply to message" }));
    const input = screen.getByRole("textbox");
    fireEvent.change(input, { target: { value: "Check imports" } });
    fireEvent.submit(input.closest("form")!);

    await waitFor(() =>
      expect(api.sendChat).toHaveBeenCalledWith(
        "shell-code-1",
        "Check imports",
        undefined,
        [],
        [],
        { id: "m-1", role: "assistant", text: "First answer from Grok" },
      ),
    );
  });
});
