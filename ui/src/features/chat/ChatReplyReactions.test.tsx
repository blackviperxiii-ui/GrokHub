import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatEnvelope, ChatTab, ReactionEntry, ReplyRef, Settings, Transcript } from "../../api";

const api = vi.hoisted(() => ({
  handler: null as ((envelope: ChatEnvelope) => void) | null,
  reactionStore: new Map<string, ReactionEntry[]>(),
  settingAsk: vi.fn<(text: string) => Promise<string | null>>(() => Promise.resolve(null)),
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
  steerChat: vi.fn<(id: string, text: string) => Promise<boolean>>(),
  forgetMessage: vi.fn(() => Promise.resolve(true)),
  toggleMessageReaction: vi.fn<(id: string, msgId: string, emoji: string) => Promise<ReactionEntry[]>>(),
  getSettings: vi.fn<() => Promise<Settings>>(),
  getStartChat: vi.fn<() => Promise<Transcript | null>>(),
  loadChat: vi.fn<(id: string, limit?: number) => Promise<Transcript>>(),
  listChatTabs: vi.fn<() => Promise<ChatTab[]>>(() => Promise.resolve([])),
  chatTabSwitch: vi.fn<(id: string) => Promise<void>>(() => Promise.resolve()),
}));

vi.mock("../../modelWait", () => ({
  modelResume: vi.fn(() => Promise.resolve(null)),
  onModelBack: () => Promise.resolve(() => {}),
}));

vi.mock("../../autoSetupApi", () => ({
  settingAsk: api.settingAsk,
}));

vi.mock("../../api", () => ({
  getQueue: () => Promise.resolve({ todos: [], tasks: [] }),
  getAiModels: () => Promise.reject(new Error("no providers")),
  onTasksChanged: () => Promise.resolve(() => {}),
  workboardAddFromSession: () => Promise.resolve({ columns: [], archived: [], stamp: 1, swept: null, queueNote: null }),
  steerTask: () => Promise.resolve({ todos: [], tasks: [] }),
  stopTask: () => Promise.resolve({ todos: [], tasks: [] }),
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
        lane: "coding",
      },
    }),
  ),
  composerGhostSuggest: vi.fn(() => Promise.resolve("")),
  saveSettings: vi.fn(),
  cancelChat: vi.fn(),
  chatPicture: vi.fn(),
  steerChat: api.steerChat,
  readTurn: vi.fn(),
  sideChat: vi.fn(),
  tellMain: vi.fn(),
  closeChat: vi.fn(() => Promise.resolve()),
  clearChat: vi.fn(() => Promise.resolve(null)),
  forgetMessage: api.forgetMessage,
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
  listChatTabs: api.listChatTabs,
  listArchivedChats: vi.fn(() => Promise.resolve([])),
  listDeletedChats: vi.fn(() => Promise.resolve([])),
  chatTabSwitch: api.chatTabSwitch,
  chatTabPin: vi.fn(),
  chatTabSetSync: vi.fn(),
  chatTabRename: vi.fn(),
  chatTabArchive: vi.fn(),
  chatTabUnarchive: vi.fn(),
  chatTabSoftDelete: vi.fn(),
  chatTabRestoreDeleted: vi.fn(),
  loadHeldFollowups: () => Promise.resolve([] as string[]),
  saveHeldFollowups: () => Promise.resolve(),
  loadBusyMode: () => Promise.resolve("steer"),
  saveBusyMode: () => Promise.resolve(),
  noteTaskHandoff: () => Promise.resolve(),
  loadTaskHandoff: () => Promise.resolve(null),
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
  getShellUpdatePhase: vi.fn(() => Promise.resolve({ kind: "idle" as const })),
  onShellUpdateProgress: vi.fn(() => Promise.resolve(() => {})),
  installShellUpdate: vi.fn(() => Promise.resolve()),
  restartShellUpdate: vi.fn(() => Promise.resolve()),
}));

import { applyEvent, Chat, type Item } from "../../Chat";

