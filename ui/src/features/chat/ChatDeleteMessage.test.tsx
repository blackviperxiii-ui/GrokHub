import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatEnvelope, ReactionEntry, Settings, Staged, Transcript } from "../../api";

const api = vi.hoisted(() => ({
  handler: null as ((envelope: ChatEnvelope) => void) | null,
  settingAsk: vi.fn<(text: string) => Promise<string | null>>(() => Promise.resolve(null)),
  sendChat: vi.fn<(id: string, text: string) => Promise<string>>(),
  steerChat: vi.fn(() => Promise.resolve(true)),
  forgetMessage: vi.fn<(id: string, cut: { text: string | null; later: number; reply: boolean }) => Promise<boolean>>(),
  toggleMessageReaction: vi.fn<(id: string, msgId: string, emoji: string) => Promise<ReactionEntry[]>>(),
  getSettings: vi.fn<() => Promise<Settings>>(),
  getStartChat: vi.fn<() => Promise<Transcript | null>>(),
  loadChat: vi.fn<(id: string, limit?: number) => Promise<Transcript>>(),
  listChatTabs: vi.fn(() => Promise.resolve([])),
  chatTabSwitch: vi.fn(() => Promise.resolve()),
  stageAttachment: vi.fn<() => Promise<Staged>>(),
}));

vi.mock("../../modelWait", () => ({
  modelResume: vi.fn(() => Promise.resolve(null)),
  onModelBack: () => Promise.resolve(() => {}),
}));

vi.mock("../../autoSetupApi", () => ({
  settingAsk: api.settingAsk,
}));

vi.mock("../../api", async () => {
  const { chatTabApiStubs } = await import("../../chatTabApiStubs");
  return {
  ...chatTabApiStubs(),
  workboardAddFromSession: () => Promise.resolve({ columns: [], archived: [], stamp: 1, swept: null, queueNote: null }),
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
  stageAttachment: api.stageAttachment,
  recordChatFeedback: vi.fn(() => Promise.resolve()),
  stageAttachmentPaths: vi.fn(),
  removeAttachment: vi.fn(() => Promise.resolve()),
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
};
});

import { Chat } from "../../Chat";
import { cutFor, DELETE_MESSAGE_LABEL, MESSAGE_MENU_LABEL, withoutCut } from "../../DeleteMessage";

const SETTINGS: Settings = {
  closeToTray: true,
  hasApiKey: true,
  workspace: "",
  workspacePath: "/home/user",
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
    { id: "m-1", role: "assistant", text: "First answer" },
    { id: "m-2", role: "user", text: "Second question" },
    { id: "m-3", role: "assistant", text: "Second answer" },
  ],
};

const SHOT: Staged = {
  path: "/home/user/.config/sessions/shell-chat-1/attach/1-0-a.png",
  name: "a.png",
  kind: "image",
  label: "Picture a.png",
  status: null,
};

async function deleteBubble(bubble: HTMLElement) {
  fireEvent.click(within(bubble).getByRole("button", { name: MESSAGE_MENU_LABEL }));
  fireEvent.click(screen.getByRole("menuitem", { name: DELETE_MESSAGE_LABEL }));
  fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  await waitFor(() => expect(api.forgetMessage).toHaveBeenCalled());
}

async function pasteShot() {
  fireEvent.paste(screen.getByLabelText("Message"), {
    clipboardData: { files: [new File([new Uint8Array([0x89, 0x50])], "a.png", { type: "image/png" })], types: ["Files"] },
  });
  await screen.findByText("Picture a.png");
}

function send(text: string) {
  const input = screen.getByLabelText("Message");
  fireEvent.change(input, { target: { value: text } });
  fireEvent.submit(input.closest("form")!);
}

async function liveBubble(text: string) {
  return waitFor(() => {
    const found = Array.from(document.querySelectorAll<HTMLElement>("[data-role='user']")).find(
      (el) => el.textContent === text,
    );
    expect(found).toBeDefined();
    within(found!).getByRole("button", { name: MESSAGE_MENU_LABEL });
    return found!;
  });
}

