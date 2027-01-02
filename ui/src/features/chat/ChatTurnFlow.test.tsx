// Turn flow in the real Chat: steering, resending, reopening and held follow-ups.
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatEnvelope, ChatEvent, Settings, Staged, Transcript } from "../../api";

const api = vi.hoisted(() => ({
  handler: null as ((envelope: ChatEnvelope) => void) | null,
  settingAsk: vi.fn<(text: string) => Promise<string | null>>(() => Promise.resolve(null)),
  sendChat: vi.fn<(id: string, text: string, mode?: string, files?: string[]) => Promise<string>>(),
  steerChat: vi.fn(() => Promise.resolve(true)),
  getSettings: vi.fn<() => Promise<Settings>>(),
  getStartChat: vi.fn<() => Promise<Transcript | null>>(),
  loadChat: vi.fn<(id: string, limit?: number) => Promise<Transcript>>(),
  listChatTabs: vi.fn(() => Promise.resolve([])),
  chatTabSwitch: vi.fn(() => Promise.resolve()),
  stageAttachment: vi.fn<() => Promise<Staged>>(),
  runSlash: vi.fn(),
  held: new Map<string, string[]>(),
  busyMode: "steer",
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
  toggleMessageReaction: vi.fn(),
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
  forgetMessage: vi.fn(),
  getStartChat: api.getStartChat,
  loadChat: api.loadChat,
  slashHits: vi.fn(() => Promise.resolve([])),
  runSlash: api.runSlash,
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
  loadHeldFollowups: (id: string) => Promise.resolve([...(api.held.get(id) ?? [])]),
  saveHeldFollowups: (id: string, lines: string[]) => {
    api.held.set(id, [...lines]);
    return Promise.resolve();
  },
  loadBusyMode: () => Promise.resolve(api.busyMode),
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

import { Chat, type Prefill } from "../../Chat";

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

const OTHER: Transcript = {
  id: "shell-chat-2",
  title: "Other",
  earlier: 0,
  lines: [
    { id: "m-0", role: "user", text: "Earlier ask" },
    { id: "m-1", role: "assistant", text: "Earlier answer" },
  ],
};

const box = () => screen.getByLabelText("Message") as HTMLTextAreaElement;
const bubbles = () => Array.from(document.querySelectorAll("[data-role='user'], [data-role='assistant']")).map((el) => el.textContent);
const tick = () => act(() => new Promise<void>((done) => setTimeout(done, 30)));

function send(text: string) {
  fireEvent.change(box(), { target: { value: text } });
  fireEvent.submit(box().closest("form")!);
}

function emit(event: ChatEvent, conversationId = TRANSCRIPT.id) {
  act(() => api.handler?.({ conversationId, event }));
}

async function pasteShot() {
  fireEvent.paste(box(), {
    clipboardData: { files: [new File([new Uint8Array([0x89, 0x50])], "a.png", { type: "image/png" })], types: ["Files"] },
  });
  await screen.findByText("Picture a.png");
}

async function regenerate(reply: string, choice = "Try again") {
  const block = (await screen.findByText(reply)).closest("[data-msg-id]") as HTMLElement;
  fireEvent.click(await within(block).findByRole("button", { name: "Regenerate reply" }));
  fireEvent.click(within(block).getByText(choice));
}

/** The next send stays open until `end` or `fail`. */
function hold() {
  const turn = { end: (_stop: string) => {}, fail: (_err: string) => {} };
  api.sendChat.mockImplementationOnce(
    () =>
      new Promise<string>((resolve, reject) => {
        turn.end = resolve;
        turn.fail = reject;
      }),
  );
  return turn;
}

async function open(props: { prefill?: Prefill } = {}) {
  const view = (more: { prefill?: Prefill; open?: { id: string; n: number } }) => (
    <Chat onOpenSettings={() => {}} {...more} />
  );
  const { rerender } = render(view(props));
  await screen.findByText("Second answer");
  await waitFor(() => expect(api.handler).not.toBeNull());
  return (more: { prefill?: Prefill; open?: { id: string; n: number } }) => rerender(view(more));
}

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.clear();
  api.handler = null;
  api.held.clear();
  api.busyMode = "steer";
  api.getSettings.mockResolvedValue(SETTINGS);
  api.getStartChat.mockResolvedValue(TRANSCRIPT);
  api.loadChat.mockImplementation(async (id) => {
    if (id === TRANSCRIPT.id) return TRANSCRIPT;
    if (id === OTHER.id) return OTHER;
    throw "no such chat";
  });
  api.stageAttachment.mockResolvedValue(SHOT);
  api.runSlash.mockResolvedValue({ kind: "retry" });
  api.sendChat.mockReset().mockImplementation(async (conversationId) => {
    act(() => {
      api.handler?.({ conversationId, event: { kind: "text", text: "Live answer" } });
      api.handler?.({ conversationId, event: { kind: "done", stop: "end_turn" } });
    });
    return "end_turn";
  });
});

describe("a steered turn", () => {
  const BEFORE = "Take the morning train to the coast.";
  const AFTER = "The bus is half the price.";

  async function steered(withTool: boolean, reply: string[]) {
    const turn = hold();
    await open();
    send("plan my trip");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    emit({ kind: "text", text: BEFORE });
    await screen.findByText(BEFORE);
    send("actually make it cheaper");
    await waitFor(() => expect(bubbles()).toContain("actually make it cheaper"));
    if (withTool) emit({ kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "" });
    emit({ kind: "text", text: AFTER });
    await screen.findByText(AFTER);
    emit({ kind: "done", stop: "end_turn", reply });
    await act(async () => turn.end("end_turn"));
    return bubbles().slice(4);
  }

  it("shows each sentence once when the reply comes back joined", async () => {
    expect(await steered(false, [BEFORE + AFTER])).toEqual(["plan my trip", BEFORE, "actually make it cheaper", AFTER]);
  });

  it("shows each sentence once when a tool split the reply", async () => {
    expect(await steered(true, [BEFORE, AFTER])).toEqual(["plan my trip", BEFORE, "actually make it cheaper", AFTER]);
  });
});

describe("sending a message again", () => {
  it("regenerating an older reply sends that reply's ask", async () => {
    await open();
    await regenerate("First answer", "Shorter");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(api.sendChat.mock.calls[0][1]).toBe("First question\n\n(Make it shorter.)");
  });

  it("regenerate and /retry carry the latest message's files", async () => {
    await open();
    await pasteShot();
    send("what is this");
    await regenerate("Live answer");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1]).toEqual([TRANSCRIPT.id, "what is this", undefined, [SHOT.path]]);
    await waitFor(() => expect(bubbles().at(-1)).toBe("Live answer"));
    await tick();
    send("/retry");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(3));
    expect(api.sendChat.mock.calls[2]).toEqual([TRANSCRIPT.id, "what is this", undefined, [SHOT.path]]);
  });

  it("an older message with files goes again without its chip labels", async () => {
    await open();
    await pasteShot();
    send("what is this");
    await screen.findByText("Live answer");
    await tick();
    send("and now");
    await waitFor(() => expect(screen.getAllByText("Live answer")).toHaveLength(2));
    await tick();
    const block = screen.getAllByText("Live answer")[0].closest("[data-msg-id]") as HTMLElement;
    fireEvent.click(await within(block).findByRole("button", { name: "Regenerate reply" }));
    fireEvent.click(within(block).getByText("Try again"));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(3));
    expect(api.sendChat.mock.calls[2]).toEqual([TRANSCRIPT.id, "what is this", undefined]);
  });

  it("Send now after a free-model stop carries the files", async () => {
    api.sendChat.mockRejectedValueOnce("Today's free OpenRouter requests are used up. Your message is kept.");
    await open();
    await pasteShot();
    send("what is this");
    fireEvent.click(await screen.findByRole("button", { name: "Send now" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1]).toEqual([TRANSCRIPT.id, "what is this", undefined, [SHOT.path]]);
  });
});