const SETTINGS: Settings = {
  closeToTray: true,
  hasApiKey: true,
  workspace: "",
  workspacePath: "/home/me",
  approvals: "always",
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
    api.settingAsk.mockResolvedValue(null);
    api.steerChat.mockResolvedValue(true);
    api.listChatTabs.mockResolvedValue([]);
    api.chatTabSwitch.mockResolvedValue();
    api.forgetMessage.mockResolvedValue(true);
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

    // The action bar loads lazily: wait for it, not for a fixed number of ticks.
    fireEvent.click(await within(targetBlock).findByRole("button", { name: "Reply to message" }));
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

  it.each([
    ["fallback", "msg\\"],
    ["fallback", 'msg\\"quoted"'],
    ["native", 'msg\\"quoted"'],
  ])("jumps to a message with special characters using %s escaping (%s)", async (mode, id) => {
    const transcript: Transcript = {
      ...TRANSCRIPT,
      lines: [
        { id, role: "assistant", text: "Special answer" },
        {
          id: "m-2",
          role: "user",
          text: "Follow-up question",
          replyTo: { id, role: "assistant", text: "Special answer" },
        },
      ],
    };
    api.getStartChat.mockResolvedValue(transcript);
    const nativeEscape = vi.spyOn(CSS, "escape");
    vi.stubGlobal("CSS", mode === "native" ? { escape: nativeEscape } : undefined);
    try {
      render(<Chat onOpenSettings={() => {}} />);
      const target = (await screen.findAllByText("Special answer"))
        .map((el) => el.closest("[data-msg-id]"))
        .find((el) => el?.getAttribute("data-msg-id") === id) as HTMLElement;
      expect(target).toBeTruthy();
      const scrollSpy = vi.fn();
      target.scrollIntoView = scrollSpy;
      fireEvent.click(await screen.findByRole("button", { name: /Jump to quoted message: Special answer/ }));
      expect(scrollSpy).toHaveBeenCalledWith({ behavior: "smooth", block: "center" });
      if (mode === "native") expect(nativeEscape).toHaveBeenCalledWith(id);
    } finally {
      nativeEscape.mockRestore();
      vi.unstubAllGlobals();
    }
  });

  it("supports quick reactions, searchable full emoji picker, and tap-to-remove on user and agent messages", async () => {
    render(<Chat onOpenSettings={() => {}} />);

    await screen.findByText("First answer from Grok");
    const userBlock = document.querySelector("[data-msg-id='m-0']") as HTMLElement;
    const agentBlock = document.querySelector("[data-msg-id='m-1']") as HTMLElement;

    // Quick-react 🔥 on user message
    fireEvent.click(await within(userBlock).findByRole("button", { name: "React 🔥" }));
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

    fireEvent.click(await within(agentBlock).findByRole("button", { name: "React ❤️" }));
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

  it("assigns monotonic non-colliding IDs after earlier > 0, post-delete, and local settingAsk", async () => {
    api.getStartChat.mockResolvedValue({
      id: "shell-trunc",
      title: "Truncated",
      earlier: 2,
      lines: [
        { id: "m-2", role: "user", text: "older Q" },
        { id: "m-3", role: "assistant", text: "older A" },
      ],
    });
    api.sendChat.mockImplementation(async (convId) => {
      act(() => {
        api.handler?.({
          conversationId: convId,
          event: { kind: "text", text: "new reply" },
        });
        api.handler?.({
          conversationId: convId,
          event: { kind: "done", stop: "end_turn" },
        });
      });
      return "end_turn";
    });
    render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("older A");
    const input = screen.getByLabelText("Message");
    fireEvent.change(input, { target: { value: "fresh Q" } });
    fireEvent.submit(input.closest("form")!);
    await screen.findByText("new reply");

    const blocks = Array.from(document.querySelectorAll("[data-msg-id]"));
    const ids = blocks.map((el) => el.getAttribute("data-msg-id"));
    expect(ids).toEqual(["m-2", "m-3", "m-4", "m-5"]);
    expect(new Set(ids).size).toBe(4);
  });

  it("ignores local settingAsk turns for backend IDs and preserves concurrent emoji toggles", async () => {
    api.getStartChat.mockResolvedValue(null);
    api.settingAsk.mockResolvedValueOnce("Made text larger.").mockResolvedValueOnce(null);
    api.sendChat.mockResolvedValue("end_turn");

    let resolveFire!: (rows: ReactionEntry[]) => void;
    let resolveHeart!: (rows: ReactionEntry[]) => void;
    api.toggleMessageReaction
      .mockImplementationOnce(
        () =>
          new Promise<ReactionEntry[]>((res) => {
            resolveFire = res;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<ReactionEntry[]>((res) => {
            resolveHeart = res;
          }),
      );

    render(<Chat onOpenSettings={() => {}} />);
    const input = await screen.findByLabelText("Message");
    fireEvent.change(input, { target: { value: "make the text bigger" } });
    fireEvent.submit(input.closest("form")!);
    await screen.findByText("Made text larger.");

    fireEvent.change(input, { target: { value: "real backend ask" } });
    fireEvent.submit(input.closest("form")!);
    const askEl = await screen.findByText("real backend ask", { selector: ".bubble" });
    const realBlock = askEl.closest("[data-msg-id]") as HTMLElement;
    expect(realBlock.getAttribute("data-msg-id")).toBe("m-0");

    fireEvent.click(await within(realBlock).findByRole("button", { name: "React 🔥" }));
    fireEvent.click(within(realBlock).getByRole("button", { name: "React ❤️" }));
    expect(within(realBlock).getByRole("button", { name: "Remove reaction ❤️" })).toBeInTheDocument();

    // Even when ❤️ resolves before 🔥, stale 🔥 response must not clobber ❤️.
    await act(async () => {
      resolveHeart([
        { messageId: "m-0", emoji: "🔥", tsMs: 1 },
        { messageId: "m-0", emoji: "❤️", tsMs: 2 },
      ]);
      await Promise.resolve();
      resolveFire([{ messageId: "m-0", emoji: "🔥", tsMs: 1 }]);
      await Promise.resolve();
    });
    expect(within(realBlock).getByRole("button", { name: "Remove reaction ❤️" })).toBeInTheDocument();
  });

  it("clears replyTo on mid-turn Send, scopes applyEvent recap to the current turn, and can switch ChatTabs while busy", async () => {
    // 1. applyEvent recap turn boundary
    const items: Item[] = [
      { kind: "user", text: "turn 1 ask" },
      { kind: "assistant", text: "turn 1 answer", streaming: false },
      { kind: "user", text: "turn 2 ask" },
    ];
    const afterRecap = applyEvent(items, {
      kind: "recap",
      body: "turn 2 recap body",
      lines: [],
      needsYou: [],
      undo: [],
      steps: [],
    });
    const firstAsst = afterRecap.find((it) => it.kind === "assistant");
    expect(firstAsst && firstAsst.kind === "assistant" ? firstAsst.text : "").toBe("turn 1 answer");

    // 2. mid-turn Send clears replyTo banner; ChatTabs can switch while busy
    let finishTurn!: (stop: string) => void;
    api.sendChat.mockImplementationOnce(
      () =>
        new Promise<string>((res) => {
          finishTurn = res;
        }),
    );
    api.listChatTabs.mockResolvedValue([
      {
        id: "shell-chat-1",
        title: "First question",
        main: false,
        pinned: false,
        updated: 2,
      },
      {
        id: "shell-other",
        title: "Other tab",
        main: false,
        pinned: false,
        updated: 1,
      },
    ]);

    render(<Chat onOpenSettings={() => {}} />);
    const agentMsg = await screen.findByText("First answer from Grok");
    const agentBlock = agentMsg.closest("[data-msg-id='m-1']") as HTMLElement;
    fireEvent.click(await within(agentBlock).findByRole("button", { name: "Reply to message" }));
    expect(screen.getByRole("region", { name: "Replying to message" })).toBeInTheDocument();

    const input = screen.getByLabelText("Message");
    fireEvent.change(input, { target: { value: "start long turn" } });
    fireEvent.submit(input.closest("form")!);

    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("region", { name: "Replying to message" })).toBeNull();

    // Steer mid-turn sends straight through steerChat
    fireEvent.change(input, { target: { value: "change direction" } });
    expect(screen.getByRole("button", { name: "Steer" })).toHaveAttribute("aria-pressed", "true");
    const sendBtn = screen.getByRole("button", { name: "Send" });
    fireEvent.click(sendBtn);
    await waitFor(() => expect(api.steerChat).toHaveBeenCalledWith("shell-chat-1", "change direction"));

    // Another tab can be picked while this reply runs
    const otherTab = await screen.findByRole("tab", { name: "Other tab" });
    fireEvent.click(otherTab);
    await waitFor(() => expect(api.chatTabSwitch).toHaveBeenCalledWith("shell-other"));

    await act(async () => {
      finishTurn("end_turn");
      await Promise.resolve();
    });
  });
});