describe("deleting a chat message", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    api.handler = null;
    api.getSettings.mockResolvedValue(SETTINGS);
    api.getStartChat.mockResolvedValue(TRANSCRIPT);
    api.loadChat.mockRejectedValue("no such chat");
    api.forgetMessage.mockResolvedValue(true);
    api.stageAttachment.mockResolvedValue(SHOT);
    api.toggleMessageReaction.mockImplementation(async (_id, messageId, emoji) => [{ messageId, emoji, tsMs: 1 }]);
    api.sendChat.mockImplementation(async (conversationId) => {
      act(() => {
        api.handler?.({ conversationId, event: { kind: "text", text: "Live answer" } });
        api.handler?.({ conversationId, event: { kind: "done", stop: "end_turn" } });
      });
      return "end_turn";
    });
  });

  it("names a message sent with a picture by the words typed", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("Second answer");
    await pasteShot();
    send("what is this");
    await deleteBubble(await liveBubble("what is this\nPicture a.png"));
    expect(api.forgetMessage.mock.calls[0][1]).toMatchObject({ reply: false, text: "what is this", later: 0 });
  });

  it("names a picture sent alone by its chip", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("Second answer");
    await pasteShot();
    send("");
    await deleteBubble(await liveBubble("Picture a.png"));
    expect(api.forgetMessage.mock.calls[0][1]).toMatchObject({ reply: false, text: "Picture a.png", later: 0 });
  });

  it("names a regenerated message by what was sent", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    const block = (await screen.findByText("Second answer")).closest("[data-msg-id]") as HTMLElement;
    fireEvent.click(await within(block).findByRole("button", { name: "Regenerate reply" }));
    fireEvent.click(within(block).getByText("Shorter"));
    await deleteBubble(await liveBubble("Second question · Make it shorter."));
    expect(api.forgetMessage.mock.calls[0][1]).toMatchObject({
      reply: false,
      text: "Second question\n\n(Make it shorter.)",
      later: 0,
    });
  });

  it("reacts with the renumbered id after an earlier message is deleted", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    await deleteBubble(await screen.findByText("First question"));
    await waitFor(() => expect(screen.queryByText("First question")).toBeNull());
    const block = screen.getByText("Second question").closest("[data-msg-id]") as HTMLElement;
    fireEvent.click(await within(block).findByRole("button", { name: "React 🔥" }));
    await waitFor(() => expect(api.toggleMessageReaction).toHaveBeenCalledWith("shell-chat-1", "m-1", "🔥"));
  });

  it("counts a later repeat whether it is live or reopened", () => {
    const log = [
      { kind: "user", text: "continue\nFile a.md is on this computer at /tmp/a.md. Read it yourself. Do not ask for the contents to be pasted." },
      { kind: "assistant", text: "one" },
      { kind: "user", text: "continue\nfrom reference a.png\n[image]" },
      { kind: "assistant", text: "two" },
      { kind: "user", text: "continue\nPicture b.png", typed: "continue" },
    ];
    expect(cutFor(log, 0, 0)?.later).toBe(2);
    expect(cutFor(log, 3, 0)?.later).toBe(1);
  });

  it("moves later ids and quotes up past a deleted reply", () => {
    const log = [
      { kind: "user", text: "a", msgId: "m-4" },
      { kind: "assistant", text: "b", msgId: "m-5" },
      { kind: "assistant", text: "c" },
      {
        kind: "user",
        text: "d",
        msgId: "m-7",
        replyTo: { id: "m-4", role: "user" as const, text: "a" },
        reactions: [{ messageId: "m-7", emoji: "🔥", tsMs: 1 }],
      },
      { kind: "assistant", text: "e", msgId: "m-8" },
      { kind: "user", text: "f", msgId: "m-9", replyTo: { id: "m-8", role: "assistant" as const, text: "e" } },
    ];
    const left = withoutCut(log, cutFor(log, 1, 4)!);
    expect(left.map((item) => item.msgId)).toEqual(["m-4", "m-5", "m-6", "m-7"]);
    expect(left[1].replyTo?.id).toBe("m-4");
    expect(left[1].reactions?.[0].messageId).toBe("m-5");
    expect(left[3].replyTo?.id).toBe("m-6");
  });
});