describe("opening a chat from another page", () => {
  it("shows the saved messages with the draft", async () => {
    const show = await open();
    show({ prefill: { text: "Back to it", n: 1, conversationId: OTHER.id } });
    await screen.findByText("Earlier answer");
    expect(bubbles()).toEqual(["Earlier ask", "Earlier answer"]);
    expect(box().value).toBe("Back to it");
  });

  it("shows the earlier discussion of a Pulse card", async () => {
    api.loadChat.mockImplementation(async (id) => ({
      ...OTHER,
      id,
      lines: [
        { id: "m-0", role: "user", text: "Why did it crash?" },
        { id: "m-1", role: "assistant", text: "The driver timed out." },
      ],
    }));
    const show = await open();
    show({ prefill: { text: "Let's talk about this", n: 1, conversationId: "shell-pulse-crash-1" } });
    await screen.findByText("The driver timed out.");
    expect(api.loadChat.mock.calls[0][0]).toBe("shell-pulse-crash-1");
    expect(bubbles()).toEqual(["Why did it crash?", "The driver timed out."]);
    expect(box().value).toBe("Let's talk about this");
  });

  it("starts a resume below the saved messages, once they loaded", async () => {
    let land: (t: Transcript) => void = () => {};
    api.loadChat.mockImplementation(() => new Promise((resolve) => (land = resolve)));
    const show = await open();
    show({ prefill: { text: "Resume the run", n: 1, send: true, conversationId: OTHER.id } });
    await tick();
    expect(api.sendChat).not.toHaveBeenCalled();
    await act(async () => land(OTHER));
    await screen.findByText("Live answer");
    expect(api.sendChat.mock.calls[0].slice(0, 2)).toEqual([OTHER.id, "Resume the run"]);
    expect(bubbles()).toEqual(["Earlier ask", "Earlier answer", "Resume the run", "Live answer"]);
  });

  it("opens a new chat empty, with no error", async () => {
    const show = await open();
    show({ prefill: { text: "Fresh start", n: 1, send: true, conversationId: "shell-new-1" } });
    await screen.findByText("Live answer");
    expect(bubbles()).toEqual(["Fresh start", "Live answer"]);
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("follow-ups held behind a background turn", () => {
  it.each(["halted", "rejected"])("wait in the box after a %s turn", async (how) => {
    api.busyMode = "queue";
    const turn = hold();
    const show = await open();
    send("build it");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    await tick();
    send("then deploy");
    await waitFor(() => expect(api.held.get(TRANSCRIPT.id)).toEqual(["then deploy"]));
    show({ open: { id: OTHER.id, n: 1 } });
    await screen.findByText("Earlier answer");
    await act(async () => (how === "halted" ? turn.end("halted") : turn.fail("The model went away.")));
    show({ open: { id: TRANSCRIPT.id, n: 2 } });
    await waitFor(() => expect(bubbles()).toContain("build it"));
    await tick();
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    expect(box().value).toBe("then deploy");
  });
});
