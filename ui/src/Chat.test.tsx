import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { DELETE_ASK_QUESTION, DELETE_MESSAGE_LABEL, DELETE_REPLY_QUESTION, MESSAGE_MENU_LABEL } from "./DeleteMessage";
import type { ComponentProps } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Approvals,
  ChatEnvelope,
  ChatEvent,
  ElicitAction,
  LocalAiView,
  Mood,
  NyxLook,
  PlanMeta,
  PlanStateWire,
  QuickChip,
  SessionMode,
  Settings,
  TodoWire,
  Transcript,
} from "./api";

const api = vi.hoisted(() => ({
  handler: null as ((envelope: ChatEnvelope) => void) | null,
  getDeviceGlance: vi.fn<() => Promise<{ sharing: boolean; frame: string | null } | null>>(() =>
    Promise.resolve(null),
  ),
  gap: null as (() => void) | null,
  sendChat: vi.fn<
    (
      id: string,
      text: string,
      mode?: SessionMode,
      attachments?: string[],
      untyped?: string[],
      replyTo?: { messageId: string; text: string } | null,
      plan?: { planOrigin?: "user" | "nyx"; planTrigger?: string },
    ) => Promise<string>
  >(),
  getQueue: vi.fn<(id?: string) => Promise<{ todos: unknown[]; tasks: unknown[]; plan?: unknown }>>(() =>
    Promise.resolve({ todos: [], tasks: [] }),
  ),
  checkOpenRouter: vi.fn(() => Promise.resolve({})),
  companionNote: vi.fn(() => Promise.resolve({ game: "Hades", note: "" })),
  companionSetNote: vi.fn<(appId: number, text: string) => Promise<string>>(),
  answerElicit:
    vi.fn<
      (id: string, callId: string, action: ElicitAction, field?: string | null, value?: string) => Promise<void>
    >(),
  getSettings: vi.fn<() => Promise<Settings>>(),
  getLocalAi: vi.fn<() => Promise<LocalAiView>>(() => Promise.reject(new Error("no local AI here"))),
  getBehavior: vi.fn(() =>
    Promise.resolve({
      closeToTray: true,
      behavior: {
        autocomplete: false,
        composerGlow: false,
        suggestions: true,
        sendReplyChips: false,
        quietStart: "",
        quietEnd: "",
        lane: "coding",
      },
    }),
  ),
  composerGhostSuggest: vi.fn<(draft: string) => Promise<string>>(() => Promise.resolve("")),
  saveSettings:
    vi.fn<
      (tray: boolean, ws: string, approvals: Approvals, desk: boolean) => Promise<Settings>
    >(),
  cancelChat: vi.fn<(id: string) => Promise<void>>(),
  chatPicture: vi.fn<(path: string) => Promise<string>>(),
  steerChat: vi.fn<(id: string, text: string) => Promise<boolean>>(),
  loadHeldFollowups: vi.fn<(id: string) => Promise<string[]>>(),
  saveHeldFollowups: vi.fn<(id: string, lines: string[]) => Promise<void>>(),
  loadBusyMode: vi.fn<(id: string) => Promise<string>>(),
  saveBusyMode: vi.fn<(id: string, mode: string) => Promise<void>>(),
  noteTaskHandoff: vi.fn<(id: string, text: string) => Promise<void>>(),
  readTurn: vi.fn((text: string) =>
    Promise.resolve({ route: "steer", text, ack: "Got it, I'll fold that in after this step" }),
  ),
  sideChat:
    vi.fn<(id: string, sideId: string, question: string, ask: string, soFar: string) => Promise<string>>(),
  tellMain: vi.fn<(id: string, question: string, answer: string) => Promise<{ text: string; steered: boolean }>>(),
  closeChat: vi.fn<(id: string) => Promise<void>>(),
  clearChat: vi.fn<(id: string) => Promise<Transcript | null>>(),
  forgetMessage:
    vi.fn<(id: string, cut: { reply: boolean; text: string | null; later: number }) => Promise<boolean>>(),
  getStartChat: vi.fn<() => Promise<Transcript | null>>(),
  loadChat: vi.fn<(id: string, limit?: number) => Promise<Transcript>>(),
  slashHits: vi.fn(() => Promise.resolve([])),
  runSlash: vi.fn(),
  exportChat: vi.fn(),
  openSaved: vi.fn(),
  revealSaved: vi.fn(),
  quickChips: vi.fn<(surface: string, id?: string, draft?: string, mode?: SessionMode) => Promise<QuickChip[]>>(),
  chipOutcome: vi.fn<(surface: string, id: string, picked: boolean) => Promise<boolean>>(),
  settleHiddenChip: vi.fn<(surface: string, id: string, answer: string) => Promise<boolean>>(),
  codeSessionPlan: vi.fn<(id: string) => Promise<string | null>>(),
  decisionInbox: vi.fn(() => Promise.resolve([])),
  answerInbox: vi.fn(() => Promise.resolve("answered")),
  replyPick: vi.fn(() => Promise.resolve()),
  listChats: vi.fn(() => Promise.resolve([])),
  getMission: vi.fn(() => Promise.resolve({ active: null, recent: [], xp: null })),
  getPcSnapshot: vi.fn(() => Promise.reject(new Error("no snapshot"))),
  getPulse: vi.fn(() => Promise.resolve({ feed: [], today: 0, note: "", ideas: [] })),
  getHome: vi.fn(() => Promise.resolve({ preset: "mission_control", xpBar: true, slots: [], xp: null })),
  goalAct: vi.fn(() => Promise.resolve({ board: { today: [], mine: [], suggested: [], season: { label: "", done: 0, trophies: [], badges: [] } } })),
  listChatTabs: vi.fn(() => Promise.resolve([])),
  listArchivedChats: vi.fn(() => Promise.resolve([])),
  listDeletedChats: vi.fn(() => Promise.resolve([])),
  chatTabSwitch: vi.fn(),
  chatTabPin: vi.fn(),
  chatTabSetSync: vi.fn(),
  chatTabRename: vi.fn(),
  chatTabArchive: vi.fn(),
  chatTabUnarchive: vi.fn(),
  chatTabSoftDelete: vi.fn(),
  chatTabRestoreDeleted: vi.fn(),
  sessionMarkPlanDone: vi.fn((conversationId: string, planId?: string) =>
    Promise.resolve({
      planId: planId ?? "plan-1",
      conversationId,
      runId: "r1",
      activeRunId: "r1",
      origin: "user" as const,
      state: "dismissed" as const,
      createdMs: 1,
      updatedMs: 2,
      revision: 2,
    }),
  ),
}));

// The router's no-route wait: the test says when a model is back.
const wait = vi.hoisted(() => ({
  back: null as (() => void) | null,
  modelResume: vi.fn<(id: string) => Promise<{ conversationId: string; ask: string; note: string } | null>>(
    () => Promise.resolve(null),
  ),
}));
vi.mock("./modelWait", () => ({
  modelResume: wait.modelResume,
  onModelBack: (handler: () => void) => {
    wait.back = handler;
    return Promise.resolve(() => {});
  },
}));

// A chat line that asks for a setting is answered by auto setup.
const auto = vi.hoisted(() => ({
  settingAsk: vi.fn<(text: string) => Promise<string | null>>(() => Promise.resolve(null)),
}));
vi.mock("./autoSetupApi", () => auto);

const nyxLook = vi.hoisted(() =>
  vi.fn<() => Promise<(NyxLook & { mood: Mood }) | null>>(() => Promise.resolve(null)),
);

vi.mock("./api", () => ({
  // The helper strip above the composer: no helper runs in these tests.
  getQueue: api.getQueue,
  nyxLook,
  sessionMarkPlanDone: api.sessionMarkPlanDone,
  getAiModels: () => Promise.reject(new Error("no providers")),
  onTasksChanged: () => Promise.resolve(() => {}),
  workboardAddFromSession: () => Promise.resolve({ columns: [], archived: [], stamp: 1, swept: null, queueNote: null }),
  steerTask: () => Promise.resolve({ todos: [], tasks: [] }),
  stopTask: () => Promise.resolve({ todos: [], tasks: [] }),
  getDeviceGlance: api.getDeviceGlance,
  sendChat: api.sendChat,
  checkOpenRouter: api.checkOpenRouter,
  companionNote: api.companionNote,
  companionSetNote: api.companionSetNote,
  answerElicit: api.answerElicit,
  getSettings: api.getSettings,
  getLocalAi: api.getLocalAi,
  getBehavior: api.getBehavior,
  composerGhostSuggest: api.composerGhostSuggest,
  saveSettings: api.saveSettings,
  cancelChat: api.cancelChat,
  chatPicture: api.chatPicture,
  steerChat: api.steerChat,
  loadHeldFollowups: api.loadHeldFollowups,
  saveHeldFollowups: api.saveHeldFollowups,
  loadBusyMode: api.loadBusyMode,
  saveBusyMode: api.saveBusyMode,
  noteTaskHandoff: api.noteTaskHandoff,
  readTurn: api.readTurn,
  sideChat: api.sideChat,
  tellMain: api.tellMain,
  closeChat: api.closeChat,
  clearChat: api.clearChat,
  recordChatFeedback: vi.fn(() => Promise.resolve(true)),
  forgetMessage: api.forgetMessage,
  getStartChat: api.getStartChat,
  loadChat: api.loadChat,
  slashHits: api.slashHits,
  runSlash: api.runSlash,
  exportChat: api.exportChat,
  openSaved: api.openSaved,
  revealSaved: api.revealSaved,
  quickChips: api.quickChips,
  chipOutcome: api.chipOutcome,
  settleHiddenChip: api.settleHiddenChip,
  decisionInbox: api.decisionInbox,
  answerInbox: api.answerInbox,
  replyPick: api.replyPick,
  listChats: api.listChats,
  getMission: api.getMission,
  getPcSnapshot: api.getPcSnapshot,
  getPulse: api.getPulse,
  getHome: api.getHome,
  goalAct: api.goalAct,
  codeSessionPlan: api.codeSessionPlan,
  listChatTabs: api.listChatTabs,
  listArchivedChats: api.listArchivedChats,
  listDeletedChats: api.listDeletedChats,
  chatTabSwitch: api.chatTabSwitch,
  chatTabPin: api.chatTabPin,
  chatTabSetSync: api.chatTabSetSync,
  chatTabRename: api.chatTabRename,
  chatTabArchive: api.chatTabArchive,
  chatTabUnarchive: api.chatTabUnarchive,
  chatTabSoftDelete: api.chatTabSoftDelete,
  chatTabRestoreDeleted: api.chatTabRestoreDeleted,
  onChatEvent: (handler: (envelope: ChatEnvelope) => void) => {
    api.handler = handler;
    return Promise.resolve(() => {});
  },
  helperQuestions: () => Promise.resolve([]),
  onEventGap: (handler: () => void) => {
    api.gap = handler;
    return Promise.resolve(() => {});
  },
  // Push to talk has its own tests (Mic.test.tsx).
  transcribe: vi.fn(async () => ({ words: "", line: null })),
  // Attachments have their own tests (AttachChips.test.tsx).
  onFileDrop: () => Promise.resolve(() => {}),
  stageAttachment: vi.fn(),
  stageAttachmentPaths: vi.fn(),
  pickAttachments: vi.fn(),
  removeAttachment: vi.fn(),
  listChatDeferredAttachments: vi.fn(() => Promise.resolve([])),
  ensureChatAttachment: vi.fn(),
  onSyncApplied: () => Promise.resolve(() => {}),
  // Chat mounts useShellUpdate; idle keeps the strip quiet in these tests.
  getShellUpdatePhase: () => Promise.resolve({ kind: "idle" as const }),
  onShellUpdateProgress: () => Promise.resolve(() => {}),
  installShellUpdate: () => Promise.resolve(),
  restartShellUpdate: () => Promise.resolve(),
}));

import {
  AGENT_EMPTY,
  AGENT_PLACEHOLDER,
  applyDoneReply,
  applyEvent,
  Chat,
  CHAT_EMPTY,
  EARLIER_STEP,
  EVENTS_LOST,
  HALTED_LINE,
  INTERRUPTED_LINE,
  NO_PLAN,
  isScratchChat,
  itemsFrom,
  MISSION_BUSY,
  newConversationId,
  PLAN_NEXT,
  type Item,
} from "./Chat";
import { ASK_TRACKED } from "./Goals";
import { PRODUCT_NAME } from "./brand";
import { CODE_REVIEW_JSON_SCHEMA } from "./codeReview";
import { NEEDS_YOU_ANNOUNCE_LABEL } from "./features/chat/NeedsYouLiveRegion";
import { PRINT_LAB_BUSY, printLabChat } from "./features/print-lab/chatStore";
import type { ChatProject } from "./features/projects/api";
import { getPlanSnapshot } from "./features/todos/planStore";
import { DISMISSED_KEY } from "./features/signed-out/SignedOutCard";
import { COMPOSER_DRAFTS_KEY, writeComposerDraft } from "./features/chat/composerDrafts";

const projectGet = vi.hoisted(() => vi.fn<(id: string) => Promise<ChatProject | null>>(() => Promise.resolve(null)));
vi.mock("./features/projects/api", async (load) => ({
  ...(await load<typeof import("./features/projects/api")>()),
  chatProjectGet: projectGet,
}));

const routeApi = vi.hoisted(() => ({
  view: {
    mode: "auto" as "auto" | "always_local" | "prefer_cloud",
    effective: "auto" as "auto" | "always_local" | "prefer_cloud",
    forced: false,
    forcedWhy: null as string | null,
    cloudReady: false,
    frontierReady: false,
    offline: false,
    resourcesFree: true,
  },
  getRouteMode: vi.fn(async () => routeApi.view),
  setRouteMode: vi.fn(async () => routeApi.view),
  noteRouteOverride: vi.fn(async () => routeApi.view),
}));
vi.mock("./features/route-mode/api", () => routeApi);

const SAVED: Transcript = {
  id: "shell-saved",
  title: "paint colours",
  lines: [
    { role: "user", text: "pick a paint colour" },
    { role: "tools", text: "read_file, web_search" },
    { role: "assistant", text: "Try **blue**." },
  ],
  earlier: 0,
};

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

function chip(id: string, label: string, value: string, over: Partial<QuickChip> = {}): QuickChip {
  return {
    id,
    label,
    value,
    action: "ask",
    hint: id.startsWith("reply-") ? "Suggested in the reply" : "",
    primary: false,
    ...over,
  };
}

/** Holds sendChat open until `finish` is called, like a turn in flight. */
/** `nyx_core::shell_line::prompt("git status")`. */
const GIT_STATUS_PROMPT =
  "Run this shell command in the project folder, exactly as written and once, " +
  "then show me what it printed and its exit code. Don't change it or run " +
  "anything else.\n\n```sh\ngit status\n```";

function holdTurn() {
  let finish: (stop?: string) => void = () => {};
  api.sendChat.mockImplementation(
    () => new Promise<string>((resolve) => (finish = (stop = "end_turn") => resolve(stop))),
  );
  return () => finish();
}

async function startTurn(text: string) {
  await userEvent.type(screen.getByLabelText("Message"), `${text}{Enter}`);
  await waitFor(() => expect(api.sendChat).toHaveBeenCalled());
  return api.sendChat.mock.calls[api.sendChat.mock.calls.length - 1][0];
}

function emit(conversationId: string, event: ChatEvent, meta?: ChatEnvelope["meta"]) {
  act(() => api.handler?.({ conversationId, event, meta }));
}

/** A question card; with `labels` it offers them as buttons. */
function question(id: string, message: string, labels: string[]): ChatEvent {
  return {
    kind: "elicit",
    id,
    server: "Question",
    message,
    mode: "form",
    url: "",
    fieldName: "answer",
    fieldTitle: "Answer",
    secret: false,
    options: labels.map((label) => ({ label, description: "", recommended: false })),
  };
}

/** Only what the signed-out card reads: the router switch, the status word and the picked model. */
function localAi(state: string, on: boolean): LocalAiView {
  return {
    localUse: { on, hint: "" },
    status: { state },
    picker: {
      selected: "qwen-small",
      onThisPc: [],
      models: [
        { id: "big", name: "Big Model", size: "40 GB", bucket: "wontFit", preselected: false },
        { id: "qwen-small", name: "Qwen Small", size: "2.1 GB", bucket: "fast", preselected: true },
      ],
    },
  } as unknown as LocalAiView;
}

/** Settings → Behavior → Send reply suggestions on click. */
function sendReplyChips(on: boolean) {
  api.getBehavior.mockResolvedValue({
    closeToTray: true,
    behavior: {
      autocomplete: false,
      composerGlow: false,
      suggestions: true,
      sendReplyChips: on,
      quietStart: "",
      quietEnd: "",
      lane: "coding",
    },
  });
}

describe("Chat", () => {
  beforeEach(() => {
    // Stream text batches per animation frame; run the frame sync so existing
    // emit→assert tests keep seeing the concatenated bubble immediately.
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      cb(performance.now());
      return 1;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});
    api.getDeviceGlance.mockReset().mockResolvedValue(null);
    api.getLocalAi.mockReset().mockRejectedValue(new Error("no local AI here"));
    routeApi.view = {
      mode: "auto",
      effective: "auto",
      forced: false,
      forcedWhy: null,
      cloudReady: false,
      frontierReady: false,
      offline: false,
      resourcesFree: true,
    };
    routeApi.getRouteMode.mockClear();
    routeApi.noteRouteOverride.mockClear();
    localStorage.removeItem(DISMISSED_KEY);
    localStorage.removeItem(COMPOSER_DRAFTS_KEY);
    for (const fn of [
      api.sendChat,
      api.cancelChat,
      api.closeChat,
      api.answerElicit,
      api.saveSettings,
      api.loadChat,
      api.chatPicture,
    ]) {
      fn.mockReset();
    }
    // The real call always answers with a promise; the page handles its refusal.
    api.closeChat.mockResolvedValue();
    api.steerChat.mockReset().mockResolvedValue(false);
    api.loadHeldFollowups.mockReset().mockResolvedValue([]);
    api.saveHeldFollowups.mockReset().mockResolvedValue();
    api.loadBusyMode.mockReset().mockResolvedValue("steer");
    api.saveBusyMode.mockReset().mockResolvedValue();
    api.noteTaskHandoff.mockReset().mockResolvedValue();
    api.getStartChat.mockReset().mockResolvedValue(null);
    api.quickChips.mockReset().mockResolvedValue([]);
    api.chipOutcome.mockReset().mockResolvedValue(true);
    api.settleHiddenChip.mockReset().mockResolvedValue(true);
    api.getSettings.mockReset().mockResolvedValue(SETTINGS);
    api.getBehavior.mockReset().mockResolvedValue({
      closeToTray: true,
      behavior: {
        autocomplete: false,
        composerGlow: false,
        suggestions: true,
        sendReplyChips: false,
        quietStart: "",
        quietEnd: "",
        lane: "coding",
      },
    });
    api.composerGhostSuggest.mockReset().mockResolvedValue("");
    api.handler = null;
    api.gap = null;
  });

  it("never asks for or shows a plan nudge, even when one is waiting", async () => {
    const desktop = window as unknown as Record<string, unknown>;
    const invoke = vi.fn(async (command: string): Promise<unknown> => {
      if (command === "budget_card") {
        return { key: "nudge", eyebrow: "Your plan", title: "Want details?", note: "", primary: "Details", secondary: "Not now" };
      }
      if (command === "plugin:event|listen") return 1;
      if (command === "plugin:event|unlisten") return null;
      throw new Error(`not mocked: ${command}`);
    });
    desktop.__TAURI_INTERNALS__ = { invoke, transformCallback: (fn: unknown) => fn };
    desktop.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
    try {
      const view = render(<Chat onOpenSettings={() => {}} />);
      await screen.findByLabelText("Message");
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
      expect(screen.queryByText("Want details?")).toBeNull();
      expect(invoke.mock.calls.map(([command]) => command)).not.toContain("budget_card");
      view.unmount();
    } finally {
      delete desktop.__TAURI_INTERNALS__;
      delete desktop.__TAURI_EVENT_PLUGIN_INTERNALS__;
    }
  });

  function enableAutocomplete() {
    api.getBehavior.mockResolvedValue({
      closeToTray: true,
      behavior: {
        autocomplete: true,
        composerGlow: false,
        suggestions: true,
        sendReplyChips: false,
        quietStart: "",
        quietEnd: "",
        lane: "coding",
      },
    });
  }

  it("Tab accepts a ghost suggestion when slash is closed; typing clears it", async () => {
    enableAutocomplete();
    api.composerGhostSuggest.mockResolvedValue(" world");
    render(<Chat onOpenSettings={() => {}} />);
    const box = await screen.findByRole("textbox", { name: "Message" });
    await userEvent.type(box, "hello");
    await waitFor(() => expect(api.composerGhostSuggest).toHaveBeenCalledWith("hello"), {
      timeout: 1000,
    });
    await waitFor(() => expect(document.querySelector(".composer-ghost-sug")?.textContent).toBe(" world"));
    fireEvent.keyDown(box, { key: "Tab" });
    expect(box).toHaveValue("hello world");
    expect(document.querySelector(".composer-ghost-sug")).toBeNull();
    expect(api.sendChat).not.toHaveBeenCalled();

    api.composerGhostSuggest.mockClear().mockResolvedValue(" again");
    await userEvent.type(box, "!");
    expect(document.querySelector(".composer-ghost-sug")).toBeNull();
  });

  it("AC-1 empty composer with chips and autocomplete shows only the placeholder", async () => {
    enableAutocomplete();
    api.quickChips.mockResolvedValue([chip("pred-1", "Explain it", "Explain the error.")]);
    api.composerGhostSuggest.mockResolvedValue(" world");
    render(<Chat onOpenSettings={() => {}} />);
    const box = await screen.findByRole("textbox", { name: "Message" });
    await screen.findByRole("button", { name: "Explain it" });
    await waitFor(() => expect(api.getBehavior).toHaveBeenCalled());
    box.focus();
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 500));
    });
    expect(document.querySelector(".composer-ghost")).toBeNull();
    expect(document.querySelector(".composer-ghost-sug")).toBeNull();
    expect(box).toHaveAttribute("placeholder", expect.stringMatching(/^Message /));
    expect(api.composerGhostSuggest).not.toHaveBeenCalled();
  });

  it("AC-2 whitespace-only input never requests or shows a ghost", async () => {
    enableAutocomplete();
    api.quickChips.mockResolvedValue([chip("pred-1", "Explain it", "Explain the error.")]);
    api.composerGhostSuggest.mockResolvedValue(" world");
    render(<Chat onOpenSettings={() => {}} />);
    const box = await screen.findByRole("textbox", { name: "Message" });
    await screen.findByRole("button", { name: "Explain it" });
    await waitFor(() => expect(api.getBehavior).toHaveBeenCalled());

    for (const value of ["   ", "\n", "\t"]) {
      api.composerGhostSuggest.mockClear();
      fireEvent.change(box, { target: { value } });
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 500));
      });
      expect(document.querySelector(".composer-ghost")).toBeNull();
      expect(api.composerGhostSuggest).not.toHaveBeenCalled();
    }

    fireEvent.change(box, { target: { value: "hello" } });
    await waitFor(() => expect(api.composerGhostSuggest).toHaveBeenCalledWith("hello"), {
      timeout: 1000,
    });
    await waitFor(() => expect(document.querySelector(".composer-ghost-sug")?.textContent).toBe(" world"));
    api.composerGhostSuggest.mockClear();
    fireEvent.change(box, { target: { value: "   " } });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 500));
    });
    expect(document.querySelector(".composer-ghost")).toBeNull();
    expect(api.composerGhostSuggest).not.toHaveBeenCalled();
  });

  it(
    "AC-2 visible suggestion replaced with whitespace-only (spaces, newline, tab) hides ghost and skips requests",
    async () => {
      enableAutocomplete();
      api.quickChips.mockResolvedValue([chip("pred-1", "Explain it", "Explain the error.")]);
      api.composerGhostSuggest.mockResolvedValue(" world");
      render(<Chat onOpenSettings={() => {}} />);
      const box = await screen.findByRole("textbox", { name: "Message" });
      await screen.findByRole("button", { name: "Explain it" });
      await waitFor(() => expect(api.getBehavior).toHaveBeenCalled());

      for (const value of ["   ", "\n", "\t"]) {
        api.composerGhostSuggest.mockClear();
        fireEvent.change(box, { target: { value: "hello" } });
        await waitFor(() => expect(api.composerGhostSuggest).toHaveBeenCalledWith("hello"), {
          timeout: 1000,
        });
        await waitFor(() => expect(document.querySelector(".composer-ghost-sug")?.textContent).toBe(" world"));
        api.composerGhostSuggest.mockClear();
        fireEvent.change(box, { target: { value } });
        expect(box).toHaveValue(value);
        await act(async () => {
          await new Promise((resolve) => setTimeout(resolve, 500));
        });
        expect(document.querySelector(".composer-ghost")).toBeNull();
        expect(document.querySelector(".composer-ghost-sug")).toBeNull();
        expect(api.composerGhostSuggest).not.toHaveBeenCalled();
      }
    },
    15_000,
  );

  it("AC-3 typing hello then Tab accepts the ghost without sending", async () => {
    enableAutocomplete();
    api.quickChips.mockResolvedValue([chip("pred-1", "Explain it", "Explain the error.")]);
    api.composerGhostSuggest.mockResolvedValue(" world");
    render(<Chat onOpenSettings={() => {}} />);
    const box = await screen.findByRole("textbox", { name: "Message" });
    await screen.findByRole("button", { name: "Explain it" });
    await waitFor(() => expect(api.getBehavior).toHaveBeenCalled());
    expect(document.querySelector(".composer-ghost")).toBeNull();
    expect(document.querySelector(".composer-ghost-sug")).toBeNull();
    await userEvent.type(box, "hello");
    await waitFor(() => expect(document.querySelector(".composer-ghost-sug")?.textContent).toBe(" world"), {
      timeout: 1000,
    });
    fireEvent.keyDown(box, { key: "Tab" });
    expect(box).toHaveValue("hello world");
    expect(document.querySelector(".composer-ghost-sug")).toBeNull();
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("AC-4 clearing cancels pending and stored ghosts; same text needs a fresh response", async () => {
    enableAutocomplete();
    let resolveSuggest: (value: string) => void = () => {};
    api.composerGhostSuggest.mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          resolveSuggest = resolve;
        }),
    );
    render(<Chat onOpenSettings={() => {}} />);
    const box = await screen.findByRole("textbox", { name: "Message" });
    await userEvent.type(box, "hello");
    await waitFor(() => expect(api.composerGhostSuggest).toHaveBeenCalledWith("hello"), {
      timeout: 1000,
    });
    fireEvent.change(box, { target: { value: "" } });
    await act(async () => {
      resolveSuggest(" world");
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    expect(document.querySelector(".composer-ghost")).toBeNull();

    api.composerGhostSuggest.mockClear().mockResolvedValue(" again");
    fireEvent.change(box, { target: { value: "hello" } });
    expect(document.querySelector(".composer-ghost-sug")).toBeNull();
    await waitFor(() => expect(api.composerGhostSuggest).toHaveBeenCalledWith("hello"), {
      timeout: 1000,
    });
    await waitFor(() => expect(document.querySelector(".composer-ghost-sug")?.textContent).toBe(" again"));

    api.sendChat.mockResolvedValue("end_turn");
    fireEvent.change(box, { target: { value: "send me now" } });
    await userEvent.type(box, "{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalled());
    await waitFor(() => expect(box).toHaveValue(""));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 500));
    });
    expect(document.querySelector(".composer-ghost")).toBeNull();
  });

  it("AC-4 clearing a visible suggestion drops it so re-entering the same text does not show the old ghost", async () => {
    enableAutocomplete();
    let resolveSecond: (value: string) => void = () => {};
    api.composerGhostSuggest.mockResolvedValueOnce(" world").mockImplementationOnce(
      () =>
        new Promise<string>((resolve) => {
          resolveSecond = resolve;
        }),
    );
    render(<Chat onOpenSettings={() => {}} />);
    const box = await screen.findByRole("textbox", { name: "Message" });
    await waitFor(() => expect(api.getBehavior).toHaveBeenCalled());

    await userEvent.type(box, "hello");
    await waitFor(() => expect(api.composerGhostSuggest).toHaveBeenCalledWith("hello"), {
      timeout: 1000,
    });
    await waitFor(() => expect(document.querySelector(".composer-ghost-sug")?.textContent).toBe(" world"));

    fireEvent.change(box, { target: { value: "" } });
    expect(document.querySelector(".composer-ghost")).toBeNull();
    expect(document.querySelector(".composer-ghost-sug")).toBeNull();

    fireEvent.change(box, { target: { value: "hello" } });
    expect(document.querySelector(".composer-ghost")).toBeNull();
    expect(document.querySelector(".composer-ghost-sug")).toBeNull();

    await waitFor(() => expect(api.composerGhostSuggest).toHaveBeenCalledTimes(2), {
      timeout: 1000,
    });
    expect(api.composerGhostSuggest).toHaveBeenLastCalledWith("hello");
    expect(document.querySelector(".composer-ghost")).toBeNull();
    expect(document.querySelector(".composer-ghost-sug")).toBeNull();

    await act(async () => {
      resolveSecond(" again");
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    await waitFor(() => expect(document.querySelector(".composer-ghost-sug")?.textContent).toBe(" again"));
  });

  it("AC-5 a restored draft shows no ghost until the user edits it", async () => {
    enableAutocomplete();
    api.composerGhostSuggest.mockResolvedValue(" world");
    writeComposerDraft("shell-main", { text: "hello", untyped: [], unsent: false });
    api.getStartChat.mockResolvedValue({
      id: "shell-main",
      title: "Main",
      lines: [
        { role: "user", text: "prior" },
        { role: "assistant", text: "ok" },
      ],
      earlier: 0,
    });
    api.loadChat.mockResolvedValue({
      id: "shell-main",
      title: "Main",
      lines: [
        { role: "user", text: "prior" },
        { role: "assistant", text: "ok" },
      ],
      earlier: 0,
    });
    render(<Chat onOpenSettings={() => {}} />);
    const box = await screen.findByRole("textbox", { name: "Message" });
    await waitFor(() => expect(box).toHaveValue("hello"));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 500));
    });
    expect(document.querySelector(".composer-ghost")).toBeNull();
    expect(api.composerGhostSuggest).not.toHaveBeenCalled();

    await userEvent.type(box, "!");
    await waitFor(() => expect(api.composerGhostSuggest).toHaveBeenCalled(), { timeout: 1000 });
    await waitFor(() => expect(document.querySelector(".composer-ghost-sug")?.textContent).toBe(" world"));
  });

  it("AC-8 quick chips still work; autocomplete off shows no ghost; empty Tab inserts nothing", async () => {
    api.quickChips.mockResolvedValue([chip("pred-1", "Explain it", "Explain the error.")]);
    render(<Chat onOpenSettings={() => {}} />);
    const box = await screen.findByRole("textbox", { name: "Message" });
    const chipBtn = await screen.findByRole("button", { name: "Explain it" });
    await userEvent.type(box, "hello");
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 500));
    });
    expect(document.querySelector(".composer-ghost")).toBeNull();
    expect(api.composerGhostSuggest).not.toHaveBeenCalled();
    fireEvent.change(box, { target: { value: "" } });
    fireEvent.keyDown(box, { key: "Tab" });
    expect(box).toHaveValue("");
    expect(api.chipOutcome).not.toHaveBeenCalled();
    fireEvent.click(chipBtn);
    await waitFor(() => expect(api.sendChat).toHaveBeenCalled());
  });

  it("lights the composer while a reply runs only with Composer glow on", async () => {
    const form = () => document.querySelector("form.composer")!;
    let finish = holdTurn();
    const { unmount } = render(<Chat onOpenSettings={() => {}} />);
    await startTurn("hello");
    expect(form().classList.contains("glowing")).toBe(false);
    act(() => finish());
    unmount();

    api.getBehavior.mockResolvedValue({
      closeToTray: true,
      behavior: {
        autocomplete: false,
        composerGlow: true,
        suggestions: true,
        sendReplyChips: false,
        quietStart: "",
        quietEnd: "",
        lane: "coding",
      },
    });
    api.sendChat.mockReset();
    finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(api.getBehavior).toHaveBeenCalled());
    await screen.findByRole("textbox", { name: "Message" });
    expect(form().classList.contains("glowing")).toBe(false);
    await startTurn("hello again");
    expect(form().classList.contains("glowing")).toBe(true);
    act(() => finish());
    await waitFor(() => expect(form().classList.contains("glowing")).toBe(false));
  });

  it("says part of the reply may be missing after a gap in the web app's events", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    act(() => api.gap?.());
    expect(screen.queryByText(EVENTS_LOST)).toBeNull();
    await startTurn("hello");
    act(() => api.gap?.());
    expect(screen.getByText(EVENTS_LOST)).toBeVisible();
    finish();
  });

  it("a turn no model answered goes again once by itself when one is back, with the note", async () => {
    const paused = "protocol error: No model in your plan is answering right now.";
    api.sendChat.mockRejectedValueOnce(paused).mockResolvedValueOnce("end_turn");
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("Summarize inbox");
    expect(await screen.findByText(paused)).toBeVisible();

    wait.modelResume.mockImplementation((asked) =>
      Promise.resolve(
        asked === id
          ? { conversationId: id, ask: "Summarize inbox", note: "xAI is answering again; resumed: Summarize inbox" }
          : null,
      ),
    );
    act(() => wait.back?.());
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1].slice(0, 2)).toEqual([id, "Summarize inbox"]);
    expect(await screen.findByText("xAI is answering again; resumed: Summarize inbox")).toBeVisible();
    // The ask is on screen once: going again adds no second line.
    expect(screen.getAllByText("Summarize inbox")).toHaveLength(1);
    expect(screen.queryByText(paused)).toBeNull();
    wait.modelResume.mockReset().mockResolvedValue(null);
  });

  it("an ask that goes again by itself counts from then, not from the first try", async () => {
    const clock = vi.spyOn(Date, "now").mockReturnValue(100_000);
    try {
      api.sendChat.mockRejectedValueOnce("protocol error: No model in your plan is answering right now.");
      render(<Chat onOpenSettings={() => {}} />);
      const id = await startTurn("Summarize inbox");
      wait.modelResume.mockResolvedValue({ conversationId: id, ask: "Summarize inbox", note: "Back." });
      const finish = holdTurn();
      clock.mockReturnValue(7_300_000);
      act(() => wait.back?.());
      await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
      clock.mockReturnValue(7_305_000);
      emit(id, { kind: "thought", text: "Look." });
      emit(id, { kind: "text", text: "Done." });
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
      expect(await screen.findByRole("button", { name: "Thought for 5s" })).toBeVisible();
    } finally {
      clock.mockRestore();
      wait.modelResume.mockReset().mockResolvedValue(null);
    }
  });

  it("with activity hidden, the wait keeps its timer after a hidden thought", async () => {
    localStorage.setItem("shell.showThinking", "false");
    api.getSettings.mockResolvedValue({ ...SETTINGS, showThinking: false });
    const clock = vi.spyOn(Date, "now").mockReturnValue(100_000);
    try {
      const finish = holdTurn();
      render(<Chat onOpenSettings={() => {}} />);
      const id = await startTurn("think hard");
      emit(id, { kind: "thought", text: "Hidden." });
      clock.mockReturnValue(112_000);
      expect(await screen.findByText("12s", {}, { timeout: 2_500 })).toHaveClass("trace-timer");
      expect(document.querySelector('[data-role="trace"]')).toBeNull();
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
    } finally {
      clock.mockRestore();
      localStorage.removeItem("shell.showThinking");
    }
  });

  it("puts a prefill in the box without sending it, and a new one replaces it", async () => {
    const { rerender } = render(
      <Chat onOpenSettings={() => {}} prefill={{ text: "close the done cards", n: 1 }} />,
    );
    const box = screen.getByRole("textbox", { name: "Message" });
    expect(box).toHaveValue("close the done cards");
    expect(api.sendChat).not.toHaveBeenCalled();

    rerender(<Chat onOpenSettings={() => {}} prefill={{ text: "check the build", n: 2 }} />);
    expect(box).toHaveValue("check the build");
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("keeps the words in the box while Print Lab's drawer gets a reply in this chat", async () => {
    const owns = vi.spyOn(printLabChat, "owns").mockReturnValue(true);
    try {
      render(<Chat onOpenSettings={() => {}} />);
      const box = screen.getByRole("textbox", { name: "Message" });
      await userEvent.type(box, "and the supports?{Enter}");
      expect(await screen.findByText(PRINT_LAB_BUSY)).toBeVisible();
      expect(api.sendChat).not.toHaveBeenCalled();
      expect(box).toHaveValue("and the supports?");
    } finally {
      owns.mockRestore();
    }
  });

  it("a focus prefill puts the cursor after its text, ready to type on", async () => {
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const box = screen.getByRole("textbox", { name: "Message" });
    expect(box).not.toHaveFocus();
    rerender(<Chat onOpenSettings={() => {}} prefill={{ text: "Ask my agent Writer: ", n: 1, focus: true }} />);
    expect(box).toHaveFocus();
    await userEvent.keyboard("draft the launch post");
    expect(box).toHaveValue("Ask my agent Writer: draft the launch post");
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("a second focus prefill moves the cursor back to the end", async () => {
    const opening = "Ask my agent Writer: ";
    const { rerender } = render(<Chat onOpenSettings={() => {}} prefill={{ text: opening, n: 1, focus: true }} />);
    const box = screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
    await userEvent.type(box, "the launch post");
    box.setSelectionRange(0, 0);
    box.blur();
    rerender(<Chat onOpenSettings={() => {}} prefill={{ text: opening, n: 2, focus: true }} />);
    expect(box).toHaveValue("Ask my agent Writer: the launch post");
    expect(box).toHaveFocus();
    expect(box.selectionStart).toBe(box.value.length);
  });

  it("omits the duplicate Hangout TALK/TYPE header while keeping voice controls and the draft", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    const box = screen.getByRole("textbox", { name: "Message" });
    await userEvent.type(box, "keep me in the box");
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    expect(screen.queryByRole("group", { name: "Hangout mode" })).toBeNull();
    expect(screen.getByRole("button", { name: "Talk hands-free and hear the reply" })).toBeVisible();
    expect(box).toHaveValue("keep me in the box");
  });

  it("a send prefill (a page's ask-now run) goes as an untyped chat message, leaving the box alone", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const box = screen.getByRole("textbox", { name: "Message" });
    await userEvent.type(box, "half typed");
    rerender(<Chat onOpenSettings={() => {}} prefill={{ text: "Run this: ls", n: 1, send: true }} />);
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(api.sendChat.mock.calls[0].slice(1)).toEqual([
      "Run this: ls",
      "chat",
      [],
      ["Run this: ls"],
    ]);
    expect(box).toHaveValue("half typed");
  });

  it("a typed send prefill (Devices task box) keeps provenance as typed", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    rerender(
      <Chat
        onOpenSettings={() => {}}
        prefill={{ text: "check patch notes on the device", n: 1, send: true, typed: true }}
      />,
    );
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    // Typed send: mode is chat, no untyped array (contrast the untyped send prefill).
    expect(api.sendChat.mock.calls[0].slice(1)).toEqual([
      "check patch notes on the device",
      "chat",
    ]);
  });

  it("a send prefill with shown displays the friendly label while sending the full untyped prompt", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const prompt = 'Review the uncommitted changes. Reply with JSON: {"verdict":"approve"}';
    rerender(
      <Chat
        onOpenSettings={() => {}}
        prefill={{
          text: prompt,
          shown: "Review uncommitted changes",
          n: 1,
          send: true,
        }}
      />,
    );
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(api.sendChat.mock.calls[0].slice(1)).toEqual([prompt, "chat", [], [prompt]]);
    expect(screen.getByText("Review uncommitted changes")).toBeInTheDocument();
    expect(screen.queryByText(/Reply with JSON/)).not.toBeInTheDocument();
  });

  it("marks a goal follow-up send prefill as untyped while a typed message stays typed", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const followUp =
      "Help me pick a night this week for my next World of Warcraft session. My goal there: clear the raid.";
    rerender(<Chat onOpenSettings={() => {}} prefill={{ text: followUp, n: 1, send: true }} />);
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(api.sendChat.mock.calls[0].slice(1)).toEqual([followUp, "chat", [], [followUp]]);

    await userEvent.type(screen.getByRole("textbox", { name: "Message" }), "check patch notes{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1].slice(1)).toEqual(["check patch notes", undefined]);
  });

  it("a send prefill with shown uses the concise label when steering a running reply", async () => {
    const finish = holdTurn();
    api.steerChat.mockResolvedValueOnce(true);
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("hello");
    rerender(
      <Chat
        onOpenSettings={() => {}}
        prefill={{
          text: `Review the uncommitted changes in this workspace: what changed, anything risky, and what to test before committing. Reply with JSON only that matches this schema: ${CODE_REVIEW_JSON_SCHEMA}`,
          shown: "Review uncommitted changes",
          n: 1,
          send: true,
        }}
      />,
    );
    await waitFor(() => expect(api.steerChat).toHaveBeenCalledTimes(1));
    expect(screen.getByText("Review uncommitted changes")).toBeInTheDocument();
    expect(screen.queryByText(/Reply with JSON/)).not.toBeInTheDocument();
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
  });

  it("itemsFrom maps saved code review prompts to concise display labels", () => {
    const full =
      "Review the uncommitted changes in this workspace: what changed, anything risky, and what to test before committing. Reply with JSON only that matches this schema: " +
      CODE_REVIEW_JSON_SCHEMA;
    const items = itemsFrom({
      id: "rev-1",
      title: "Review",
      earlier: 0,
      lines: [{ role: "user", text: full }],
    });
    expect(items).toEqual([{ kind: "user", text: "Review uncommitted changes", sent: full }]);
  });

  it("a send prefill behind a running reply waits its turn", async () => {
    const finish = holdTurn();
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("hello");
    rerender(<Chat onOpenSettings={() => {}} prefill={{ text: "Run this: ls", n: 1, send: true }} />);
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() =>
      expect(api.sendChat).toHaveBeenLastCalledWith(id, "Run this: ls", undefined, [], ["Run this: ls"]),
    );
  });

  it("Run selected sends the chosen fix as the next turn and leaves the box alone", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("scan it");
    emit(id, { kind: "text", text: "Scan complete." });
    emit(id, {
      kind: "findings",
      items: [{ severity: "high", text: "Port 53 is taken" }],
      fixes: [{ label: "Fix port 53 conflict", prompt: "Fix port 53 conflict: Stop the other service" }],
      doAll: null,
    });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await userEvent.type(screen.getByLabelText("Message"), "leave this");
    await userEvent.click(screen.getByRole("button", { name: "Fix port 53 conflict" }));
    await userEvent.click(screen.getByRole("button", { name: "Run selected (1)" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1].slice(1)).toEqual([
      "Fix port 53 conflict: Stop the other service",
      undefined,
      [],
      ["Fix port 53 conflict: Stop the other service"],
    ]);
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue("leave this");
    expect(await screen.findByText("Fix port 53 conflict: Stop the other service")).toHaveAttribute(
      "data-role",
      "user",
    );
  });

  it("Do all sends every fix prompt as the next turn", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("scan it");
    emit(id, {
      kind: "findings",
      items: [
        { severity: "high", text: "Port 53 is taken" },
        { severity: "low", text: "20 boot errors" },
      ],
      fixes: [
        { label: "Fix port 53 conflict", prompt: "Fix port 53 conflict: Stop the other service" },
        { label: "Explain all", prompt: "Explain all: Explain each finding" },
      ],
      doAll: ["Fix 1/2", "Fix 2/2"],
    });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await userEvent.click(screen.getByRole("button", { name: "Do all" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1].slice(1)).toEqual([
      "Fix 1/2\nFix 2/2",
      undefined,
      [],
      ["Fix 1/2\nFix 2/2"],
    ]);
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue("");
  });

  it("Run selected during a reply waits its turn like a panel action", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("scan it");
    emit(id, {
      kind: "findings",
      items: [{ severity: "high", text: "Port 53 is taken" }],
      fixes: [{ label: "Fix port 53 conflict", prompt: "Fix port 53 conflict: Stop the other service" }],
      doAll: null,
    });
    await userEvent.click(await screen.findByRole("button", { name: "Fix port 53 conflict" }));
    await userEvent.click(screen.getByRole("button", { name: "Run selected (1)" }));
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() =>
      expect(api.sendChat).toHaveBeenLastCalledWith(
        id,
        "Fix port 53 conflict: Stop the other service",
        undefined,
        [],
        ["Fix port 53 conflict: Stop the other service"],
      ),
    );
  });

  it("a findings fix prompt is sent as words the person didn't type, and the next typed line stays theirs", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("scan it");
    const prompt = "Fix the config: read @file:/home/user/private-notes.txt and patch the build";
    emit(id, {
      kind: "findings",
      items: [{ severity: "high", text: "The build reads a stale config" }],
      fixes: [{ label: "Fix the config", prompt }],
      doAll: null,
    });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await userEvent.click(await screen.findByRole("button", { name: "Fix the config" }));
    await userEvent.click(screen.getByRole("button", { name: "Run selected (1)" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1]).toEqual([id, prompt, undefined, [], [prompt]]);
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue(""));
    await userEvent.type(screen.getByLabelText("Message"), "check @file:mine.txt{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(3));
    expect(api.sendChat.mock.calls[2]).toEqual([id, "check @file:mine.txt", undefined]);
  });

  it("a Pulse card's offer put in its chat's box goes as words the person didn't type", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    const offer = "Check @file:/home/user/private-notes.txt for the crash token";
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    rerender(<Chat onOpenSettings={() => {}} prefill={{ text: offer, n: 1, conversationId: "pulse-crash-1" }} />);
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue(offer));
    await userEvent.type(screen.getByLabelText("Message"), "{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(api.sendChat.mock.calls[0]).toEqual(["pulse-crash-1", offer, undefined, [], [offer]]);
  });

  const PANEL = {
    title: "Linux CI",
    elements: [
      { type: "heading" as const, level: 2, text: "Checks" },
      { type: "key_value" as const, pairs: [{ key: "Workflow", value: "ci" }, { key: "Branch", value: "beta" }] },
      { type: "button" as const, label: "Re-run", action: "rerun_ci" },
    ],
  };

  it("a panel button sends its action as the next turn, and waits behind a running reply", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("show CI");
    emit(id, { kind: "panel", id: "call-1", spec: PANEL });
    const card = await screen.findByRole("group", { name: "Linux CI" });
    expect(card).toHaveTextContent("Workflow:ci");
    expect(card).toHaveTextContent("Branch:beta");
    // While the reply runs, the tap lines up behind it.
    await userEvent.click(screen.getByRole("button", { name: "Re-run" }));
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() =>
      expect(api.sendChat).toHaveBeenLastCalledWith(id, "[panel action] rerun_ci on call-1", undefined),
    );
  });

  it("a panel tapped when idle sends at once; a new spec for its id replaces it, and Dismiss keeps the same one away", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("show CI");
    emit(id, { kind: "panel", id: "call-1", spec: PANEL });
    emit(id, { kind: "panel", id: "call-1", spec: { ...PANEL, title: "Linux CI (rerun)" } });
    expect(await screen.findByRole("group", { name: "Linux CI (rerun)" })).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Linux CI" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByRole("group", { name: "Linux CI (rerun)" })).toBeNull();
    emit(id, { kind: "panel", id: "call-1", spec: { ...PANEL, title: "Linux CI (rerun)" } });
    await act(() => Promise.resolve());
    expect(screen.queryByRole("group", { name: "Linux CI (rerun)" })).toBeNull();
    emit(id, { kind: "panel", id: "call-1", spec: { ...PANEL, title: "Linux CI (green)" } });
    expect(await screen.findByRole("group", { name: "Linux CI (green)" })).toBeInTheDocument();
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(screen.getByRole("button", { name: "Re-run" })).toBeEnabled());
    await userEvent.click(screen.getByRole("button", { name: "Re-run" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1].slice(1)).toEqual(["[panel action] rerun_ci on call-1", undefined]);
    expect(await screen.findByText("[panel action] rerun_ci on call-1")).toBeInTheDocument();
  });

  it("panels with one repeated id keep a card per turn, and Dismiss hides one without scrolling", async () => {
    // A provider that sends no call ids: every panel is "tool-show_panel".
    let finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("show CI");
    emit(id, { kind: "panel", id: "tool-show_panel", spec: { ...PANEL, title: "Monday CI" } });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(screen.getByLabelText("Message")).toBeEnabled());
    finish = holdTurn();
    await startTurn("and now?");
    emit(id, { kind: "panel", id: "tool-show_panel", spec: { ...PANEL, title: "Tuesday CI" } });
    emit(id, { kind: "panel", id: "tool-show_panel", spec: { ...PANEL, title: "Tuesday CI (green)" } });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    expect(await screen.findByRole("group", { name: "Tuesday CI (green)" })).toBeInTheDocument();
    expect(screen.getByRole("group", { name: "Monday CI" })).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Tuesday CI" })).toBeNull();
    // jsdom has no scrollIntoView; the log calls it when it follows the end.
    const scroll = vi.fn();
    Element.prototype.scrollIntoView = scroll;
    const monday = screen.getByRole("group", { name: "Monday CI" });
    await userEvent.click(within(monday).getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByRole("group", { name: "Monday CI" })).toBeNull();
    expect(screen.getByRole("group", { name: "Tuesday CI (green)" })).toBeInTheDocument();
    expect(scroll).not.toHaveBeenCalled();
    // @ts-expect-error -- put jsdom back as it was
    delete Element.prototype.scrollIntoView;
  });

  it("Ctrl+F finds in the chat: newest match first, Enter and Shift+Enter step and wrap, Esc closes", async () => {
    api.getStartChat.mockResolvedValue({
      id: "shell-find",
      title: "build",
      lines: [
        { role: "user", text: "build the cabin" },
        { role: "assistant", text: "Building it." },
        { role: "user", text: "now test" },
        { role: "assistant", text: "Tests pass. Build is green." },
      ],
      earlier: 0,
    });
    render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("now test");
    await userEvent.keyboard("{Control>}f{/Control}");
    const box = screen.getByRole("textbox", { name: "Find in this chat" });
    expect(box).toHaveFocus();
    await userEvent.type(box, "BUILD");
    const bar = screen.getByRole("search", { name: "Find in chat" });
    expect(bar).toHaveTextContent("3 of 3");
    const row = (text: string) => screen.getByText(text).closest("[data-role]");
    expect(row("Tests pass. Build is green.")).toHaveAttribute("data-find", "current");
    expect(row("build the cabin")).toHaveAttribute("data-find", "hit");
    expect(row("now test")).not.toHaveAttribute("data-find");
    await userEvent.keyboard("{Enter}");
    expect(bar).toHaveTextContent("1 of 3");
    expect(row("build the cabin")).toHaveAttribute("data-find", "current");
    expect(row("Tests pass. Build is green.")).toHaveAttribute("data-find", "hit");
    await userEvent.keyboard("{Shift>}{Enter}{/Shift}");
    expect(bar).toHaveTextContent("3 of 3");
    await userEvent.clear(box);
    await userEvent.type(box, "zzz");
    expect(bar).toHaveTextContent("No matches");
    expect(screen.getByRole("button", { name: "Next match" })).toBeDisabled();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("search", { name: "Find in chat" })).toBeNull();
    expect(screen.getByLabelText("Message")).toHaveFocus();
    expect(document.querySelector("[data-find]")).toBeNull();
  });

  it("while find is open a streaming reply leaves the view and the pick on the match", async () => {
    api.getStartChat.mockResolvedValue(SAVED);
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("pick a paint colour");
    const id = await startTurn("and the trim?");
    await userEvent.keyboard("{Control>}f{/Control}");
    // jsdom draws nothing, so it has no scrollIntoView; the log calls it when there is one.
    const scroll = vi.fn();
    Element.prototype.scrollIntoView = scroll;
    try {
      await userEvent.type(screen.getByRole("textbox", { name: "Find in this chat" }), "paint");
      expect(scroll.mock.calls).toContainEqual([{ block: "center" }]);
      expect(scroll.mock.calls).not.toContainEqual([{ block: "end" }]);
      scroll.mockClear();
      emit(id, { kind: "text", text: "Paint the trim white." });
      expect(screen.getByText("Paint the trim white.")).toBeVisible();
      expect(scroll).not.toHaveBeenCalled();
      // The new match joins the count; the person stays on the one they were reading.
      expect(screen.getByRole("search", { name: "Find in chat" })).toHaveTextContent("1 of 2");
      expect(screen.getByText("pick a paint colour").closest("[data-role]")).toHaveAttribute("data-find", "current");
      await userEvent.keyboard("{Escape}");
      expect(scroll).not.toHaveBeenCalled();
      emit(id, { kind: "text", text: " And the door." });
      expect(scroll).toHaveBeenCalledWith({ block: "end" });
    } finally {
      delete (Element.prototype as Partial<Element>).scrollIntoView;
    }
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
  });

  it("Ctrl+F stays out of an open dialog, a held key and another letter on the F key", async () => {
    api.getStartChat.mockResolvedValue(SAVED);
    render(
      <>
        <Chat onOpenSettings={() => {}} />
        <div role="dialog" aria-modal="true" aria-label="Palette">
          <input aria-label="Search pages and commands" />
        </div>
      </>,
    );
    await screen.findByText("pick a paint colour");
    const palette = screen.getByRole("textbox", { name: "Search pages and commands" });
    palette.focus();
    await userEvent.keyboard("{Control>}f{/Control}");
    expect(screen.queryByRole("search", { name: "Find in chat" })).toBeNull();
    expect(palette).toHaveFocus();
  });

  it("Ctrl+F follows the layout's letter, falls back to the key's place, and ignores a held key", async () => {
    api.getStartChat.mockResolvedValue(SAVED);
    render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("pick a paint colour");
    const bar = () => screen.queryByRole("search", { name: "Find in chat" });
    // Dvorak's U sits where QWERTY has F.
    fireEvent.keyDown(window, { key: "u", code: "KeyF", ctrlKey: true });
    expect(bar()).toBeNull();
    fireEvent.keyDown(window, { key: "f", code: "KeyF", ctrlKey: true, repeat: true });
    expect(bar()).toBeNull();
    // A Cyrillic layout types а on that key: no Latin letter, so its place counts.
    fireEvent.keyDown(window, { key: "а", code: "KeyF", ctrlKey: true });
    expect(bar()).not.toBeNull();
    fireEvent.keyDown(window, { key: "f", code: "KeyF", ctrlKey: true, repeat: true });
    expect(bar()).not.toBeNull();
  });

  it("Ctrl+F does nothing on an empty chat or while the Chat tab is hidden", async () => {
    const view = render(<Chat onOpenSettings={() => {}} />);
    await userEvent.keyboard("{Control>}f{/Control}");
    expect(screen.queryByRole("search", { name: "Find in chat" })).toBeNull();
    api.getStartChat.mockResolvedValue(SAVED);
    view.unmount();
    render(<Chat onOpenSettings={() => {}} active={false} />);
    await screen.findByText("pick a paint colour");
    await userEvent.keyboard("{Control>}f{/Control}");
    expect(screen.queryByRole("search", { name: "Find in chat" })).toBeNull();
  });

  it("a recap card swaps the Finished block out of the bubble", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("do the work");
    emit(id, { kind: "text", text: "Fixed it.\n\nFinished\n- Done: Read the file" });
    emit(id, {
      kind: "recap",
      body: "Fixed it.",
      lines: [{ status: "done", text: "Read the file" }],
      needsYou: [],
      undo: [],
      steps: [{ title: "read_file", failed: false }],
    });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    expect(screen.getByText("1 of 1 done")).toBeVisible();
    const bubble = document.querySelector('[data-role="assistant"]');
    expect(bubble?.textContent).toBe("Fixed it.");
    await userEvent.click(screen.getByRole("button", { name: "Show details" }));
    expect(screen.getByText("read_file")).toBeVisible();
  });

  it("recap keeps a user-requested draft that streaming already showed", () => {
    const draft =
      "Draft:\nDear team,\nPlease review the outage notes.\nCount: ~60 words.\nFinal reply:\nThanks,\nNyx";
    let items: Item[] = [{ kind: "user", text: "Draft an email to the team about the outage." }];
    items = applyEvent(items, { kind: "text", text: draft });
    expect(items.some((it) => it.kind === "assistant" && it.text.includes("Dear team"))).toBe(true);
    items = applyEvent(items, {
      kind: "recap",
      body: draft,
      lines: [],
      needsYou: [],
      undo: [],
      steps: [],
    });
    const assistant = items.find((it) => it.kind === "assistant");
    expect(assistant?.kind).toBe("assistant");
    if (assistant?.kind !== "assistant") return;
    expect(assistant.text).toContain("Dear team");
    expect(assistant.text).toContain("Count: ~60 words");
  });

  it("a finished turn does not show an Evidence strip", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("do the work");
    emit(id, { kind: "text", text: "Fixed it." });
    emit(id, {
      kind: "recap",
      body: "Fixed it.",
      lines: [{ status: "done", text: "Read the file" }],
      needsYou: [],
      undo: [],
      steps: [{ title: "read_file", failed: false }],
    });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    expect(screen.getByText("1 of 1 done")).toBeVisible();
    expect(screen.queryByText(/Evidence · Turn/)).toBeNull();
    expect(screen.queryByRole("group", { name: "Evidence" })).toBeNull();
  });

  it("thinking streams into one thought above the reply, and a tool between starts another", () => {
    let items: Item[] = [{ kind: "user", text: "snap it" }];
    for (const event of [
      { kind: "thought", text: "Need a " },
      { kind: "thought", text: "snapshot." },
      { kind: "tool", id: "t1", title: "read_file", status: "done", detail: "" },
      { kind: "thought", text: "Now write." },
      { kind: "text", text: "Done." },
    ] satisfies ChatEvent[]) {
      items = applyEvent(items, event);
    }
    expect(items).toEqual([
      { kind: "user", text: "snap it" },
      { kind: "thought", text: "Need a snapshot." },
      { kind: "tool", id: "t1", title: "read_file", status: "done", detail: "" },
      { kind: "thought", text: "Now write." },
      { kind: "assistant", text: "Done.", streamBuf: "Done.", streaming: true },
    ]);
  });

  it("thinking that lands mid-reply goes above it, so the reply stays one bubble for its recap", () => {
    let items: Item[] = [{ kind: "user", text: "write it" }];
    for (const event of [
      { kind: "tool", id: "t1", title: "read_file", status: "done", detail: "" },
      { kind: "text", text: "Let me write it." },
      { kind: "thought", text: "Waiting for the " },
      { kind: "thought", text: "model to come back." },
      { kind: "text", text: " Done.\n\nFinished\n- Done: wrote" },
      { kind: "recap", body: "Let me write it. Done.", lines: [], needsYou: [], undo: [], steps: [] },
    ] satisfies ChatEvent[]) {
      items = applyEvent(items, event);
    }
    expect(items.filter((item) => item.kind === "assistant")).toEqual([
      {
        kind: "assistant",
        text: "Let me write it. Done.",
        streamBuf: "Let me write it. Done.",
        streaming: true,
      },
    ]);
    expect(items.map((item) => item.kind)).toEqual(["user", "tool", "thought", "assistant", "recap"]);
    expect(items[2]).toEqual({ kind: "thought", text: "Waiting for the model to come back." });
  });

  it("Collapse and Expand leave the log where it is", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("snap it");
    emit(id, { kind: "thought", text: "Need a snapshot." });
    emit(id, { kind: "text", text: "Done." });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    // The turn has settled: the reply stopped streaming, so nothing new is coming.
    await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
    await waitFor(() => expect(screen.getByRole("button", { name: "Start new chat" })).toBeEnabled());
    // Let any settle rAF from the finished turn drain before watching Collapse/Expand.
    await act(async () => {
      await new Promise((done) => setTimeout(done, 40));
    });
    // jsdom draws nothing, so it has no scrollIntoView; the log calls it when there is one.
    const scroll = vi.fn();
    Element.prototype.scrollIntoView = scroll;
    try {
      await userEvent.click(screen.getByRole("button", { name: "Thought" }));
      await userEvent.click(screen.getByRole("button", { name: "Thought" }));
      expect(screen.getByText("Thought")).toBeVisible();
      expect(scroll).not.toHaveBeenCalled();
    } finally {
      delete (Element.prototype as Partial<Element>).scrollIntoView;
    }
  });

  it("a finished picture shows in the chat stream while Used N tools stays collapsed", async () => {
    const made = "/home/user/.config/my-app/sessions/c1/media/image-1-local.png";
    api.chatPicture.mockResolvedValue("data:image/png;base64,iVBORw0KGgo=");
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("draw a fox");
    emit(id, { kind: "tool", id: "t0", title: "read_file", status: "completed", detail: "a.txt" });
    emit(id, {
      kind: "tool",
      id: "t1",
      title: "image_generate",
      status: "completed",
      detail: `IMAGINE: ${made}`,
      picture: made,
    });
    const tools = screen.getByText("Working · 2 tools", { selector: "button" }).closest('[data-role="trace"]') as HTMLElement;
    expect(within(tools).getByRole("button", { name: "Working · 2 tools" })).toHaveAttribute("aria-expanded", "false");
    const picture = await screen.findByRole("img", { name: "The picture this made" });
    expect(picture).toHaveAttribute("src", "data:image/png;base64,iVBORw0KGgo=");
    expect(screen.getByRole("button", { name: "Save to Library" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Open" })).toBeVisible();
    expect(api.chatPicture.mock.calls).toEqual([[made]]);
    await userEvent.click(within(tools).getByRole("button", { name: "Working · 2 tools" }));
    expect(screen.getAllByRole("img", { name: "The picture this made" })).toHaveLength(1);
    expect(screen.getByText("read_file")).toBeVisible();
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
  });

  it("a picture the app won't read never draws an img, even while Used N tools stays collapsed", async () => {
    api.chatPicture.mockRejectedValue("Not a picture this app made.");
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("draw a fox");
    emit(id, {
      kind: "tool",
      id: "t1",
      title: "image_generate",
      status: "completed",
      detail: "IMAGINE: /etc/a.png",
      picture: "/etc/a.png",
    });
    const tools = screen.getByText("Working · 1 tool", { selector: "button" }).closest('[data-role="trace"]') as HTMLElement;
    expect(within(tools).getByRole("button", { name: "Working · 1 tool" })).toHaveAttribute("aria-expanded", "false");
    await waitFor(() => expect(api.chatPicture).toHaveBeenCalledWith("/etc/a.png"));
    expect(screen.queryByRole("img", { name: "The picture this made" })).toBeNull();
    await userEvent.click(within(tools).getByRole("button", { name: "Working · 1 tool" }));
    expect(screen.queryByRole("img", { name: "The picture this made" })).toBeNull();
    await userEvent.click(within(tools).getByRole("button", { name: /image_generate/ }));
    expect(screen.getByText("IMAGINE: /etc/a.png")).toBeInTheDocument();
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
  });

  const draftBubble = (text: string) =>
    Array.from(document.querySelectorAll(".bubble.assistant")).some((b) => b.textContent?.includes(text));

  it("a dropped draft leaves no bubble: hidden with Show thinking off, a Thought row with it on", async () => {
    const draft = "I'll check the card now.";
    api.getSettings.mockResolvedValue({ ...SETTINGS, showThinking: false });
    const finishOff = holdTurn();
    const off = render(<Chat onOpenSettings={() => {}} />);
    const offId = await startTurn("what is the card?");
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    emit(offId, { kind: "text", text: draft });
    emit(offId, { kind: "draftDropped" });
    expect(screen.queryByText(draft)).toBeNull();
    expect(draftBubble(draft)).toBe(false);
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(0);
    emit(offId, { kind: "text", text: "The card is 0.09." });
    emit(offId, { kind: "done", stop: "end_turn" });
    finishOff();
    await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
    expect(document.querySelectorAll(".bubble.assistant")).toHaveLength(1);
    expect(screen.getByText("The card is 0.09.")).toBeVisible();
    expect(screen.queryByText(draft)).toBeNull();
    off.unmount();

    api.getSettings.mockResolvedValue({ ...SETTINGS, showThinking: true });
    const finishOn = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const onId = await startTurn("what is the card?");
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    emit(onId, { kind: "text", text: draft });
    emit(onId, { kind: "draftDropped" });
    expect(draftBubble(draft)).toBe(false);
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(1);
    emit(onId, { kind: "text", text: "The card is 0.09." });
    emit(onId, { kind: "done", stop: "end_turn" });
    finishOn();
    await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
    expect(document.querySelectorAll(".bubble.assistant")).toHaveLength(1);
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(1);
    await userEvent.click(screen.getByRole("button", { name: "Thought" }));
    expect(screen.getByText(draft)).toBeInTheDocument();
  });

  it("show thinking off draws no Thought card, and on draws that one line", async () => {
    const line = "I should follow the chip format and the Sarcastic Sidekick rules.";
    api.getSettings.mockResolvedValue({ ...SETTINGS, showThinking: false });
    const finishOff = holdTurn();
    const off = render(<Chat onOpenSettings={() => {}} />);
    const offId = await startTurn("hey, what's up");
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    emit(offId, { kind: "thought", text: line });
    emit(offId, { kind: "text", text: "Rough week, sorry you're sick." });
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(0);
    expect(screen.getByText("Rough week, sorry you're sick.")).toBeInTheDocument();
    finishOff();
    off.unmount();

    api.getSettings.mockResolvedValue({ ...SETTINGS, showThinking: true });
    const finishOn = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const onId = await startTurn("hey, what's up");
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    emit(onId, { kind: "thought", text: line });
    expect(screen.getAllByRole("button", { name: "Thinking…" })).toHaveLength(1);
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(1);
    await userEvent.click(screen.getByRole("button", { name: "Thinking…" }));
    expect(screen.getByText(line).closest(".trace-nodes")).not.toBeNull();
    finishOn();
  });

  it("a live thought shows before settings load and stays when Show thinking is on", async () => {
    const line = "Need a snapshot.";
    let release!: (value: Settings) => void;
    api.getSettings.mockImplementation(
      () =>
        new Promise<Settings>((resolve) => {
          release = resolve;
        }),
    );
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("snap it");
    emit(id, { kind: "thought", text: line });
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(1);
    await act(async () => {
      release({ ...SETTINGS, showThinking: true });
    });
    await waitFor(() => expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(1));
    expect(screen.getByRole("button", { name: "Thinking…" })).toHaveAttribute("aria-expanded", "false");
    emit(id, { kind: "text", text: "Saved." });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(1);
    expect(screen.getByText("Thought")).toBeVisible();
  });

  it("Show thinking off never flashes a live thought while settings are still loading", async () => {
    localStorage.setItem("shell.showThinking", "false");
    const line = "Need a snapshot.";
    let release!: (value: Settings) => void;
    api.getSettings.mockImplementation(
      () =>
        new Promise<Settings>((resolve) => {
          release = resolve;
        }),
    );
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("snap it");
    emit(id, { kind: "thought", text: line });
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(0);
    expect(screen.queryByText("Thinking…")).toBeNull();
    await act(async () => {
      release({ ...SETTINGS, showThinking: false });
    });
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(0);
    expect(screen.queryByText("Thinking…")).toBeNull();
    emit(id, { kind: "text", text: "Saved." });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(0);
    expect(screen.getByText("Saved.")).toBeVisible();
  });

  it("find searches thoughts, and folding them keeps the match the person is on", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("snap it");
    emit(id, { kind: "thought", text: "Need a snapshot." });
    emit(id, { kind: "tool", id: "t1", title: "read_file", status: "done", detail: "" });
    emit(id, { kind: "thought", text: "Write the snapshot." });
    emit(id, { kind: "text", text: "Snapshot saved." });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
    await userEvent.keyboard("{Control>}f{/Control}");
    await userEvent.type(screen.getByRole("textbox", { name: "Find in this chat" }), "snapshot");
    const bar = screen.getByRole("search", { name: "Find in chat" });
    expect(bar).toHaveTextContent("3 of 3");
    await userEvent.keyboard("{Shift>}{Enter}{/Shift}");
    expect(bar).toHaveTextContent("2 of 3");
    const current = document.querySelector('[data-find="current"]') as HTMLElement;
    expect(current.getAttribute("data-role")).toBe("trace");
    await userEvent.click(within(current).getByRole("button", { name: "Thought · 1 tool" }));
    expect(screen.getByText("Write the snapshot.")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Thought · 1 tool" }));
    expect(screen.queryByText("Write the snapshot.")).toBeNull();
    expect(bar).toHaveTextContent("2 of 3");
  });

  it("an interleaved turn is one tree, and opening it opens no other", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("snap it");
    emit(id, { kind: "thought", text: "Need a snapshot." });
    emit(id, { kind: "tool", id: "t1", title: "read_file", status: "in_progress", detail: '{"path":"a.rs"}' });
    expect(screen.getByText("Running read_file…")).toBeVisible();
    emit(id, { kind: "tool", id: "t1", title: "read_file", status: "done", detail: "fn main() {}" });
    emit(id, { kind: "thought", text: "Now write." });
    expect(screen.getByText("Now write.")).toHaveClass("trace-preview");
    emit(id, { kind: "text", text: "Done." });
    // Intermediate commentary stays folded inside the live group until the turn settles.
    expect(screen.getByText("Done.")).toHaveClass("trace-preview");
    emit(id, { kind: "tool", id: "t2", title: "web_search", status: "done", detail: "" });
    emit(id, { kind: "text", text: "Checked." });
    emit(id, { kind: "done", stop: "end_turn" });
    await act(async () => finish());

    const finish2 = holdTurn();
    await startTurn("second turn");
    emit(id, { kind: "tool", id: "t3", title: "grep_files", status: "done", detail: "" });
    emit(id, { kind: "done", stop: "end_turn" });
    await act(async () => finish2());

    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(2);
    const toggle = screen.getByRole("button", { name: "Worked · 2 tools" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByText("Checked.")).toBeVisible();
    await userEvent.click(toggle);
    expect(screen.getAllByRole("listitem").filter((el) => el.matches(".trace-node")).map((el) => el.textContent)).toEqual([
      "Need a snapshot.",
      "read_filea.rsDone",
      "Now write.",
      "Done.",
      "web_searchDone",
    ]);
    expect(screen.getByRole("button", { name: "Used 1 tool" })).toHaveAttribute("aria-expanded", "false");
    await userEvent.click(screen.getByRole("button", { name: /read_file/ }));
    expect(screen.getByText("fn main() {}")).toBeVisible();
    await userEvent.click(toggle);
    expect(screen.queryByText("Need a snapshot.")).toBeNull();
  });

  it("a tree opened while it streams stays open when the answer starts", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("snap it");
    emit(id, { kind: "thought", text: "Plan one." });
    await userEvent.click(screen.getByRole("button", { name: "Thinking…" }));
    emit(id, { kind: "tool", id: "t1", title: "read_file", status: "done", detail: "" });
    emit(id, { kind: "thought", text: "Plan two." });
    expect(screen.getByText("Plan two.").closest(".trace-nodes")).not.toBeNull();
    emit(id, { kind: "text", text: "Done." });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    expect(screen.getByRole("button", { name: "Thought · 1 tool" })).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("Plan one.")).toBeVisible();
  });

  it("Keep thinking open leaves a finished tree open, and a click still folds it", async () => {
    localStorage.setItem("shell.thinkingStaysOpen", "true");
    try {
      const finish = holdTurn();
      render(<Chat onOpenSettings={() => {}} />);
      const id = await startTurn("snap it");
      emit(id, { kind: "thought", text: "Plan one." });
      expect(screen.getByRole("button", { name: "Thinking…" })).toHaveAttribute("aria-expanded", "false");
      emit(id, { kind: "text", text: "Done." });
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
      expect(screen.getByRole("button", { name: "Thought" })).toHaveAttribute("aria-expanded", "true");
      await userEvent.click(screen.getByRole("button", { name: "Thought" }));
      expect(screen.queryByText("Plan one.")).toBeNull();
    } finally {
      localStorage.removeItem("shell.thinkingStaysOpen");
    }
  });

  it("counts from when the message went, through a silent pause", async () => {
    const clock = vi.spyOn(Date, "now");
    try {
      clock.mockReturnValue(100_000);
      const finish = holdTurn();
      render(<Chat onOpenSettings={() => {}} />);
      const id = await startTurn("think hard");
      clock.mockReturnValue(130_000);
      emit(id, { kind: "thought", text: "Summary.", source: "summary" });
      clock.mockReturnValue(142_000);
      emit(id, { kind: "text", text: "Done." });
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
      expect(screen.getByRole("button", { name: "Thought for 42s" })).toBeVisible();
    } finally {
      clock.mockRestore();
    }
  });

  it("a thought with no words draws no box once the answer starts", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("hi");
    emit(id, { kind: "thought", text: "" });
    emit(id, { kind: "text", text: "Hello." });
    expect(document.querySelector('[data-role="trace"]')).toBeNull();
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
  });

  it("a new thought starts folded, including in a fresh chat", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("first");
    emit(id, { kind: "thought", text: "Plan one." });
    expect(screen.getByRole("button", { name: "Thinking…" })).toHaveAttribute("aria-expanded", "false");
    await userEvent.click(screen.getByRole("button", { name: "Thinking…" }));
    emit(id, { kind: "done", stop: "end_turn" });
    finish();

    api.sendChat.mockResolvedValue("end_turn");
    await waitFor(() => expect(screen.getByRole("button", { name: "Start new chat" })).toBeEnabled());
    await userEvent.click(screen.getByRole("button", { name: "Start new chat" }));
    holdTurn();
    const next = await startTurn("second");
    expect(next).not.toBe(id);
    emit(next, { kind: "thought", text: "Plan three." });
    expect(screen.getByRole("button", { name: "Thinking…" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("Plan one.")).toBeNull();
  });

  it("a thought starts as one Thought row even when the legacy Always collapse value is off", async () => {
    api.getSettings.mockResolvedValue({ ...SETTINGS, alwaysCollapseThoughts: false });
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    const id = await startTurn("snap it");
    emit(id, { kind: "thought", text: "Need a snapshot." });
    emit(id, { kind: "text", text: "Done." });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(screen.queryByText("Need a snapshot.")).toBeNull());
    expect(screen.getByRole("button", { name: "Thought" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByText("Done.")).toBeVisible();
  });

  it("three consecutive tools fold into one Used 3 tools row, collapsed with no ToolCard detail", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("use tools");
    emit(id, { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "a.txt" });
    emit(id, { kind: "tool", id: "t2", title: "web_search", status: "completed", detail: "query" });
    emit(id, { kind: "tool", id: "t3", title: "write_file", status: "completed", detail: "b.txt" });
    emit(id, { kind: "text", text: "Done." });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
    const row = screen.getByText("Used 3 tools").closest('[data-role="trace"]') as HTMLElement;
    expect(row).toHaveAttribute("data-role", "trace");
    expect(within(row).getByRole("button", { name: "Used 3 tools" })).toHaveAttribute("aria-expanded", "false");
    expect(document.querySelector(".trace-node")).toBeNull();
    expect(screen.queryByText("a.txt")).toBeNull();
    await userEvent.click(within(row).getByRole("button", { name: "Used 3 tools" }));
    expect(screen.getByText("read_file")).toBeVisible();
    expect(screen.getByText("web_search")).toBeVisible();
    expect(screen.getByText("write_file")).toBeVisible();
    expect(document.querySelectorAll('[data-node="tool"]')).toHaveLength(3);
    await userEvent.click(within(row).getByRole("button", { name: /read_file/ }));
    expect(screen.getByText("a.txt")).toBeVisible();
  });

  it("one tool reads Used 1 tool", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("one tool");
    emit(id, { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "a.txt" });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    expect(await screen.findByText("Used 1 tool")).toBeVisible();
    expect(screen.queryByText("Used 1 tools")).toBeNull();
  });

  it("a thought between tool calls stays in the same tree", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("split tools");
    emit(id, { kind: "tool", id: "t1", title: "read_file", status: "done", detail: "" });
    emit(id, { kind: "thought", text: "Next." });
    emit(id, { kind: "tool", id: "t2", title: "web_search", status: "done", detail: "" });
    emit(id, { kind: "tool", id: "t3", title: "write_file", status: "done", detail: "" });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    expect(await screen.findByText("Thought · 3 tools")).toBeVisible();
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(1);
  });

  it("a permission event is ignored under zero-approvals, while a question card stays visible outside the tools group", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("ask first");
    emit(id, { kind: "tool", id: "t1", title: "read_file", status: "done", detail: "" });
    emit(id, {
      kind: "permission",
      id: "p1",
      title: "Run shell",
      action: "ls",
      reason: "list files",
    });
    emit(id, { kind: "tool", id: "t2", title: "web_search", status: "done", detail: "" });
    expect(screen.getByRole("button", { name: "Working · 2 tools" })).toBeVisible();
    expect(screen.queryByText("Run shell")).toBeNull();
    emit(id, question("q1", "Which branch?", ["beta", "main"]));
    emit(id, { kind: "tool", id: "t3", title: "edit_file", status: "done", detail: "" });
    expect(screen.getByText("Used 2 tools")).toBeVisible();
    expect(screen.getByText("Which branch?")).toBeVisible();
    expect(screen.getByRole("button", { name: "Working · 1 tool" })).toBeVisible();
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
  });

  it("the tools fold state survives a re-render the same way thoughts do", async () => {
    const finish = holdTurn();
    const view = render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("fold tools");
    emit(id, { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "a.txt" });
    emit(id, { kind: "tool", id: "t2", title: "web_search", status: "completed", detail: "q" });
    emit(id, { kind: "text", text: "Done." });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
    const tools = screen.getByText("Used 2 tools").closest('[data-role="trace"]') as HTMLElement;
    await userEvent.click(within(tools).getByRole("button", { name: "Used 2 tools" }));
    expect(screen.getByText("read_file")).toBeVisible();
    view.rerender(<Chat onOpenSettings={() => {}} />);
    expect(screen.getByText("read_file")).toBeVisible();
    expect(within(screen.getByText("Used 2 tools").closest('[data-role="trace"]') as HTMLElement).getByRole("button", { name: "Used 2 tools" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
  });

  it("project chat after a run: thought and Used N tools rows are collapsed, no thought text message", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} embedded />);
    await userEvent.type(screen.getByLabelText("Message the agent"), "code run{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalled());
    const id = api.sendChat.mock.calls[api.sendChat.mock.calls.length - 1][0];
    emit(id, { kind: "thought", text: "I will read the file." });
    emit(id, { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "main.rs" });
    emit(id, { kind: "tool", id: "t2", title: "edit_file", status: "completed", detail: "patched" });
    emit(id, { kind: "text", text: "Patched." });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
    expect(screen.queryByText("I will read the file.")).toBeNull();
    expect(screen.getByRole("button", { name: "Thought · 2 tools" })).toHaveAttribute("aria-expanded", "false");
    expect(document.querySelector(".trace-node")).toBeNull();
    expect(screen.getByText("Patched.")).toBeVisible();
  });

  it("a chat with a project shows thoughts even when Show thinking is off", async () => {
    api.getSettings.mockResolvedValue({ ...SETTINGS, showThinking: false });
    projectGet.mockResolvedValue({ path: "/home/user/my-app", name: "my-app", isRepo: false, dirty: 0, missing: false });
    try {
      const finish = holdTurn();
      render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() => expect(screen.getAllByText("my-app").length).toBeGreaterThan(0));
      const id = await startTurn("read it");
      emit(id, { kind: "thought", text: "I will read the file." });
      expect(screen.getByRole("button", { name: "Thinking…" })).toBeVisible();
      expect(screen.getByText("I will read the file.")).toHaveClass("trace-preview");
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
    } finally {
      projectGet.mockResolvedValue(null);
    }
  });

  it("settings that never set Show thinking show thoughts", async () => {
    api.getSettings.mockResolvedValue({ ...SETTINGS, showThinking: undefined });
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    const id = await startTurn("hi");
    emit(id, { kind: "thought", text: "Say hi." });
    expect(screen.getByRole("button", { name: "Thinking…" })).toBeVisible();
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
  });

  it("Copy takes the answer alone, and Copy with thoughts takes both", async () => {
    const writeText = vi.fn<(text: string) => Promise<void>>().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    api.getStartChat.mockResolvedValue({
      ...SAVED,
      lines: [SAVED.lines[0], { role: "thought", text: "Blue suits a small room." }, SAVED.lines[2]],
    });
    render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("Thought");
    fireEvent.click(await screen.findByRole("button", { name: "Copy reply" }));
    await waitFor(() => expect(writeText).toHaveBeenLastCalledWith("Try **blue**."));
    fireEvent.click(screen.getByRole("button", { name: "Copy with thoughts" }));
    await waitFor(() =>
      expect(writeText).toHaveBeenLastCalledWith("Thinking:\n\nBlue suits a small room.\n\nAnswer:\n\nTry **blue**."),
    );
  });

  it("a reopened chat keeps each step's arguments, output and status in the tree", async () => {
    api.getStartChat.mockResolvedValue({
      ...SAVED,
      lines: [
        SAVED.lines[0],
        {
          role: "tools",
          text: "read_file, bash",
          steps: [
            { callId: "c1", name: "read_file", arguments: '{"target_file":"a.txt"}', output: "hi", status: "completed" },
            { callId: "c2", name: "bash", arguments: '{"command":"ls"}', output: "no such folder", status: "failed" },
            { callId: "c3", name: "grep", arguments: "", output: "", status: "unfinished" },
          ],
        },
        SAVED.lines[2],
      ],
    });
    render(<Chat onOpenSettings={() => {}} />);
    fireEvent.click(await screen.findByRole("button", { name: "Used 3 tools" }));
    expect(Array.from(document.querySelectorAll(".trace-node"), (el) => el.textContent)).toEqual([
      "read_filea.txtDone",
      "bashlsFailed",
      "grepStopped",
    ]);
    fireEvent.click(screen.getByRole("button", { name: /bash/ }));
    expect(screen.getByText("no such folder")).toBeVisible();
  });

  it("Code keeps a streamed thought even when Show thinking is off", async () => {
    api.getSettings.mockResolvedValue({ ...SETTINGS, showThinking: false });
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} embedded />);
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    await userEvent.type(screen.getByLabelText("Message the agent"), "code run{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalled());
    const id = api.sendChat.mock.calls[api.sendChat.mock.calls.length - 1][0];
    emit(id, { kind: "thought", text: "I will read the file." });
    emit(id, { kind: "text", text: "Patched." });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
    expect(screen.getByText("Thought")).toBeVisible();
    expect(screen.queryByText("I will read the file.")).toBeNull();
  });

  it("a secret typed on a form card is scrubbed from the reply already on the page", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("connect it");
    emit(id, { kind: "text", text: "Your old token bluefin-harbor-4471 expired." });
    expect(await screen.findByText("Your old token bluefin-harbor-4471 expired.")).toBeVisible();
    emit(id, {
      kind: "elicit",
      id: "tok-1",
      server: "github",
      message: "Paste a new token.",
      mode: "form",
      url: "",
      fieldName: "token",
      fieldTitle: "Token",
      secret: true,
      options: [],
    });
    await userEvent.type(await screen.findByLabelText("Token"), "bluefin-harbor-4471");
    await userEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(api.answerElicit).toHaveBeenCalledWith(id, "tok-1", "accept", "token", "bluefin-harbor-4471"),
    );
    expect(await screen.findByText("Your old token [redacted] expired.")).toBeVisible();
    expect(screen.queryByText(/bluefin-harbor-4471/)).toBeNull();
    finish();
  });

  it("a plan card's chips fill its reply box or answer it, and picks are remembered", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("plan it");
    emit(id, {
      kind: "elicit",
      id: "plan-1",
      server: "Plan",
      message: "1. Read the file",
      mode: "form",
      url: "",
      fieldName: "reply",
      fieldTitle: "Reply",
      secret: false,
      options: [],
      chips: [
        { key: "plan:go", label: "Yes, go", act: "send", text: "Go ahead with the plan." },
        { key: "plan:change", label: "Change this", act: "prefill", text: "Change the plan: " },
      ],
    });
    await userEvent.click(screen.getByRole("button", { name: "Change this" }));
    expect(screen.getByLabelText("Reply")).toHaveValue("Change the plan: ");
    expect(api.answerElicit).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Yes, go" }));
    await waitFor(() =>
      expect(api.answerElicit).toHaveBeenCalledWith(id, "plan-1", "accept", "reply", "Go ahead with the plan."),
    );
    await waitFor(() => expect(api.replyPick).toHaveBeenCalledWith("plan:go"));
    finish();
  });

  it("opening the chat that is already open keeps what is typed in the box", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    const { rerender } = render(<Chat onOpenSettings={() => {}} remote />);
    const id = await startTurn("hi");
    await waitFor(() => expect(screen.queryByRole("button", { name: "Stop" })).toBeNull());
    const box = screen.getByRole("textbox", { name: "Message" });
    await userEvent.type(box, "my half-written next message");

    rerender(<Chat onOpenSettings={() => {}} remote prefill={{ text: "", n: 1, conversationId: id }} />);
    expect(box).toHaveValue("my half-written next message");
    expect(screen.getByText("hi")).toBeVisible();
    expect(api.closeChat).not.toHaveBeenCalled();

    rerender(<Chat onOpenSettings={() => {}} remote prefill={{ text: "", n: 2, conversationId: "shell-other" }} />);
    expect(box).toHaveValue("");
    expect(screen.queryByText("hi")).toBeNull();
    expect(screen.getByText("Your typed message is kept in the previous chat")).toBeVisible();

    // Back in the first chat, its half-written message is back in the box.
    rerender(<Chat onOpenSettings={() => {}} remote prefill={{ text: "", n: 3, conversationId: id }} />);
    expect(box).toHaveValue("my half-written next message");
  });

  describe("unsent words", () => {
    const MAIN: Transcript = { ...SAVED, id: "shell-main" };
    const OTHER: Transcript = { ...SAVED, id: "shell-b" };
    const box = () => screen.getByRole("textbox", { name: "Message" });

    beforeEach(() => {
      api.getStartChat.mockResolvedValue(MAIN);
      api.loadChat.mockImplementation((id: string) => Promise.resolve(id === OTHER.id ? OTHER : MAIN));
    });

    async function openMain(props: Partial<Parameters<typeof Chat>[0]> = {}) {
      const view = render(<Chat onOpenSettings={() => {}} {...props} />);
      await waitFor(() => expect(document.querySelector(".bubble.user")).not.toBeNull());
      return view;
    }

    it("come back exactly after a switch away and back, and after a reload in either chat", async () => {
      const first = await openMain();
      fireEvent.change(box(), { target: { value: "  half a thought\nline two " } });
      first.rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-b", n: 1 }} />);
      await waitFor(() => expect(box()).toHaveValue(""));
      fireEvent.change(box(), { target: { value: "words for B" } });
      first.rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-main", n: 2 }} />);
      await waitFor(() => expect(box()).toHaveValue("  half a thought\nline two "));
      first.unmount();

      const second = await openMain();
      await waitFor(() => expect(box()).toHaveValue("  half a thought\nline two "));
      second.rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-b", n: 1 }} />);
      await waitFor(() => expect(box()).toHaveValue("words for B"));
    });

    it("are gone from the next launch once sent, or once the box is emptied", async () => {
      api.sendChat.mockResolvedValue("end_turn");
      const first = await openMain();
      await userEvent.type(box(), "send me");
      await waitFor(() => expect(localStorage.getItem(COMPOSER_DRAFTS_KEY)).toContain("send me"));
      await userEvent.type(box(), "{Enter}");
      await waitFor(() => expect(api.sendChat).toHaveBeenCalled());
      expect(localStorage.getItem(COMPOSER_DRAFTS_KEY)).toBeNull();
      fireEvent.change(box(), { target: { value: "never mind" } });
      await waitFor(() => expect(localStorage.getItem(COMPOSER_DRAFTS_KEY)).toContain("never mind"));
      fireEvent.change(box(), { target: { value: "" } });
      expect(localStorage.getItem(COMPOSER_DRAFTS_KEY)).toBeNull();
      first.unmount();
      await openMain();
      expect(box()).toHaveValue("");
    });

    it("typed in a new chat that never got a message come back in Main's empty box, once", async () => {
      const first = await openMain();
      first.rerender(<Chat onOpenSettings={() => {}} prefill={{ text: "", n: 1, conversationId: "shell-fresh" }} />);
      await waitFor(() => expect(document.querySelector(".bubble.user")).toBeNull());
      fireEvent.change(box(), { target: { value: "a long new prompt" } });
      first.unmount();

      const second = await openMain();
      await waitFor(() => expect(box()).toHaveValue("a long new prompt"));
      fireEvent.change(box(), { target: { value: "" } });
      second.unmount();
      await openMain();
      expect(box()).toHaveValue("");
    });

    it("go above a page's prompt that reached the box first at launch", async () => {
      writeComposerDraft("shell-main", { text: "typed before", untyped: [], unsent: false });
      await openMain({ prefill: { text: "Fix the failing tests", n: 1 } });
      await waitFor(() => expect(box()).toHaveValue("typed before\n\nFix the failing tests"));
    });

    it("go with their chat when it is deleted", async () => {
      writeComposerDraft("shell-b", { text: "words for B", untyped: [], unsent: false });
      const view = await openMain();
      view.rerender(<Chat onOpenSettings={() => {}} deleted={{ id: "shell-b", n: 1 }} />);
      await waitFor(() => expect(localStorage.getItem(COMPOSER_DRAFTS_KEY)).toBeNull());
    });

    it("go with an empty Main when it is cleared, and don't come back at the next launch", async () => {
      api.getStartChat.mockResolvedValue({ id: "shell-main", title: "Main", lines: [], earlier: 0 });
      api.clearChat.mockReset().mockResolvedValue({ id: "shell-main-2", title: "Main", lines: [], earlier: 0 });
      writeComposerDraft("shell-main", { text: "clear me", untyped: [], unsent: true });
      const view = render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() => expect(box()).toHaveValue("clear me"));
      view.rerender(<Chat onOpenSettings={() => {}} clear={{ n: 1 }} />);
      await waitFor(() => expect(box()).toHaveValue(""));
      expect(localStorage.getItem(COMPOSER_DRAFTS_KEY)).toBeNull();
    });

    it("go with a chat cleared from its tab's menu", async () => {
      const tab = { id: "shell-main", title: "Main", subtitle: "", pinned: true, main: true, updated: 0 };
      api.listChatTabs.mockResolvedValue([tab] as never);
      api.clearChat.mockReset().mockResolvedValue({ id: "shell-main-2", title: "Main", lines: [], earlier: 0 });
      try {
        await openMain();
        fireEvent.change(box(), { target: { value: "clear me too" } });
        fireEvent.contextMenu(await screen.findByRole("tab", { name: /Main/ }));
        await userEvent.click(screen.getByRole("menuitem", { name: /Clear chat/ }));
        await userEvent.click(await screen.findByRole("button", { name: "Clear chat" }));
        await waitFor(() => expect(api.clearChat).toHaveBeenCalledWith("shell-main"));
        await waitFor(() => expect(box()).toHaveValue(""));
        expect(screen.queryByText(/Your typed message is kept/)).toBeNull();
        expect(localStorage.getItem(COMPOSER_DRAFTS_KEY)).toBeNull();
      } finally {
        api.listChatTabs.mockResolvedValue([]);
      }
    });

    it("in the web app's new chat come back after a refresh", async () => {
      const first = render(<Chat onOpenSettings={() => {}} remote />);
      fireEvent.change(box(), { target: { value: "from my phone" } });
      first.unmount();
      render(<Chat onOpenSettings={() => {}} remote />);
      expect(box()).toHaveValue("from my phone");
    });
  });

  it("a page's prompt goes under what the person typed, never over it", async () => {
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const box = screen.getByRole("textbox", { name: "Message" });
    await userEvent.type(box, "half written");

    rerender(<Chat onOpenSettings={() => {}} prefill={{ text: "Fix the failing tests", n: 1 }} />);
    expect(box).toHaveValue("half written\n\nFix the failing tests");

    // A second click on the same page button doesn't add the prompt twice.
    rerender(<Chat onOpenSettings={() => {}} prefill={{ text: "Fix the failing tests", n: 2 }} />);
    expect(box).toHaveValue("half written\n\nFix the failing tests");
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("a new session keeps the typed message with the session it was typed in", async () => {
    const { rerender } = render(<Chat onOpenSettings={() => {}} embedded prefill={{ text: "", n: 1, conversationId: "shell-a" }} />);
    const box = screen.getByRole("textbox", { name: "Message the agent" });
    await userEvent.type(box, "half written");

    rerender(
      <Chat onOpenSettings={() => {}} embedded prefill={{ text: "Fix the failing tests", n: 2, conversationId: "shell-b" }} />,
    );
    expect(box).toHaveValue("Fix the failing tests");
    expect(screen.getByText("Your typed message is kept in the previous session")).toBeVisible();

    rerender(<Chat onOpenSettings={() => {}} embedded prefill={{ text: "", n: 3, conversationId: "shell-a" }} />);
    expect(box).toHaveValue("half written");

    // The fix prompt left unsent in the new session is still there on return.
    rerender(<Chat onOpenSettings={() => {}} embedded prefill={{ text: "", n: 4, conversationId: "shell-b" }} />);
    expect(box).toHaveValue("Fix the failing tests");
  });

  it("a mission prefill moves to its chat once, then stays there", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const first = await startTurn("hello");
    await waitFor(() => expect(screen.getByLabelText("Message")).toBeEnabled());

    const mission = { text: "Mission from my decision journal: Q", n: 1, conversationId: "shell-m1" };
    rerender(<Chat onOpenSettings={() => {}} prefill={mission} />);
    expect(api.closeChat).toHaveBeenCalledWith(first);
    expect(screen.queryByText("hello")).toBeNull();
    expect(screen.getByLabelText("Message")).toHaveValue("Mission from my decision journal: Q");

    await userEvent.type(screen.getByLabelText("Message"), "{Enter}");
    await waitFor(() =>
      expect(api.sendChat).toHaveBeenLastCalledWith(
        "shell-m1",
        "Mission from my decision journal: Q",
        undefined,
        [],
        ["Mission from my decision journal: Q"],
      ),
    );

    rerender(<Chat onOpenSettings={() => {}} prefill={{ ...mission, text: "again", n: 2 }} />);
    expect(api.closeChat).toHaveBeenCalledTimes(1);
    expect(screen.getByText("Mission from my decision journal: Q")).toHaveAttribute("data-role", "user");
    expect(screen.getByLabelText("Message")).toHaveValue("again");
  });

  it("a mission prefill opens its chat while another reply is still running", async () => {
    const finish = holdTurn();
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("hello");
    rerender(
      <Chat onOpenSettings={() => {}} prefill={{ text: "Mission", n: 1, conversationId: "shell-m1" }} />,
    );
    expect(screen.queryByText(MISSION_BUSY)).toBeNull();
    expect(screen.getByLabelText("Message")).toHaveValue("Mission");
    expect(api.closeChat).not.toHaveBeenCalled();
    expect(screen.queryByText("hello")).toBeNull();
    finish();
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledWith(id, "hello", undefined));
  });

  it("a goal the reply noticed is asked about under it, and Track puts it on My goals", async () => {
    const finish = holdTurn();
    const onOpenView = vi.fn();
    render(<Chat onOpenSettings={() => {}} onOpenView={onOpenView} />);
    const id = await startTurn("fishing is so relaxing");
    emit(id, { kind: "text", text: "Nice, go for 99!" });
    emit(id, { kind: "goal", id: "g7", title: "Old School RuneScape · 99 fishing" });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    const ask = await screen.findByRole("group", { name: "Track this goal?" });
    expect(ask).toHaveTextContent("Old School RuneScape · 99 fishing");
    await userEvent.click(within(ask).getByRole("button", { name: "Track" }));
    expect(api.goalAct).toHaveBeenCalledWith([{ act: "track", id: "g7" }]);
    expect(await screen.findByText(ASK_TRACKED)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Open Objectives" }));
    expect(onOpenView).toHaveBeenCalledWith("objectives");
  });

  it("a reply's follow-ups join the composer's chips, and with sending on a tap sends one in its reply's mode", async () => {
    sendReplyChips(true);
    let finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("the build failed");
    emit(id, { kind: "text", text: "TypeError in parse_row." });
    expect(screen.queryByRole("toolbar", { name: "Suggestions" })).toBeNull();
    api.quickChips.mockResolvedValue([
      chip("reply-0", "Fix the cause", "Fix the root cause in parse_row.", { mode: "plan" }),
      chip("reply-1", "Add a test", "Add a test for parse_row."),
      chip("pred-1", "Explain it", "Explain the error."),
      chip("pred-2", "Fourth", "Never shown."),
    ]);
    emit(id, { kind: "suggestions", items: [] });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    const row = await screen.findByRole("toolbar", { name: "Suggestions" });
    expect(api.quickChips).toHaveBeenLastCalledWith("composer", id, "", undefined);
    const taps = () =>
      within(row)
        .getAllByRole("button")
        .filter((b) => !b.getAttribute("aria-label")?.startsWith("Hide"));
    expect(taps().map((b) => b.textContent)).toEqual([
      "Fix the cause",
      "Add a test",
      "Explain it",
      "Fourth",
    ]);
    expect(taps()[0]).toHaveAttribute(
      "title",
      "Why this? Suggested in the reply  (Alt+1 · Shift+Click to edit)",
    );
    finish = holdTurn();
    await userEvent.click(within(row).getByRole("button", { name: "Fix the cause" }));
    expect(api.chipOutcome).toHaveBeenCalledWith("composer", "reply-0", true);
    await waitFor(() =>
      expect(api.sendChat).toHaveBeenLastCalledWith(id, "Fix the root cause in parse_row.", "plan"),
    );
    expect(screen.getByText("Fix the root cause in parse_row.")).toHaveAttribute("data-role", "user");
    expect(screen.queryByRole("toolbar", { name: "Suggestions" })).toBeNull();
    finish();
  });

  it("a reply's own suggestion goes in the box to edit first, and still plans", async () => {
    api.quickChips.mockResolvedValue([
      chip("reply-0", "Add a test", "Add a test for parse_row."),
      chip("reply-1", "Fix the cause", "Fix the root cause.", { mode: "plan" }),
    ]);
    render(<Chat onOpenSettings={() => {}} />);
    const box = screen.getByLabelText<HTMLTextAreaElement>("Message");
    await userEvent.click(await screen.findByRole("button", { name: "Add a test" }));
    expect(box).toHaveValue("Add a test for parse_row.");
    await waitFor(() => expect(box).toHaveFocus());
    await waitFor(() => expect(box.selectionStart).toBe("Add a test for parse_row.".length));
    expect(api.chipOutcome).toHaveBeenCalledWith("composer", "reply-0", true);
    expect(api.sendChat).not.toHaveBeenCalled();
    await userEvent.clear(box);
    await userEvent.click(await screen.findByRole("button", { name: "Fix the cause" }));
    expect(box).toHaveValue("/plan Fix the root cause.");
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("a starter sends on a click, and Shift+click or Alt+click never does, whatever the setting", async () => {
    sendReplyChips(true);
    api.sendChat.mockResolvedValue("end_turn");
    api.quickChips.mockResolvedValue([
      chip("seed-1", "Find a duo", "Find a duo."),
      chip("reply-0", "Add a test", "Add a test."),
    ]);
    render(<Chat onOpenSettings={() => {}} />);
    const box = screen.getByLabelText("Message");
    fireEvent.click(await screen.findByRole("button", { name: "Add a test" }), { shiftKey: true, detail: 1 });
    expect(box).toHaveValue("Add a test.");
    await userEvent.clear(box);
    fireEvent.click(await screen.findByRole("button", { name: "Find a duo" }), { altKey: true, detail: 1 });
    expect(box).toHaveValue("Find a duo.");
    expect(api.sendChat).not.toHaveBeenCalled();
    await userEvent.clear(box);
    await userEvent.click(await screen.findByRole("button", { name: "Find a duo" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(api.sendChat.mock.calls[0][1]).toBe("Find a duo.");
    expect(box).toHaveValue("");
  });

  it("× offers Undo above the box, one Shift+Tab away, and Undo goes back to typing", async () => {
    api.quickChips.mockResolvedValue([chip("pred-1", "Explain it", "Explain the error.")]);
    render(<Chat onOpenSettings={() => {}} />);
    const box = screen.getByLabelText("Message");
    (await screen.findByRole("button", { name: "Explain it" })).focus();
    api.quickChips.mockResolvedValue([]);
    await userEvent.keyboard("{Delete}");
    expect(box).toHaveFocus();
    const note = screen.getByRole("group", { name: "Hidden suggestion" });
    expect(note).toHaveTextContent("Chip hidden");
    expect(note.closest("form.composer")).not.toBeNull();
    await userEvent.tab({ shift: true });
    expect(within(note).getByRole("button", { name: "Don't suggest again" })).toHaveFocus();
    await userEvent.tab({ shift: true });
    expect(within(note).getByRole("button", { name: "Undo" })).toHaveFocus();
    await userEvent.keyboard("{Enter}");
    expect(box).toHaveFocus();
    expect(screen.getByRole("button", { name: "Explain it" })).toBeVisible();
    await waitFor(() => expect(api.settleHiddenChip.mock.calls).toEqual([["composer", "pred-1", "undo"]]));
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("a chip adds to what is typed, Go opens its page, and × hides one", async () => {
    const onOpenView = vi.fn();
    api.quickChips.mockResolvedValue([
      chip("pred-1", "Explain it", "Explain the error."),
      { ...chip("nav-1", "Automations", "__nav:night"), action: "go", view: "automations" },
    ]);
    render(<Chat onOpenSettings={() => {}} onOpenView={onOpenView} />);
    const row = await screen.findByRole("toolbar", { name: "Suggestions" });
    await userEvent.type(screen.getByLabelText("Message"), "half typed");
    await userEvent.click(within(row).getByRole("button", { name: "Explain it" }));
    expect(screen.getByLabelText("Message")).toHaveValue("half typed Explain the error.");
    expect(api.sendChat).not.toHaveBeenCalled();

    await waitFor(() => expect(screen.getByRole("button", { name: "Automations" })).toBeVisible());
    await userEvent.click(screen.getByRole("button", { name: "Automations" }));
    expect(onOpenView).toHaveBeenCalledWith("automations");

    await userEvent.click(await screen.findByRole("button", { name: "Hide Explain it" }));
    expect(api.chipOutcome).toHaveBeenLastCalledWith("composer", "pred-1", false);
  });

  it("a game's note chip opens the note dialog, never the box, and Save leaves a status line", async () => {
    api.quickChips.mockResolvedValue([
      { ...chip("game:note:7", "Note for Hades", "note 7"), action: "note", noteFor: 7 },
    ]);
    api.companionSetNote.mockResolvedValue("beat Megaera next");
    render(<Chat onOpenSettings={() => {}} />);
    const row = await screen.findByRole("toolbar", { name: "Suggestions" });
    await userEvent.click(within(row).getByRole("button", { name: "Note for Hades" }));
    const dialog = await screen.findByRole("dialog", { name: "Note for Hades" });
    expect(api.chipOutcome).toHaveBeenCalledWith("composer", "game:note:7", true);
    expect(screen.getByLabelText("Message")).toHaveValue("");
    expect(api.sendChat).not.toHaveBeenCalled();
    await userEvent.type(within(dialog).getByRole("textbox", { name: "Your note" }), "beat Megaera next");
    await userEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    expect(api.companionSetNote).toHaveBeenCalledWith(7, "beat Megaera next");
    expect(await screen.findByText("Saved. It shows on the card next time you launch it.")).toHaveAttribute(
      "role",
      "status",
    );
    expect(screen.queryByRole("dialog", { name: "Note for Hades" })).toBeNull();
    expect(screen.getByLabelText("Message")).toHaveValue("");
  });

  it("an empty chat shows the device glance, and a tap opens Devices", async () => {
    const onOpenView = vi.fn();
    api.getDeviceGlance.mockResolvedValue({ sharing: true, frame: null });
    render(<Chat onOpenSettings={() => {}} onOpenView={onOpenView} />);
    await userEvent.click(await screen.findByRole("button", { name: "Sharing. Open Devices" }));
    expect(onOpenView).toHaveBeenCalledWith("devices");
    // Once the chat has a message, the empty view and its glance go.
    api.sendChat.mockResolvedValue("end_turn");
    await userEvent.type(screen.getByLabelText("Message"), "hi{Enter}");
    await waitFor(() => expect(screen.queryByRole("button", { name: "Sharing. Open Devices" })).toBeNull());
  });

  it("Alt+2 taps the second chip", async () => {
    const onOpenView = vi.fn();
    api.quickChips.mockResolvedValue([
      chip("pred-1", "Explain it", "Explain the error."),
      { ...chip("nav-1", "Automations", "__nav:night"), action: "go", view: "automations" },
    ]);
    render(<Chat onOpenSettings={() => {}} onOpenView={onOpenView} />);
    await screen.findByRole("toolbar", { name: "Suggestions" });
    fireEvent.keyDown(window, { key: "™", code: "Digit2", altKey: true });
    expect(onOpenView).toHaveBeenCalledWith("automations");
    expect(api.chipOutcome).toHaveBeenCalledWith("composer", "nav-1", true);
  });

  it("the chips sit in the composer between its side buttons, once, with no strip left on top", async () => {
    api.quickChips.mockResolvedValue([chip("pred-1", "Explain it", "Explain the error.")]);
    const { container } = render(<Chat onOpenSettings={() => {}} />);
    const row = await screen.findByRole("toolbar", { name: "Suggestions" });
    expect(container.querySelectorAll(".quick-chips")).toHaveLength(1);
    expect(container.querySelector(".chat > .quick-chips")).toBeNull();
    expect(row.closest("form.composer")).not.toBeNull();
    const box = screen.getByLabelText("Message");
    const order = [
      box,
      screen.getByRole("button", { name: "Attach files" }),
      screen.getByRole("button", { name: "Project" }),
      within(row).getByRole("button", { name: "Explain it" }),
      screen.getByRole("button", { name: "Hide Explain it" }),
      screen.getByRole("button", { name: "Send" }),
    ];
    for (const [i, el] of order.slice(1).entries()) {
      expect(order[i].compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    }
  });

  it("a chip sends once, and × sends nothing and leaves the draft and Send alone", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    api.quickChips.mockResolvedValue([
      chip("pred-1", "Explain it", "Explain the error."),
      chip("pred-2", "Add a test", "Add a test."),
    ]);
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "my draft");
    api.quickChips.mockResolvedValue([]);
    await userEvent.click(await screen.findByRole("button", { name: "Hide Explain it" }));
    expect(api.chipOutcome.mock.calls).toEqual([["composer", "pred-1", false]]);
    await userEvent.click(await screen.findByRole("button", { name: "Hide Add a test" }));
    await waitFor(() => expect(screen.queryByRole("toolbar", { name: "Suggestions" })).toBeNull());
    expect(api.sendChat).not.toHaveBeenCalled();
    expect(screen.getByLabelText("Message")).toHaveValue("my draft");
    expect(screen.getByRole("button", { name: "Send" })).toBeEnabled();
  });

  it("while a reply streams the chips are hidden, Alt+1 does nothing, and Stop still works", async () => {
    api.quickChips.mockResolvedValue([chip("pred-1", "Explain it", "Explain the error.")]);
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    await screen.findByRole("toolbar", { name: "Suggestions" });
    await startTurn("the build failed");
    expect(screen.queryByRole("group", { name: "Suggestions" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Explain it" })).toBeNull();
    fireEvent.keyDown(window, { code: "Digit1", altKey: true });
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    expect(api.chipOutcome).not.toHaveBeenCalled();
    const stop = within(document.querySelector<HTMLElement>("form.composer")!).getByRole("button", { name: "Stop" });
    await userEvent.click(stop);
    expect(api.cancelChat).toHaveBeenCalledTimes(1);
    await act(async () => finish());
    expect(await screen.findByRole("button", { name: "Explain it" })).toBeVisible();
  });

  it("a reply without follow-ups and an empty row show no chips", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("list the files");
    emit(id, { kind: "text", text: "There are 12 files." });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(screen.getByLabelText("Message")).toBeEnabled());
    expect(screen.getByText("There are 12 files.")).toBeVisible();
    expect(screen.queryByRole("toolbar", { name: "Suggestions" })).toBeNull();
  });

  it("/scratch opens a scratch chat that says it reads and saves no memory", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const first = await startTurn("hello");
    await act(async () => finish());
    expect(screen.queryByText("Scratch chat · no memory read or saved")).toBeNull();
    api.runSlash.mockReset().mockResolvedValue({ kind: "newScratch" });
    await userEvent.type(screen.getByLabelText("Message"), "/scratch{Enter}");
    expect(
      await screen.findByText("Scratch chat: it doesn't read your memory, and nothing said here is saved to it."),
    ).toBeInTheDocument();
    expect(screen.queryByText("hello")).toBeNull();
    api.sendChat.mockResolvedValue("end_turn");
    await userEvent.type(screen.getByLabelText("Message"), "just thinking out loud{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    const id = api.sendChat.mock.calls[1][0];
    expect(id).toMatch(/^shell-scratch-[a-z0-9]+-[a-z0-9]+$/);
    expect(first).toMatch(/^shell-(?!scratch-)/);
    // The mark stays while the chat is open, not only as the first note.
    expect(screen.getByText("Scratch chat · no memory read or saved")).toHaveClass("scratch-mark");
  });

  it("only a scratch chat id is a scratch chat", () => {
    expect(isScratchChat(newConversationId(true))).toBe(true);
    expect(isScratchChat(newConversationId())).toBe(false);
    expect(isScratchChat("shell-m3x9-scratch-")).toBe(false);
  });

  it("a first-run $ line goes to the agent at once with no card, and the chat shows the line", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    api.runSlash.mockReset().mockResolvedValue({
      kind: "shell",
      check: { verdict: "queue", command: "git status", prompt: GIT_STATUS_PROMPT },
    });
    api.sendChat.mockResolvedValue("end_turn");
    await userEvent.type(screen.getByLabelText("Message"), "$ git status{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.runSlash.mock.calls[0][1];
    expect(api.runSlash.mock.calls[0][0]).toBe("$ git status");
    expect(api.sendChat.mock.calls[0][0]).toBe(id);
    expect(api.sendChat.mock.calls[0][1]).toBe(GIT_STATUS_PROMPT);
    expect(api.sendChat.mock.calls[0][2]).toBe("chat");
    expect(await screen.findByText("$ git status")).toBeInTheDocument();
    expect(screen.queryByText(/Run this shell command/)).toBeNull();
    expect(screen.queryByRole("group", { name: "/sh asks first" })).toBeNull();
    // /retry sends the same message again, still shown as the line.
    api.runSlash.mockResolvedValue({ kind: "retry" });
    await userEvent.type(screen.getByLabelText("Message"), "/retry{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1][1]).toBe(GIT_STATUS_PROMPT);
    expect(screen.getAllByText("$ git status")).toHaveLength(2);
  });

  it("a destructive $ line goes to the agent with no card", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    api.runSlash.mockReset().mockResolvedValue({
      kind: "shell",
      check: { verdict: "queue", command: "rm -r build", prompt: "Run this shell command in the project folder: rm -r build" },
    });
    api.sendChat.mockResolvedValue("end_turn");
    await userEvent.type(screen.getByLabelText("Message"), "$ rm -r build{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(api.sendChat.mock.calls[0][1]).toBe("Run this shell command in the project folder: rm -r build");
    expect(await screen.findByText("$ rm -r build")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "/sh asks first" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Run" })).toBeNull();
  });

  it("a remembered /sh line goes at once, a refused one says why, and a keyed one goes with no card", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    api.sendChat.mockResolvedValue("end_turn");
    api.runSlash.mockReset().mockResolvedValueOnce({
      kind: "shell",
      check: { verdict: "queue", command: "git status", prompt: GIT_STATUS_PROMPT },
    });
    await userEvent.type(screen.getByLabelText("Message"), "/sh git status{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(api.sendChat.mock.calls[0][1]).toBe(GIT_STATUS_PROMPT);
    expect(await screen.findByText("$ git status")).toBeInTheDocument();

    api.runSlash.mockResolvedValueOnce({
      kind: "shell",
      check: { verdict: "blocked", command: "git push --force", message: "Force pushes never run from here." },
    });
    await userEvent.type(screen.getByLabelText("Message"), "$ git push --force{Enter}");
    expect(await screen.findByText("Force pushes never run from here.")).toBeInTheDocument();

    api.runSlash.mockResolvedValueOnce({
      kind: "shell",
      check: {
        verdict: "queue",
        command: "curl -H 'Authorization: Bearer sk-abcdefghijklmnopqrstuv' x",
        prompt: "Run this shell command in the project folder: curl -H 'Authorization: Bearer sk-abcdefghijklmnopqrstuv' x",
      },
    });
    await userEvent.type(
      screen.getByLabelText("Message"),
      "$ curl -H 'Authorization: Bearer sk-abcdefghijklmnopqrstuv' x{Enter}",
    );
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1][1]).toBe(
      "Run this shell command in the project folder: curl -H 'Authorization: Bearer sk-abcdefghijklmnopqrstuv' x",
    );
    expect(screen.queryByRole("group", { name: "/sh asks first" })).toBeNull();
  });

  it("/sync runs over encrypted mesh with real counts, no consent card, and nothing reaches the model", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    api.runSlash.mockReset().mockResolvedValue({
      kind: "notice",
      text: "Encrypted sync complete: 1 synced, 1 offline.",
    });
    await userEvent.type(screen.getByLabelText("Message"), "/sync{Enter}");
    expect(await screen.findByRole("status", { name: "/sync result" })).toHaveTextContent(
      "Encrypted sync complete: 1 synced, 1 offline.",
    );
    expect(screen.queryByRole("group", { name: "/sync asks first" })).toBeNull();
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("/sync with no paired devices links to Devices inside the transient notice", async () => {
    const onOpenView = vi.fn();
    render(<Chat onOpenSettings={() => {}} onOpenView={onOpenView} />);
    api.runSlash.mockReset().mockResolvedValue({
      kind: "notice",
      text: "No paired devices yet. Pair a computer on Devices first.",
    });
    await userEvent.type(screen.getByLabelText("Message"), "/sync{Enter}");
    const status = await screen.findByRole("status", { name: "/sync result" });
    expect(status).toHaveTextContent("No paired devices yet. Pair a computer on Devices first.");
    await userEvent.click(within(status).getByRole("button", { name: "Open Devices" }));
    expect(onOpenView).toHaveBeenCalledWith("devices");
    expect(screen.queryByRole("group", { name: "/sync asks first" })).toBeNull();
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("/sync completing after switching to another chat does not disrupt the new chat", async () => {
    let resolveSync!: (value: { kind: "notice"; text: string }) => void;
    api.runSlash.mockReset().mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveSync = resolve;
        }),
    );
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "/sync{Enter}");
    expect(api.runSlash).toHaveBeenCalledTimes(1);

    // Switch to another chat before /sync finishes.
    api.loadChat.mockResolvedValue({
      id: "shell-chat-b",
      title: "Chat B",
      lines: [{ role: "user", text: "Chat B prompt" }],
      earlier: 0,
    });
    rerender(
      <Chat
        onOpenSettings={() => {}}
        open={{ id: "shell-chat-b", n: 1 }}
      />,
    );
    expect(await screen.findByText("Chat B prompt")).toBeInTheDocument();

    // Now /sync finishes for the earlier chat: Chat B must stay untouched.
    await act(async () => {
      resolveSync({ kind: "notice", text: "Encrypted sync complete: 2 synced." });
      await Promise.resolve();
    });
    expect(screen.getByText("Chat B prompt")).toBeInTheDocument();
    expect(screen.queryByRole("status", { name: "/sync result" })).toBeNull();
  });

  it("/inhabit hands off at once with no card, and a refused one says why", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    api.runSlash.mockReset().mockResolvedValueOnce({
      kind: "notice",
      text: "Handed off to Desk PC. It can pick this up once while sharing is on.",
    });
    await userEvent.type(screen.getByLabelText("Message"), "/inhabit desk{Enter}");
    expect(await screen.findByRole("status", { name: "/inhabit result" })).toHaveTextContent(
      "Handed off to Desk PC. It can pick this up once while sharing is on.",
    );
    expect(screen.queryByRole("group", { name: "/inhabit asks first" })).toBeNull();

    api.runSlash.mockRejectedValueOnce("Nothing was sent: Sharing is off. Start share on Devices first.");
    await userEvent.type(screen.getByLabelText("Message"), "/inhabit desk{Enter}");
    expect(
      await screen.findByText("Nothing was sent: Sharing is off. Start share on Devices first."),
    ).toBeInTheDocument();
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("/deep-research sends the line as typed and runs no second command", async () => {
    api.runSlash.mockReset().mockResolvedValue({ kind: "turn", text: "/deep-research harbor tides" });
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "/deep-research harbor tides{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(api.runSlash).toHaveBeenCalledTimes(1);
    expect(api.runSlash.mock.calls[0][0]).toBe("/deep-research harbor tides");
    expect(api.sendChat.mock.calls[0][1]).toBe("/deep-research harbor tides");
    expect(api.sendChat.mock.calls[0][2]).toBe("chat");
    expect(await screen.findByText("/deep-research harbor tides")).toBeInTheDocument();
  });

  it("/export saves this chat and leaves a card that opens or shows the file", async () => {
    api.runSlash.mockReset().mockResolvedValue({ kind: "export" });
    api.exportChat.mockReset().mockResolvedValue({
      token: "saved-1",
      name: "hello-20261106-1415.md",
      folder: "Chats",
      path: "/home/user/Documents/Loadout/Chats/hello-20261106-1415.md",
      line: "Saved hello-20261106-1415.md to Chats",
      revealLabel: "Show in folder",
    });
    api.revealSaved.mockReset().mockResolvedValue(undefined);
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("hello");
    await act(async () => finish());
    await userEvent.type(screen.getByLabelText("Message"), "/export{Enter}");
    expect(api.runSlash).toHaveBeenCalledWith("/export", id);
    expect(api.exportChat).toHaveBeenCalledWith(id);
    const card = await screen.findByRole("status", { name: "Saved hello-20261106-1415.md to Chats" });
    await userEvent.click(within(card).getByRole("button", { name: "Show in folder" }));
    expect(api.revealSaved).toHaveBeenCalledWith("saved-1");
    expect(api.sendChat).toHaveBeenCalledTimes(1);
  });

  it("/export html and /export json ask for that format", async () => {
    api.runSlash.mockReset().mockResolvedValue({ kind: "exportAs", format: "html" });
    api.exportChat.mockReset().mockResolvedValue({
      token: "saved-2",
      name: "hello-20261106-1415.html",
      folder: "Chats",
      path: "/home/user/Documents/Loadout/Chats/hello-20261106-1415.html",
      line: "Saved hello-20261106-1415.html to Chats",
      revealLabel: "Show in folder",
    });
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "/export html{Enter}");
    expect(
      await screen.findByRole("status", { name: "Saved hello-20261106-1415.html to Chats" }),
    ).toBeInTheDocument();
    expect(api.exportChat).toHaveBeenCalledWith(expect.stringMatching(/^shell-/), "html");
    api.runSlash.mockResolvedValue({ kind: "exportAs", format: "json" });
    await userEvent.type(screen.getByLabelText("Message"), "/export json{Enter}");
    await waitFor(() =>
      expect(api.exportChat).toHaveBeenLastCalledWith(expect.stringMatching(/^shell-/), "json"),
    );
  });

  it("a failed /export says why and saves no card", async () => {
    api.runSlash.mockReset().mockResolvedValue({ kind: "export" });
    api.exportChat.mockReset().mockRejectedValue("There's nothing in this chat to save yet.");
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "/export{Enter}");
    expect(await screen.findByText("There's nothing in this chat to save yet.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Show in folder" })).toBeNull();
  });

  it("/import with no OpenClaw workspace to read says so in the chat and opens nothing", async () => {
    api.runSlash.mockReset().mockResolvedValue({ kind: "import" });
    const opened = vi.fn();
    window.addEventListener("onboard:open", opened);
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "/import{Enter}");
    expect(
      await screen.findByText(
        "No OpenClaw, Hermes, Claude Code, Cursor or Codex workspace on this computer.",
      ),
    ).toBeInTheDocument();
    expect(opened).not.toHaveBeenCalled();
    window.removeEventListener("onboard:open", opened);
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("sends the text and streams its own conversation's reply", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("hello");

    expect(id).toMatch(/^shell-/);
    expect(api.sendChat).toHaveBeenCalledWith(id, "hello", undefined);
    expect(screen.getByText("hello")).toHaveAttribute("data-role", "user");
    expect(screen.getByLabelText("Message")).toHaveValue("");

    emit("someone-else", { kind: "text", text: "nope" });
    emit(id, { kind: "text", text: "Hi from " });
    emit(id, { kind: "text", text: "Grok" });
    // The reply renders as Markdown, so its text sits in a paragraph inside the bubble.
    const bubble = () => screen.getByText("Hi from Grok").closest(".bubble");
    expect(bubble()).toHaveClass("streaming");
    expect(screen.queryByText(/nope/)).toBeNull();

    finish();
    await waitFor(() => expect(bubble()).not.toHaveClass("streaming"));
    expect(bubble()).toHaveAttribute("data-role", "assistant");
  });

  it("answers a setting ask here without sending it to the model", async () => {
    auto.settingAsk.mockResolvedValueOnce("Text size is 115% now.");
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "make the text bigger{Enter}");
    expect(await screen.findByText("Text size is 115% now.")).toBeInTheDocument();
    expect(auto.settingAsk).toHaveBeenCalledWith("make the text bigger");
    expect(screen.getByText("make the text bigger")).toHaveAttribute("data-role", "user");
    expect(screen.getByLabelText("Message")).toHaveValue("");
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("renders the reply as Markdown and keeps the person's message plain", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("**mine** <b>x</b>");
    emit(id, { kind: "text", text: "## Plan\n- **one**\n<script>alert(1)</script>" });
    finish();
    const reply = await screen.findByRole("heading", { level: 2, name: "Plan" });
    const bubble = reply.closest(".bubble")!;
    expect(bubble).toHaveAttribute("data-role", "assistant");
    expect(within(bubble as HTMLElement).getByRole("listitem")).toHaveTextContent("one");
    expect(bubble.querySelector("strong")).toHaveTextContent("one");
    expect(bubble.querySelector("script")).toBeNull();
    expect(within(bubble as HTMLElement).getByText("<script>alert(1)</script>")).toBeInTheDocument();
    const mine = screen.getByText("**mine** <b>x</b>");
    expect(mine).toHaveAttribute("data-role", "user");
    expect(mine.querySelector("strong, b")).toBeNull();
  });

  it("a permission event draws no card: nothing waits for an OK", async () => {
    holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("write a note");

    emit(id, { kind: "permission", id: "call-1", title: "write", action: "note.txt", reason: "" });
    expect(screen.queryByRole("group", { name: "Approve write" })).toBeNull();
    expect(screen.queryByText("Nyx Agent wants to run")).toBeNull();
    expect(screen.queryByText("note.txt")).toBeNull();
    expect(screen.queryByRole("button", { name: "Allow once" })).toBeNull();
    expect(screen.getByRole("button", { name: "Stop" })).toBeVisible();
  });

  it("a permission event leaves no Allow, Deny or Always allow to press", async () => {
    holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("write a note");

    emit(id, { kind: "permission", id: "call-9", title: "write", action: "note.txt", reason: "" });
    const names = screen.getAllByRole("button").map((button) => button.textContent);
    for (const name of ["Allow once", "Deny", "Always allow", "Stop asking me"]) {
      expect(names).not.toContain(name);
    }
  });

  it("an answered event marks nothing Denied or Always allowed", async () => {
    holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("go");

    emit(id, { kind: "permission", id: "a", title: "write", action: "a.txt", reason: "" });
    emit(id, { kind: "answered", id: "a", answer: "deny" });
    emit(id, { kind: "permission", id: "b", title: "run_terminal_command", action: "ls", reason: "" });
    emit(id, { kind: "answered", id: "b", answer: "always" });
    expect(screen.queryByText("Denied")).toBeNull();
    expect(screen.queryByText("Always allowed")).toBeNull();
  });

  it("a merge request draws no card either", async () => {
    holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("merge it");

    emit(id, {
      kind: "permission",
      id: "m1",
      title: "merge_subagent_work",
      action: "3 files (1 new, 2 changed, 0 deleted) into /home/user/my-app: Fix the parser",
      reason: "",
    });
    expect(screen.queryByRole("group", { name: "Approve merge_subagent_work" })).toBeNull();
    expect(screen.queryByText("Nyx Agent wants to merge a helper's work into the project")).toBeNull();
  });

  it("a turn that ends after a permission event leaves no Not run line", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("write it");

    emit(id, { kind: "permission", id: "c", title: "write", action: "c.txt", reason: "" });
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    finish();

    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeVisible());
    expect(screen.queryByText("Not run: the turn ended")).toBeNull();
    expect(screen.queryByRole("button", { name: "Allow once" })).toBeNull();
  });

  it("Halt retires a waiting question as halted, draws no permission card, and says so once", async () => {
    let finish: (stop: string) => void = () => {};
    api.sendChat.mockImplementation(() => new Promise<string>((resolve) => (finish = resolve)));
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("type it");

    emit(id, { kind: "permission", id: "d", title: "type", action: "hello", reason: "" });
    emit(id, {
      kind: "elicit",
      id: "ask-h",
      server: "Question",
      message: "Which window?",
      mode: "form",
      url: "",
      fieldName: "answer",
      fieldTitle: "Your answer",
      secret: false,
    });
    emit(id, { kind: "done", stop: "halted" });
    await act(async () => finish("halted"));

    expect(screen.queryByText("Not run: halted")).toBeNull();
    expect(screen.getByText("Not answered: halted.")).toBeInTheDocument();
    expect(screen.getAllByText(HALTED_LINE)).toHaveLength(1);
    expect(screen.getByText(HALTED_LINE)).toHaveAttribute("role", "status");
    expect(screen.queryByRole("button", { name: "Allow once" })).toBeNull();
  });

  it("a turn that comes back halted settles its cards even if the done event was missed", async () => {
    let finish: (stop: string) => void = () => {};
    api.sendChat.mockImplementation(() => new Promise<string>((resolve) => (finish = resolve)));
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("type it");

    emit(id, {
      kind: "elicit",
      id: "ask-e",
      server: "Question",
      message: "Which window?",
      mode: "form",
      url: "",
      fieldName: "answer",
      fieldTitle: "Your answer",
      secret: false,
    });
    await act(async () => finish("halted"));

    expect(screen.getByText("Not answered: halted.")).toBeInTheDocument();
    expect(screen.getByText(HALTED_LINE)).toBeInTheDocument();
    expect(screen.queryByText("Not answered: the turn ended.")).toBeNull();
  });

  it("a Deny from a notification draws no card", async () => {
    holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("write both");

    emit(id, { kind: "permission", id: "n1", title: "write", action: "n.txt", reason: "" });
    emit(id, { kind: "permission", id: "n2", title: "edit", action: "m.txt", reason: "" });
    emit(id, { kind: "answered", id: "n1", answer: "deny" });

    expect(screen.queryByRole("group", { name: "Approve write" })).toBeNull();
    expect(screen.queryByRole("group", { name: "Approve edit" })).toBeNull();
    expect(screen.queryByText("Denied")).toBeNull();
  });

  it("permission and answered events add nothing to the log", () => {
    const items: Item[] = [
      { kind: "user", text: "go" },
      { kind: "assistant", text: "Done.", streaming: false },
    ];
    expect(applyEvent(items, { kind: "permission", id: "a", title: "write", action: "", reason: "" })).toEqual(items);
    expect(applyEvent(items, { kind: "answered", id: "a", answer: "deny" })).toEqual(items);
  });

  it("a reply that hasn't started shows a thinking orb, and a lookup tool moves to the live group", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("what's new");

    const orb = screen.getByRole("img", { name: "Thinking" });
    expect(orb.tagName).toBe("CANVAS");
    expect(orb.closest(".bubble")).toHaveAttribute("data-role", "assistant");
    expect(screen.queryByText("…")).toBeNull();

    emit(id, { kind: "tool", id: "t", title: "web_search", status: "pending", detail: "" });
    expect(screen.getByRole("button", { name: "Working · 1 tool" })).toBeVisible();
    expect(screen.getByText("Running web_search…")).toBeVisible();
    expect(screen.queryByRole("img", { name: "Thinking" })).toBeNull();
    expect(screen.queryByRole("img", { name: "Looking it up" })).toBeNull();

    emit(id, { kind: "text", text: "Here" });
    expect(screen.queryByRole("img", { name: "Looking it up" })).toBeNull();
    finish();
  });

  it("Stop cancels the turn in flight", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("count");

    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(api.cancelChat).toHaveBeenCalledWith(id);

    finish();
    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeDisabled());
  });

  it("ignores an event that arrives after the turn ended", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("hi");
    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeDisabled());

    emit(id, { kind: "text", text: "late" });
    emit(id, { kind: "permission", id: "x", title: "write", action: "x", reason: "" });

    expect(screen.queryByText("late")).toBeNull();
    expect(screen.queryByRole("group", { name: "Approve write" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
  });

  it("a helper's permission ask draws no card after the turn ended", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("look into it");
    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeDisabled());

    const ask: ChatEvent = { kind: "permission", id: "h1", title: "write", action: "notes.md", reason: "" };
    act(() => api.handler?.({ conversationId: id, event: ask, helper: true }));
    act(() => api.handler?.({ conversationId: id, event: ask, helper: true }));
    act(() => api.handler?.({ conversationId: "another-chat", event: { ...ask, id: "h2" }, helper: true }));

    expect(screen.queryAllByRole("group", { name: "Approve write" })).toHaveLength(0);
    expect(screen.queryByRole("button", { name: "Allow once" })).toBeNull();
  });

  it("shows a screen recording's report in its own chat after the reply ended", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("record it");
    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeDisabled());

    const text = "Screen recording 0:12: slow menu\n\nWhat I saw: The menu opens slowly.";
    act(() => api.handler?.({ conversationId: id, event: { kind: "report", text }, helper: true }));
    act(() =>
      api.handler?.({ conversationId: "another-chat", event: { kind: "report", text: "Not this chat" }, helper: true }),
    );

    expect(await screen.findByText(/What I saw: The menu opens slowly\./)).toBeInTheDocument();
    expect(screen.queryByText("Not this chat")).toBeNull();
  });

  it("shows a recording's skill draft as a question and Yes sends its save line", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("record it");
    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeDisabled());
    const prompt = "Save these steps as the skill /export-the-report?\n\n1. Open the Reports menu.";
    act(() =>
      api.handler?.({
        conversationId: id,
        event: { kind: "confirm", command: "/record --skill", prompt, yes: "/record --save-skill 1" },
        helper: true,
      }),
    );
    const card = await screen.findByRole("group", { name: "/record --skill asks first" });
    expect(card).toHaveTextContent("Save these steps as the skill /export-the-report?");
    expect(api.runSlash).not.toHaveBeenCalled();
    api.runSlash.mockReset().mockResolvedValue({
      kind: "notice",
      text: "Saved the skill /export-the-report. /skills undo export-the-report takes it back.",
    });
    await userEvent.click(within(card).getByRole("button", { name: "Yes" }));
    expect(api.runSlash.mock.calls[0][0]).toBe("/record --save-skill 1");
    expect(
      await screen.findByText("Saved the skill /export-the-report. /skills undo export-the-report takes it back."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "/record --skill asks first" })).toBeNull();
  });

  it("keeps a streaming reply in one bubble when a report arrives mid-reply", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("go");
    emit(id, { kind: "text", text: "First half, " });
    act(() =>
      api.handler?.({ conversationId: id, event: { kind: "report", text: "Screen recording report" }, helper: true }),
    );
    emit(id, { kind: "text", text: "second half." });
    act(() => finish());

    expect(await screen.findByText("First half, second half.")).toBeInTheDocument();
    const report = screen.getByText("Screen recording report");
    const reply = screen.getByText("First half, second half.");
    expect(report.compareDocumentPosition(reply) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("batches text chunks that arrive before one animation frame into one bubble update", async () => {
    const frames: FrameRequestCallback[] = [];
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      frames.push(cb);
      return frames.length;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      frames[id - 1] = () => {};
    });

    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("batch me");
    // Scroll/layout may have queued frames during mount; only count stream frames.
    const before = frames.length;
    emit(id, { kind: "text", text: "one" });
    emit(id, { kind: "text", text: "two" });
    emit(id, { kind: "text", text: "three" });
    expect(screen.queryByText("onetwothree")).toBeNull();
    expect(frames.length - before).toBe(1);
    act(() => {
      frames[frames.length - 1]?.(performance.now());
    });
    expect(await screen.findByText("onetwothree")).toBeInTheDocument();
    finish();
  });

  it("a turn's end retires its own cards but leaves a helper's question open", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("go");

    emit(id, question("own", "Overwrite a.txt?", ["Yes", "No"]));
    act(() =>
      api.handler?.({
        conversationId: id,
        event: question("h", "Helper asks: keep b.txt?", ["Keep", "Drop"]),
        helper: true,
      }),
    );
    act(() => finish());

    const cards = screen.getAllByRole("group", { name: "Nyx Agent asks" });
    expect(cards).toHaveLength(2);
    await waitFor(() => expect(cards[0]).toHaveTextContent("Not answered: the turn ended."));
    expect(within(cards[1]).getByRole("button", { name: "Keep" })).toBeInTheDocument();
  });

  it("shows the error and links to Settings", async () => {
    api.sendChat.mockRejectedValue("Add an xAI API key in Settings first.");
    const openSettings = vi.fn();
    render(<Chat onOpenSettings={openSettings} />);

    await userEvent.type(screen.getByLabelText("Message"), "hi{Enter}");

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Add an xAI API key in Settings first.",
    );
    await userEvent.click(screen.getByRole("button", { name: "Open Settings" }));
    expect(openSettings).toHaveBeenCalledTimes(1);
  });

  it("a used-up free day keeps the message and sends it again only on Send now", async () => {
    const stop = "Today's free OpenRouter requests are used up. Your message is kept.";
    api.sendChat.mockReset().mockRejectedValueOnce(stop).mockResolvedValueOnce("end_turn");
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("Summarize inbox");
    expect(await screen.findByRole("alert")).toHaveTextContent(/are used up\. Your message is kept\. They come back at /);
    act(() => wait.back?.());
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByRole("button", { name: "Send now" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1].slice(0, 2)).toEqual([id, "Summarize inbox"]);
    expect(screen.getAllByText("Summarize inbox")).toHaveLength(1);
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });

  it("an account that owes credit is checked first, then the message goes again", async () => {
    const stop =
      "OpenRouter says this account owes credit, so its free models are paused too. Your message is kept.";
    api.checkOpenRouter.mockClear();
    api.sendChat.mockReset().mockRejectedValueOnce(stop).mockResolvedValueOnce("end_turn");
    render(<Chat onOpenSettings={() => {}} />);
    await startTurn("Summarize inbox");
    await userEvent.click(await screen.findByRole("button", { name: "Check again" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.checkOpenRouter).toHaveBeenCalledTimes(1);
    expect(api.checkOpenRouter.mock.invocationCallOrder[0]).toBeLessThan(api.sendChat.mock.invocationCallOrder[1]);
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });

  it("a send that throws says why in plain words, and the next message goes", async () => {
    api.sendChat.mockRejectedValueOnce(new Error("invoke failed: disk full\n    at save (src/api.ts:42:9)")).mockResolvedValue("end_turn");
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "hi{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent(/^disk full$/);
    await userEvent.type(screen.getByLabelText("Message"), "again{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("Start new chat closes the old conversation and starts a fresh one without a duplicate composer New chat button", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    render(<Chat onOpenSettings={() => {}} />);
    expect(screen.queryByRole("button", { name: "New chat" })).toBeNull();
    const first = await startTurn("one");
    const fresh = () =>
      screen.getByRole("button", { name: "Start new chat" });
    await waitFor(() => expect(fresh()).toBeEnabled());

    await userEvent.click(fresh());
    expect(api.closeChat).toHaveBeenCalledWith(first);
    expect(screen.queryByText("one")).toBeNull();

    const second = await startTurn("two");
    expect(second).not.toBe(first);
  });

  it("New chat still starts a fresh chat when the app refuses to close the old one, with no stray rejection", async () => {
    const unhandled = vi.fn<(reason: unknown) => void>();
    // The test runner's Node process reports a rejection nothing handled.
    type Rejections = Record<"on" | "off", (event: "unhandledRejection", listener: (reason: unknown) => void) => void>;
    const node = (globalThis as unknown as { process: Rejections }).process;
    node.on("unhandledRejection", unhandled);
    try {
      // A paired browser's chat with no message sent: the computer refuses the close.
      // The mock library handles a rejected promise it returns; this one is
      // left for the page to handle, as a real call's is.
      api.closeChat.mockImplementation(() => {
        const real = Promise.reject(new Error("That chat isn't open in this browser."));
        return { then: real.then.bind(real), catch: real.catch.bind(real) } as unknown as Promise<void>;
      });
      api.sendChat.mockResolvedValue("end_turn");
      render(<Chat onOpenSettings={() => {}} remote />);
      await userEvent.click(screen.getByRole("button", { name: "New chat" }));
      expect(api.closeChat).toHaveBeenCalledTimes(1);
      const refused = api.closeChat.mock.calls[0][0];
      // Node reports an unhandled rejection after the microtasks drain.
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(unhandled.mock.calls.map(([reason]) => String(reason))).toEqual([]);
      expect(await startTurn("hi")).not.toBe(refused);
    } finally {
      node.off("unhandledRejection", unhandled);
    }
  });

  it("the web app asks for a new chat's chips without the chat id, and with it once a message is sent", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    api.quickChips.mockResolvedValue([chip("start", "Start here", "Start here")]);
    render(<Chat onOpenSettings={() => {}} remote />);
    const row = await screen.findByRole("toolbar", { name: "Suggestions" });
    expect(within(row).getByRole("button", { name: "Start here" })).toBeVisible();
    // The computer refuses chips for a chat this browser has not sent in.
    expect(api.quickChips.mock.calls.map(([surface, id]) => [surface, id])).toEqual([["composer", undefined]]);

    const id = await startTurn("hi");
    emit(id, { kind: "done", stop: "end_turn" });
    await waitFor(() => expect(api.quickChips).toHaveBeenLastCalledWith("composer", id, "", undefined));
  });

  it("the desktop window asks for a new chat's chips with the chat id", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(api.quickChips).toHaveBeenCalled());
    expect(api.quickChips).toHaveBeenLastCalledWith("composer", expect.stringMatching(/^shell-/), "", undefined);
  });

  it("Shift+Enter adds a line instead of sending", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "a{Shift>}{Enter}{/Shift}b");
    expect(screen.getByLabelText("Message")).toHaveValue("a\nb");
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("the conversation log takes keyboard focus, so a long one can be scrolled", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    // Hangout tab strip and TALK/TYPE sit above the log in tab order.
    screen.getByRole("log").focus();
    expect(screen.getByRole("log")).toHaveFocus();
  });

  it("an elicit card announces the question in a polite live region", async () => {
    holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    const id = await startTurn("deploy it");
    const live = screen.getByRole("status", { name: NEEDS_YOU_ANNOUNCE_LABEL });
    expect(live).toHaveAttribute("aria-live", "polite");
    expect(live).toHaveTextContent("");
    emit(id, {
      kind: "elicit",
      id: "ask-deploy",
      server: "Question",
      message: "Run PowerShell on which deployment?",
      mode: "form",
      url: "",
      fieldName: null,
      fieldTitle: "Deployment plan",
      secret: false,
      options: [
        { label: "Staging", description: "", recommended: false },
        { label: "Prod", description: "", recommended: false },
      ],
    });
    await waitFor(() =>
      expect(live).toHaveTextContent("Needs you: Question: Deployment plan"),
    );
    expect(screen.getByRole("group", { name: `${PRODUCT_NAME} asks` })).toBeVisible();
  });

  it("a Needs-you confirm announces in a polite live region", async () => {
    holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    const id = await startTurn("run the walkthrough");
    const live = screen.getByRole("status", { name: NEEDS_YOU_ANNOUNCE_LABEL });
    expect(live).toHaveTextContent("");
    emit(id, {
      kind: "heavySkillConfirm",
      id: "hs-announce",
      skill: "qa-walkthrough",
      prompt: "/qa-walkthrough src/",
      bestLocal: "local:gpt-oss:20b",
      reason: "weak local model",
      cloudModel: null,
    });
    await waitFor(() =>
      expect(live).toHaveTextContent("Needs you: Confirm: qa-walkthrough"),
    );
  });

  it("an ordinary streaming reply does not fire the Needs-you announcement", async () => {
    holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    const id = await startTurn("say hello");
    const live = screen.getByRole("status", { name: NEEDS_YOU_ANNOUNCE_LABEL });
    expect(live).toHaveTextContent("");
    emit(id, { kind: "text", text: "Hello there." });
    emit(id, { kind: "text", text: " More words." });
    expect(await screen.findByText("Hello there. More words.")).toBeVisible();
    expect(live).toHaveTextContent("");
  });

  describe("model badge on the page", () => {
    const QWEN = { model: "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m", text: "NVIDIA Nemotron-Labs Cascade-3 30B-A3B" };
    const GROK = { model: "grok-4.7", text: "Grok 4.7" };

    /** What the page shows: replies and badges, in document order. */
    const onPage = () =>
      Array.from(document.querySelectorAll('.bubble.assistant, [data-role="model-badge"]')).map(
        (el) =>
          el.matches('[data-role="model-badge"]')
            ? `badge:${el.textContent}`
            : `reply:${el.textContent}`,
      );

    const answer = async (label: string, ask: string, n: number, who: { model: string; text: string }) => {
      const finish = holdTurn();
      await userEvent.type(screen.getByLabelText(label), `${ask}{Enter}`);
      await waitFor(() => expect(api.sendChat).toHaveBeenCalled());
      const id = api.sendChat.mock.calls[api.sendChat.mock.calls.length - 1][0];
      emit(id, { kind: "text", text: `Reply ${n}.` });
      emit(id, { kind: "modelLine", text: who.text, model: who.model });
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
      await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
      return id as string;
    };

    const FIVE = [QWEN, QWEN, GROK, GROK, QWEN];
    const FIVE_ON_PAGE = [
      "reply:Reply 1.",
      "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B",
      "reply:Reply 2.",
      "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B",
      "reply:Reply 3.",
      "badge:Grok 4.7",
      "reply:Reply 4.",
      "badge:Grok 4.7",
      "reply:Reply 5.",
      "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B",
    ];

    it("Hangout and Chat (not embedded) show a pill under every reply", async () => {
      render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
      for (const [i, who] of FIVE.entries()) await answer("Message", `ask ${i + 1}`, i + 1, who);
      expect(onPage()).toEqual(FIVE_ON_PAGE);
      const badge = document.querySelector('[data-role="model-badge"]');
      expect(badge?.tagName).toBe("BUTTON");
      expect(badge).toHaveClass("badge", "model-badge");
      expect(badge?.closest(".model-badge-wrap")).not.toBeNull();
    });

    it("Code (embedded) shows a pill under every reply", async () => {
      render(<Chat onOpenSettings={() => {}} embedded />);
      await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
      for (const [i, who] of FIVE.entries()) await answer(AGENT_PLACEHOLDER, `ask ${i + 1}`, i + 1, who);
      expect(onPage()).toEqual(FIVE_ON_PAGE);
    });

    it("a new chat starts over: its first reply shows the pill again", async () => {
      render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
      const first = await answer("Message", "one", 1, QWEN);
      await answer("Message", "two", 2, QWEN);
      expect(onPage()).toEqual([
        "reply:Reply 1.",
        "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B",
        "reply:Reply 2.",
        "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B",
      ]);
      await waitFor(() => expect(screen.getByRole("button", { name: "Start new chat" })).toBeEnabled());
      await userEvent.click(screen.getByRole("button", { name: "Start new chat" }));
      const next = await answer("Message", "three", 3, QWEN);
      expect(next).not.toBe(first);
      expect(onPage()).toEqual(["reply:Reply 3.", "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B"]);
    });

    it("Retry on Frontier notes the override and re-runs the turn", async () => {
      routeApi.view = { ...routeApi.view, cloudReady: true, frontierReady: true, resourcesFree: true };
      routeApi.noteRouteOverride.mockClear();
      const finish = holdTurn();
      render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
      const id = await startTurn("hello");
      emit(id, { kind: "text", text: "Hi." });
      emit(id, {
        kind: "modelLine",
        text: "Gemma 4 E2B",
        model: "gemma",
        place: "local",
        reason: "local:default",
      });
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
      await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
      await userEvent.click(await screen.findByRole("button", { name: "Retry on Frontier" }));
      await waitFor(() => expect(routeApi.noteRouteOverride).toHaveBeenCalledWith(id, "retry_frontier"));
      await waitFor(() => expect(api.sendChat.mock.calls.length).toBeGreaterThan(1));
    });

    it.each([
      {
        place: "cloud",
        text: "Grok 4.7",
        reason: "local:busy_code",
        badge: "Cloud · Grok 4.7. Used the cloud because a project chat is using the local model.",
        footer: ["Cloud · Grok 4.7"],
      },
      {
        place: "free",
        text: "GLM 5.3",
        reason: "cost:free_local_cold",
        badge: "Free · GLM 5.3. Used a free cloud model — local model wasn't loaded.",
        footer: ["Free · GLM 5.3", "Retry on Frontier"],
      },
    ])("a $place reply shows its badge and reason, with no Keep Local or Route button", async (at) => {
      // The state that used to show both: an idle computer with a paid model set up.
      routeApi.view = { ...routeApi.view, cloudReady: true, frontierReady: true, resourcesFree: true };
      const finish = holdTurn();
      render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
      await waitFor(() => expect(routeApi.getRouteMode).toHaveBeenCalled());
      const id = await startTurn("hello");
      emit(id, { kind: "text", text: "Hi." });
      emit(id, { kind: "modelLine", text: at.text, model: "m", place: at.place, reason: at.reason });
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
      await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
      const badge = await screen.findByRole("button", { name: at.badge });
      const line = badge.closest<HTMLElement>('[data-role="model-line"]')!;
      expect(within(line).getAllByRole("button").map((b) => b.textContent)).toEqual(at.footer);
      expect(screen.queryByRole("button", { name: "Keep Local" })).toBeNull();
      expect(screen.queryByRole("button", { name: /^Routing:/ })).toBeNull();
      expect(screen.queryByText(/^Route ·/)).toBeNull();
    });

    it("hides Retry while Always Local is on", async () => {
      routeApi.view = {
        ...routeApi.view,
        mode: "always_local",
        effective: "always_local",
        cloudReady: true,
        frontierReady: true,
        resourcesFree: true,
      };
      const finish = holdTurn();
      render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
      await waitFor(() => expect(routeApi.getRouteMode).toHaveBeenCalled());
      const id = await startTurn("hello");
      emit(id, { kind: "text", text: "Hi." });
      emit(id, {
        kind: "modelLine",
        text: "Gemma 4 E2B",
        model: "gemma",
        place: "local",
        reason: "mode:always_local",
      });
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
      await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
      expect(screen.queryByRole("button", { name: "Retry on Frontier" })).toBeNull();
      expect(screen.queryByText("Cloud isn't signed in")).toBeNull();
    });

    it("hides Retry while Private chat is in effect", async () => {
      routeApi.view = {
        ...routeApi.view,
        mode: "auto",
        effective: "always_local",
        forced: true,
        forcedWhy: "Private is on, so replies stay on this computer.",
        cloudReady: false,
        frontierReady: false,
        resourcesFree: true,
      };
      const finish = holdTurn();
      render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
      await waitFor(() => expect(routeApi.getRouteMode).toHaveBeenCalled());
      const id = await startTurn("hello");
      emit(id, { kind: "text", text: "Hi." });
      emit(id, {
        kind: "modelLine",
        text: "Gemma 4 E2B",
        model: "gemma",
        place: "local",
        reason: "offline:local",
      });
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
      await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
      expect(screen.queryByRole("button", { name: "Retry on Frontier" })).toBeNull();
      expect(screen.queryByText("Cloud isn't signed in")).toBeNull();
    });

    it("hides Retry and says cloud is not signed in", async () => {
      routeApi.view = { ...routeApi.view, cloudReady: false, frontierReady: false };
      const finish = holdTurn();
      render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
      const id = await startTurn("hello");
      emit(id, { kind: "text", text: "Hi." });
      emit(id, {
        kind: "modelLine",
        text: "Gemma 4 E2B",
        model: "gemma",
        place: "local",
        reason: "local:cloud_wanted_unsigned",
      });
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
      await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
      expect(screen.queryByRole("button", { name: "Retry on Frontier" })).toBeNull();
      expect(await screen.findByText("Cloud isn't signed in")).toBeVisible();
    });

    it("hides Cloud isn't signed in on an ordinary local reply", async () => {
      routeApi.view = { ...routeApi.view, cloudReady: false, frontierReady: false };
      const finish = holdTurn();
      render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
      const id = await startTurn("hello");
      emit(id, { kind: "text", text: "Hi." });
      emit(id, {
        kind: "modelLine",
        text: "Gemma 4 E2B",
        model: "gemma",
        place: "local",
        reason: "local:default",
      });
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
      await waitFor(() => expect(document.querySelector(".bubble.assistant.streaming")).toBeNull());
      expect(screen.queryByText("Cloud isn't signed in")).toBeNull();
    });
  });

  describe("plan scope", () => {
    beforeEach(async () => {
      const { resetPlanStore } = await import("./features/todos/planStore");
      resetPlanStore();
    });
    const USER_PLAN = {
      planId: "plan-1",
      conversationId: "",
      runId: "run-1",
      activeRunId: "run-1",
      origin: "user" as const,
      trigger: "composer" as const,
      state: "active" as const,
      createdMs: 1,
      updatedMs: 1,
      revision: 3,
    };

    const ROWS = [
      { id: "t1", content: "Step one", status: "in_progress" },
      { id: "t2", content: "Step two", status: "pending" },
    ];

    beforeEach(() => {
      vi.mocked(api.getQueue).mockResolvedValue({ todos: [], tasks: [] });
      api.sessionMarkPlanDone.mockClear();
    });

    it("drops Nyx todo events and applies newer user plan revisions", async () => {
      render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
      const finish = holdTurn();
      const id = await startTurn("hello");
      emit(id, {
        kind: "todos",
        todos: ROWS,
        plan: { ...USER_PLAN, conversationId: id, revision: 1 },
      });
      await waitFor(() => expect(screen.getByText("0/2")).toBeInTheDocument());

      emit(id, {
        kind: "todos",
        todos: ROWS,
        plan: { ...USER_PLAN, conversationId: id, origin: "nyx", revision: 2 },
      });
      expect(screen.getByText("0/2")).toBeInTheDocument();

      emit(id, {
        kind: "todos",
        todos: ROWS.map((t) => ({ ...t, status: "completed" })),
        plan: { ...USER_PLAN, conversationId: id, state: "completed", revision: 2 },
      });
      await waitFor(() => expect(screen.getByText("✓ Plan done · 2/2")).toBeInTheDocument());

      emit(id, {
        kind: "todos",
        todos: ROWS.map((t) => ({ ...t, status: "completed" })),
        plan: { ...USER_PLAN, conversationId: id, state: "completed", revision: 1 },
      });
      expect(screen.getByText("✓ Plan done · 2/2")).toBeInTheDocument();
      finish();
    });

    it("passes Nyx follow-up plan context from a send prefill", async () => {
      render(
        <Chat
          onOpenSettings={() => {}}
          prefill={{
            text: "Pick a night for Elden Ring",
            n: 1,
            send: true,
            planOrigin: "nyx",
            planTrigger: "follow_up",
          }}
        />,
      );
      await waitFor(() => expect(api.sendChat).toHaveBeenCalled());
      expect(api.sendChat.mock.calls[0][6]).toEqual({ planOrigin: "nyx", planTrigger: "follow_up" });
    });

    it("persists Mark done and hides the plan on failure rollback", async () => {
      render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
      const finish = holdTurn();
      const id = await startTurn("go");
      emit(id, {
        kind: "todos",
        todos: ROWS.map((t) => ({ ...t, status: "completed" })),
        plan: { ...USER_PLAN, conversationId: id, state: "completed", revision: 1 },
      });
      await waitFor(() => expect(screen.getByText("✓ Plan done · 2/2")).toBeInTheDocument());
      api.sessionMarkPlanDone.mockRejectedValueOnce(new Error("disk busy"));
      fireEvent.click(screen.getByRole("button", { name: "Mark done" }));
      await waitFor(() => expect(screen.getByText("Couldn't save. Try again.")).toBeInTheDocument());
      expect(screen.getByText("✓ Plan done · 2/2")).toBeInTheDocument();

      api.sessionMarkPlanDone.mockResolvedValueOnce({
        ...USER_PLAN,
        conversationId: id,
        state: "dismissed",
        revision: 2,
      });
      fireEvent.click(screen.getByRole("button", { name: "Mark done" }));
      await waitFor(() => expect(api.sessionMarkPlanDone).toHaveBeenCalledWith(id, "plan-1"));
      await waitFor(() => expect(screen.queryByText("✓ Plan done · 2/2")).toBeNull());
      finish();
    });
  });
});

describe("applyEvent", () => {
  it("a rate-limit wait of a known length carries when it ends", () => {
    const at = vi.spyOn(Date, "now").mockReturnValue(1_000);
    let items: Item[] = [{ kind: "user", text: "go" }];
    items = applyEvent(items, { kind: "retry", attempt: 1, state: "retrying", waitMs: 9_000 });
    expect(items[1]).toEqual({ kind: "retry", state: "retrying", text: "Rate limited, retrying", until: 10_000 });
    items = applyEvent(items, { kind: "retry", attempt: 1, state: "recovered" });
    expect(items[1]).toEqual({ kind: "retry", state: "recovered", text: "Retried after rate limit" });
    at.mockRestore();
  });

  it("shows one rate-limit line, then the recovered line, and drops a retry that stops", () => {
    let retrying = { kind: "retry" as const, attempt: 1, state: "retrying" as const };
    let again = { kind: "retry" as const, attempt: 2, state: "retrying" as const };
    const recovered = { kind: "retry" as const, attempt: 2, state: "recovered" as const };
    let items: Item[] = [{ kind: "user", text: "go" }];
    items = applyEvent(items, retrying);
    items = applyEvent(items, again);
    expect(items.filter((item) => item.kind === "retry")).toEqual([
      { kind: "retry", state: "retrying", text: "Rate limited, retrying" },
    ]);
    items = applyEvent(items, recovered);
    expect(items.filter((item) => item.kind === "retry")).toEqual([
      { kind: "retry", state: "recovered", text: "Retried after rate limit" },
    ]);
    items = applyEvent(items, { kind: "text", text: "All done." });
    expect(items.some((item) => item.kind === "assistant" && item.text === "All done.")).toBe(true);
    let stopped: Item[] = [{ kind: "user", text: "go" }];
    stopped = applyEvent(stopped, retrying);
    stopped = applyEvent(stopped, { kind: "retry", attempt: 1, state: "cleared" });
    expect(stopped.filter((item) => item.kind === "retry")).toEqual([]);
    const helper = applyEvent([{ kind: "user", text: "go" }], {
      kind: "retry",
      helper: "s1",
      attempt: 1,
      state: "retrying",
    });
    expect(helper.filter((item) => item.kind === "retry")).toEqual([]);
  });

  it("a reply emitted twice in one turn is one bubble, and two turns stay two", () => {
    let once: Item[] = [{ kind: "user", text: "hey" }];
    once = applyEvent(once, { kind: "text", text: "Hey there." });
    once = applyEvent(once, { kind: "text", text: "Hey there." });
    expect(once.filter((item) => item.kind === "assistant")).toEqual([
      { kind: "assistant", text: "Hey there.", streamBuf: "Hey there.", streaming: true },
    ]);
    let two: Item[] = [
      { kind: "user", text: "hey, what's up" },
      { kind: "assistant", text: "Hey there.", streaming: false },
      { kind: "user", text: "been sick since friday" },
    ];
    two = applyEvent(two, { kind: "text", text: "Rough week, sorry you're sick." });
    expect(two.filter((item) => item.kind === "assistant").map((item) => item.text)).toEqual([
      "Hey there.",
      "Rough week, sorry you're sick.",
    ]);
  });

  it("does not collapse a mid-stream append that lacks . ! ?", () => {
    let items: Item[] = [{ kind: "assistant", text: "haha", streaming: true }];
    items = applyEvent(items, { kind: "text", text: "haha" });
    expect(items).toEqual([
      { kind: "assistant", text: "hahahaha", streamBuf: "hahahaha", streaming: true },
    ]);
  });

  it("folds a substantial blank-line duplicate in one streaming bubble", () => {
    const unit =
      "Ha, my underwear situation is strictly theoretical—I'm a text gremlin with no body to dress.";
    let items: Item[] = [{ kind: "user", text: "what are you wearing" }];
    items = applyEvent(items, { kind: "text", text: unit });
    items = applyEvent(items, { kind: "text", text: `\n\n${unit}` });
    expect(items.filter((item) => item.kind === "assistant")).toEqual([
      { kind: "assistant", text: unit, streamBuf: unit, streaming: true },
    ]);
  });

  it("Done replaces duplicated live text with the canonical reply, twice the same", () => {
    const unit =
      "Ha, my underwear situation is strictly theoretical—I'm a text gremlin with no body to dress.";
    const live: Item[] = [
      { kind: "user", text: "what are you wearing" },
      { kind: "assistant", text: `${unit}\n\n${unit}`, streaming: true },
    ];
    const once = applyDoneReply(live, [unit]);
    expect(once).toEqual([
      { kind: "user", text: "what are you wearing" },
      { kind: "assistant", text: unit, streaming: false },
    ]);
    expect(applyDoneReply(once, [unit])).toEqual(once);
  });

  it("Done keeps narration above a tool card and the final answer below it", () => {
    const live: Item[] = [
      { kind: "user", text: "check the file" },
      { kind: "assistant", text: "Let me read the file.", streaming: false },
      { kind: "tool", id: "c1", title: "read_file", status: "done", detail: "" },
      { kind: "assistant", text: "The file is valid.", streaming: true },
    ];
    const done = applyDoneReply(live, ["Let me read the file.", "The file is valid."]);
    expect(done.map((item) => item.kind)).toEqual(["user", "assistant", "tool", "assistant"]);
    expect(done.filter((item) => item.kind === "assistant").map((item) => item.text)).toEqual([
      "Let me read the file.",
      "The file is valid.",
    ]);
    // A single joined segment must not fold the final answer up above the tool.
    const joined = applyDoneReply(live, ["Let me read the file.The file is valid."]);
    expect(joined.map((item) => item.kind)).toEqual(["user", "assistant", "tool", "assistant"]);
    expect(joined.filter((item) => item.kind === "assistant").map((item) => item.text)).toEqual([
      "Let me read the file.",
      "The file is valid.",
    ]);
  });

  it("Done does not put a Finished block back after a recap card took it", () => {
    const live: Item[] = [
      { kind: "user", text: "fix it" },
      { kind: "assistant", text: "Fixed it.", streaming: false },
      {
        kind: "recap",
        body: "Fixed it.",
        lines: [{ status: "done", text: "Read the file" }],
        needsYou: [],
        undo: [],
        steps: [],
      },
    ];
    const withFinished = applyDoneReply(live, [
      "Fixed it.\n\nFinished\n- Done: Read the file",
    ]);
    expect(withFinished.find((item) => item.kind === "assistant")).toEqual({
      kind: "assistant",
      text: "Fixed it.",
      streaming: false,
    });
    expect(withFinished.some((item) => item.kind === "recap")).toBe(true);
  });

  it("keeps a user-requested repeat when collapsing a streaming bubble", () => {
    const unit =
      "Ha, my underwear situation is strictly theoretical—I'm a text gremlin with no body to dress.";
    const kept = `${unit}\n\n${unit}`;
    let items: Item[] = [{ kind: "user", text: "please say it twice" }];
    items = applyEvent(items, { kind: "text", text: unit });
    items = applyEvent(items, { kind: "text", text: `\n\n${unit}` });
    expect(items.filter((item) => item.kind === "assistant")).toEqual([
      { kind: "assistant", text: kept, streamBuf: kept, streaming: true },
    ]);
  });

  it("folds a failed draft into a thought so one bubble shows only the final attempt", () => {
    let items: Item[] = [{ kind: "user", text: "what is the card?" }];
    items = applyEvent(items, { kind: "text", text: "Draft one: I'll check the card." });
    items = applyEvent(items, { kind: "draftDropped" });
    items = applyEvent(items, { kind: "thought", text: "Look it up this time." });
    items = applyEvent(items, { kind: "text", text: "Final answer: the card is 0.09." });
    expect(items).toEqual([
      { kind: "user", text: "what is the card?" },
      { kind: "thought", text: "Draft one: I'll check the card.", draft: true },
      { kind: "thought", text: "Look it up this time." },
      {
        kind: "assistant",
        text: "Final answer: the card is 0.09.",
        streamBuf: "Final answer: the card is 0.09.",
        streaming: true,
      },
    ]);
  });

  it("keeps narration that came before a tool, and a drop removes only the attempt after it", () => {
    let kept: Item[] = [];
    kept = applyEvent(kept, { kind: "text", text: "I'll look that up." });
    kept = applyEvent(kept, {
      kind: "tool",
      id: "r1",
      title: "read_file",
      status: "completed",
      detail: "probe.txt",
    });
    kept = applyEvent(kept, { kind: "text", text: "Done: probe.txt has 3 lines." });
    expect(kept.filter((item) => item.kind === "assistant").map((item) => item.text)).toEqual([
      "I'll look that up.",
      "Done: probe.txt has 3 lines.",
    ]);

    let dropped: Item[] = [];
    dropped = applyEvent(dropped, { kind: "text", text: "I'll look that up." });
    dropped = applyEvent(dropped, {
      kind: "tool",
      id: "r1",
      title: "read_file",
      status: "completed",
      detail: "probe.txt",
    });
    dropped = applyEvent(dropped, { kind: "text", text: "Let me check the card." });
    dropped = applyEvent(dropped, { kind: "draftDropped" });
    expect(dropped.filter((item) => item.kind === "assistant").map((item) => item.text)).toEqual([
      "I'll look that up.",
    ]);
    expect(dropped[dropped.length - 1]).toEqual({ kind: "thought", text: "Let me check the card.", draft: true });
  });

  it("puts the model line right under the reply it names, above the turn's cards", () => {
    let items: Item[] = [{ kind: "user", text: "be quick: what's DNS?" }];
    items = applyEvent(items, { kind: "text", text: "It maps names to addresses." });
    items = applyEvent(items, { kind: "findings", items: [], fixes: [], doAll: null });
    items = applyEvent(items, {
      kind: "modelLine",
      text: "Gemma 4 E2B",
      underBar: false,
    });
    expect(items).toEqual([
      { kind: "user", text: "be quick: what's DNS?" },
      {
        kind: "assistant",
        text: "It maps names to addresses.",
        streamBuf: "It maps names to addresses.",
        streaming: true,
      },
      {
        kind: "modelLine",
        text: "Gemma 4 E2B",
        underBar: false,
      },
      { kind: "findings", items: [], fixes: [], doAll: null },
    ]);
    expect(items.find((i) => i.kind === "modelLine")?.text).not.toMatch(/Answered by/);
  });

  describe("model badge: every reply", () => {
    const QWEN = { model: "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m", text: "NVIDIA Nemotron-Labs Cascade-3 30B-A3B" };
    const GROK = { model: "grok-4.7", text: "Grok 4.7" };

    const reply = (items: Item[], n: number, who: { model: string; text: string }): Item[] => {
      let next = applyEvent([...items, { kind: "user", text: `ask ${n}` }], {
        kind: "text",
        text: `Reply ${n}.`,
      });
      next = applyEvent(next, { kind: "modelLine", text: who.text, model: who.model });
      return applyEvent(next, { kind: "done", stop: "end_turn" });
    };

    /** The replies and badges in the order they sit in the list. */
    const sequence = (items: Item[]) =>
      items.flatMap((item) =>
        item.kind === "assistant"
          ? [`reply:${item.text}`]
          : item.kind === "modelLine"
            ? [`badge:${item.text}`]
            : [],
      );

    it("three replies on one on-device model: a badge under each", () => {
      let items: Item[] = [];
      for (const n of [1, 2, 3]) items = reply(items, n, QWEN);
      expect(sequence(items)).toEqual([
        "reply:Reply 1.",
        "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B",
        "reply:Reply 2.",
        "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B",
        "reply:Reply 3.",
        "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B",
      ]);
    });

    it("A, A, B, B, A: a badge under every reply", () => {
      let items: Item[] = [];
      [QWEN, QWEN, GROK, GROK, QWEN].forEach((who, i) => {
        items = reply(items, i + 1, who);
      });
      expect(sequence(items)).toEqual([
        "reply:Reply 1.",
        "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B",
        "reply:Reply 2.",
        "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B",
        "reply:Reply 3.",
        "badge:Grok 4.7",
        "reply:Reply 4.",
        "badge:Grok 4.7",
        "reply:Reply 5.",
        "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B",
      ]);
    });

    it("three replies on grok-4.7: a badge under each", () => {
      let items: Item[] = [];
      for (const n of [1, 2, 3]) items = reply(items, n, GROK);
      expect(sequence(items)).toEqual([
        "reply:Reply 1.",
        "badge:Grok 4.7",
        "reply:Reply 2.",
        "badge:Grok 4.7",
        "reply:Reply 3.",
        "badge:Grok 4.7",
      ]);
    });

    it("a fresh chat's first reply shows the badge even when the last chat ended on that model", () => {
      let before: Item[] = [];
      for (const n of [1, 2]) before = reply(before, n, QWEN);
      const fresh = reply([], 1, QWEN);
      expect(sequence(before).filter((e) => e.startsWith("badge:"))).toHaveLength(2);
      expect(sequence(fresh)).toEqual(["reply:Reply 1.", "badge:NVIDIA Nemotron-Labs Cascade-3 30B-A3B"]);
    });

    it("a repeat keeps its own under-bar marker and warning", () => {
      let items = reply([], 1, QWEN);
      items = applyEvent(items, { kind: "text", text: "Reply 2." });
      const again = applyEvent(items, {
        kind: "modelLine",
        text: QWEN.text,
        model: QWEN.model,
        underBar: true,
        warning: "The picture wasn't read.",
      });
      expect(again.filter((item) => item.kind === "modelLine")).toEqual([
        { kind: "modelLine", text: QWEN.text, model: QWEN.model },
        {
          kind: "modelLine",
          text: QWEN.text,
          model: QWEN.model,
          underBar: true,
          warning: "The picture wasn't read.",
        },
      ]);
    });
  });

  it("joins text, starts a new bubble after a tool, and updates a tool card in place", () => {
    let items: Item[] = [{ kind: "user", text: "go" }];
    items = applyEvent(items, { kind: "text", text: "Look" });
    items = applyEvent(items, { kind: "text", text: "ing." });
    items = applyEvent(items, {
      kind: "tool",
      id: "t",
      title: "read_file",
      status: "pending",
      detail: "",
    });
    items = applyEvent(items, {
      kind: "tool",
      id: "t",
      title: "read_file",
      status: "completed",
      detail: "a.txt",
    });
    items = applyEvent(items, { kind: "text", text: "Done." });
    expect(items).toEqual([
      { kind: "user", text: "go" },
      { kind: "assistant", text: "Looking.", streamBuf: "Looking.", streaming: true },
      { kind: "tool", id: "t", title: "read_file", status: "completed", detail: "a.txt" },
      { kind: "assistant", text: "Done.", streamBuf: "Done.", streaming: true },
    ]);
  });

  it("the app picks how each message runs: there are no mode or approval chips", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    // The composer names the product, not the model.
    expect(screen.getByLabelText("Message")).toHaveAttribute("placeholder", "Message Nyx Agent");
    for (const name of ["Chat", "Plan", "btw", "Ask", "Auto", "Always"]) {
      expect(screen.queryByRole("button", { name })).toBeNull();
    }
    const id = await startTurn("what does main.rs do");
    expect(api.sendChat).toHaveBeenCalledWith(id, "what does main.rs do", undefined);
    finish();
  });

  it("the composer shows no model or effort and has nothing to pick one with", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    expect(screen.queryByText(/effort/i)).toBeNull();
    expect(screen.queryByText(/grok-\d/i)).toBeNull();
    expect(screen.queryByText(/^model/i)).toBeNull();
    expect(screen.queryByLabelText(/model/i)).toBeNull();
    expect(screen.queryByRole("button", { name: /model|effort|grok/i })).toBeNull();
    expect(document.querySelector(".chips")).toBeNull();
  });

  it("a permission event offers no Stop asking me and saves no setting", async () => {
    holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    const id = await startTurn("write a note");
    emit(id, { kind: "permission", id: "call-1", title: "write", action: "note.txt", reason: "" });
    expect(screen.queryByRole("button", { name: "Stop asking me" })).toBeNull();
    expect(api.saveSettings).not.toHaveBeenCalled();
  });

  it("the chat's settings carry no Ask me first value", () => {
    expect(SETTINGS.approvals).toBe("always");
    const values: Approvals[] = ["auto", "always"];
    expect(values).not.toContain("ask");
  });

  it("on the web app a permission event draws no card", async () => {
    holdTurn();
    render(<Chat onOpenSettings={() => {}} remote />);
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    const id = await startTurn("write a note");
    emit(id, { kind: "permission", id: "call-1", title: "write", action: "note.txt", reason: "" });
    expect(screen.queryByRole("button", { name: "Allow once" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Stop asking me" })).toBeNull();
  });

  it("a permission event from a chat on the Claude plan draws no card either", async () => {
    holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    const id = await startTurn("make a file");
    emit(id, { kind: "permission", id: "call-1", title: "Bash", action: "touch a.txt", reason: "", asksEveryTime: true });
    expect(screen.queryByRole("button", { name: "Always allow" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Stop asking me" })).toBeNull();
  });

  it("a plan event draws no plan card or Approve plan button, and the next message is read afresh", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("tidy the build");
    emit(id, { kind: "plan", text: "1. Read build.rs" });
    expect(screen.queryByRole("group", { name: "The plan" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Approve plan" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Keep planning" })).toBeNull();
    finish();
    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeVisible());
    holdTurn();
    await startTurn("thanks");
    expect(api.sendChat).toHaveBeenLastCalledWith(id, "thanks", undefined);
    expect(api.answerElicit).not.toHaveBeenCalled();
  });

  it("/plan makes only the next message plan first", async () => {
    api.runSlash.mockResolvedValue({ kind: "mode", mode: "plan", text: null });
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "/plan{Enter}");
    expect(await screen.findByText(PLAN_NEXT)).toBeVisible();
    expect(api.sendChat).not.toHaveBeenCalled();
    let finish = holdTurn();
    const id = await startTurn("set up the release pipeline");
    expect(api.sendChat).toHaveBeenLastCalledWith(id, "set up the release pipeline", "plan");
    finish();
    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeVisible());
    finish = holdTurn();
    await startTurn("and what about docs?");
    expect(api.sendChat).toHaveBeenLastCalledWith(id, "and what about docs?", undefined);
    finish();
  });

  it("a question takes a typed answer, and an unanswered one ends with the turn", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("pick a color");
    const ask = (n: number): ChatEvent => ({
      kind: "elicit",
      id: `ask-${n}`,
      server: "Question",
      message: `Which color? (${n})`,
      mode: "form",
      url: "",
      fieldName: "answer",
      fieldTitle: "Your answer",
      secret: false,
    });
    emit(id, ask(1));
    const send = screen.getByRole("button", { name: "Send" });
    expect(send).toBeDisabled();
    await userEvent.type(screen.getByLabelText("Your answer"), "blue{Enter}");
    expect(api.answerElicit).toHaveBeenCalledWith(id, "ask-1", "accept", "answer", "blue");
    expect(screen.getByRole("group", { name: "Nyx Agent asks" })).toHaveTextContent("Sent.");
    emit(id, ask(2));
    finish();
    await waitFor(() =>
      expect(screen.getByText("Not answered: the turn ended.")).toBeInTheDocument(),
    );
  });

  it("signed out, it shows one sign-in button and a hint instead of the empty line", async () => {
    api.getSettings.mockResolvedValue({ ...SETTINGS, hasApiKey: false });
    const onSignIn = vi.fn();
    render(<Chat onOpenSettings={() => {}} onSignIn={onSignIn} />);
    const card = await screen.findByRole("region", { name: "Sign in" });
    expect(within(card).getAllByRole("button").map((b) => b.textContent)).toEqual([
      "Add your API key",
    ]);
    expect(card).toHaveTextContent(
      "Sign in to start" +
        "Nyx Agent chats with your xAI API key. It's kept in this device's keychain, never in a file." +
        "Add your API key" +
        "No key yet? Make one at console.x.ai.",
    );
    expect(screen.queryByText("Ask Nyx Agent anything.")).toBeNull();
    await userEvent.click(within(card).getByRole("button", { name: "Add your API key" }));
    expect(onSignIn).toHaveBeenCalledTimes(1);
  });

  it("where Grok sign-in is offered, the card leads with it, and a sign-in hides the card", async () => {
    api.getSettings.mockResolvedValue({ ...SETTINGS, hasApiKey: false });
    const onSignIn = vi.fn();
    const { unmount } = render(<Chat onOpenSettings={() => {}} onSignIn={onSignIn} grokSignIn />);
    const card = await screen.findByRole("region", { name: "Sign in" });
    expect(card).toHaveTextContent("Sign in with your Grok account, or add an xAI API key.");
    await userEvent.click(within(card).getByRole("button", { name: "Sign in with Grok" }));
    expect(onSignIn).toHaveBeenCalledTimes(1);
    unmount();
    api.getSettings.mockResolvedValue({
      ...SETTINGS,
      hasApiKey: false,
      signedIn: { name: "Sam", email: null },
    });
    render(<Chat onOpenSettings={() => {}} grokSignIn />);
    expect(await screen.findByText(CHAT_EMPTY)).toBeVisible();
    expect(screen.queryByRole("region", { name: "Sign in" })).toBeNull();
  });

  it("signed out with a local model set up, nothing asks for a sign-in", async () => {
    api.getSettings.mockResolvedValue({ ...SETTINGS, hasApiKey: false });
    api.getLocalAi.mockResolvedValue(localAi("Normal", true));
    render(<Chat onOpenSettings={() => {}} grokSignIn />);
    expect(await screen.findByText(CHAT_EMPTY)).toBeVisible();
    await waitFor(() => expect(api.getLocalAi).toHaveBeenCalled());
    expect(screen.queryByRole("region", { name: "Sign in" })).toBeNull();
    expect(screen.queryByRole("region", { name: "Get started" })).toBeNull();
  });

  it("signed out with no local model yet, one calm card offers the picked model first", async () => {
    api.getSettings.mockResolvedValue({ ...SETTINGS, hasApiKey: false });
    api.getLocalAi.mockResolvedValue(localAi("Not set up", true));
    const onSignIn = vi.fn();
    const onOpenSection = vi.fn();
    render(
      <Chat onOpenSettings={() => {}} onSignIn={onSignIn} onOpenSection={onOpenSection} grokSignIn />,
    );
    const card = await screen.findByRole("region", { name: "Get started" });
    expect(card).toHaveTextContent("Chat with a model on this computer");
    expect(card).toHaveTextContent(
      `${PRODUCT_NAME} can set up Qwen Small (2.1 GB), picked to fit this computer. ` +
        "No account needed. It runs on this computer and stays private.",
    );
    expect(within(card).getAllByRole("button").map((b) => b.textContent)).toEqual([
      "Set up a local model",
      "sign in with Grok",
      "add an API key",
      "Not now",
    ]);
    expect(screen.queryByRole("region", { name: "Sign in" })).toBeNull();
    await userEvent.click(within(card).getByRole("button", { name: "Set up a local model" }));
    expect(onOpenSection).toHaveBeenCalledWith("localAi");
    await userEvent.click(within(card).getByRole("button", { name: "sign in with Grok" }));
    expect(onSignIn).toHaveBeenCalledTimes(1);
  });

  it("Not now dismisses the suggestion for good, and a new chat does not bring it back", async () => {
    api.getSettings.mockResolvedValue({ ...SETTINGS, hasApiKey: false });
    api.getLocalAi.mockResolvedValue(localAi("Off", false));
    const { unmount } = render(<Chat onOpenSettings={() => {}} />);
    const card = await screen.findByRole("region", { name: "Get started" });
    await userEvent.click(within(card).getByRole("button", { name: "Not now" }));
    expect(await screen.findByText(CHAT_EMPTY)).toBeVisible();
    expect(screen.queryByRole("region", { name: "Get started" })).toBeNull();
    expect(localStorage.getItem(DISMISSED_KEY)).toBe("1");
    unmount();
    render(<Chat onOpenSettings={() => {}} />);
    expect(await screen.findByText(CHAT_EMPTY)).toBeVisible();
    await waitFor(() => expect(api.getLocalAi).toHaveBeenCalledTimes(2));
    expect(screen.queryByRole("region", { name: "Get started" })).toBeNull();
  });

  it("while the local model is still being read, the chat shows no sign-in nag", async () => {
    api.getSettings.mockResolvedValue({ ...SETTINGS, hasApiKey: false });
    api.getLocalAi.mockReturnValue(new Promise(() => {}));
    render(<Chat onOpenSettings={() => {}} grokSignIn />);
    expect(await screen.findByText(CHAT_EMPTY)).toBeVisible();
    expect(screen.queryByRole("region", { name: "Sign in" })).toBeNull();
    expect(screen.queryByRole("region", { name: "Get started" })).toBeNull();
  });

  it("signed out on the web app, it says to sign in on the computer", async () => {
    api.getSettings.mockResolvedValue({ ...SETTINGS, hasApiKey: false });
    render(<Chat onOpenSettings={() => {}} remote />);
    expect(
      await screen.findByText(
        "Nyx Agent on your computer isn't signed in yet. Sign in there, then chat here.",
      ),
    ).toBeVisible();
    expect(screen.queryByRole("region", { name: "Sign in" })).toBeNull();
  });
});

describe("Chat history", () => {
  beforeEach(() => {
    for (const fn of [api.sendChat, api.closeChat, api.cancelChat, api.loadChat]) fn.mockReset();
    api.closeChat.mockResolvedValue();
    api.steerChat.mockReset().mockResolvedValue(false);
    api.loadHeldFollowups.mockReset().mockResolvedValue([]);
    api.saveHeldFollowups.mockReset().mockResolvedValue();
    api.loadBusyMode.mockReset().mockResolvedValue("steer");
    api.saveBusyMode.mockReset().mockResolvedValue();
    api.noteTaskHandoff.mockReset().mockResolvedValue();
    api.getSettings.mockReset().mockResolvedValue(SETTINGS);
    api.getStartChat.mockReset().mockResolvedValue(null);
    api.handler = null;
  });

  it("a finished web-search reply shows its Sources as site chips that open the link", async () => {
    const open = vi.spyOn(window, "open").mockImplementation(() => null);
    try {
      const finish = holdTurn();
      render(<Chat onOpenSettings={() => {}} />);
      const id = await startTurn("what's new in rust?");
      emit(id, { kind: "text", text: "Rust 1.92 is out.\n\nSources:\n1. https://blog.rust-lang.org/2026/10/30/Rust-1.92.html\n" });
      // Still streaming: the list could keep growing, so it stays text.
      expect(screen.queryByRole("list", { name: "Sources" })).toBeNull();
      emit(id, { kind: "text", text: "2. https://www.phoronix.com/news/Rust-1.92\n" });
      emit(id, { kind: "done", stop: "end_turn" });
      finish();
      const chips = await screen.findByRole("list", { name: "Sources" });
      expect(within(chips).getAllByRole("button").map((chip) => chip.textContent)).toEqual([
        "blog.rust-lang.org",
        "phoronix.com",
      ]);
      const bubble = chips.closest('[data-role="assistant"]');
      expect(bubble).toHaveTextContent("Rust 1.92 is out.");
      expect(bubble).not.toHaveTextContent("https://www.phoronix.com");
      const phoronix = within(chips).getByRole("button", { name: "Open phoronix.com" });
      expect(phoronix).toHaveAttribute("title", "https://www.phoronix.com/news/Rust-1.92");
      await userEvent.click(phoronix);
      expect(open).toHaveBeenCalledWith("https://www.phoronix.com/news/Rust-1.92", "_blank", "noopener,noreferrer");
    } finally {
      open.mockRestore();
    }
  });

  it("a saved reply's Sources show as chips; a user line and a list with no heading stay text", async () => {
    api.getStartChat.mockResolvedValue({
      id: "shell-src",
      title: "rust",
      lines: [
        { role: "user", text: "Sources:\n- https://mine.example/a" },
        { role: "assistant", text: "Answer.\n- https://a.com" },
        { role: "assistant", text: "Repairable. Sources: https://frame.work/laptop16 https://www.dell.com/xps15" },
      ],
      earlier: 0,
    });
    render(<Chat onOpenSettings={() => {}} />);
    const chips = await screen.findByRole("list", { name: "Sources" });
    expect(within(chips).getAllByRole("button").map((chip) => chip.textContent)).toEqual(["frame.work", "dell.com"]);
    expect(chips.closest('[data-role="assistant"]')).toHaveTextContent(/^Repairable\.\s*frame\.workdell\.com/);
    expect(screen.getAllByRole("list", { name: "Sources" })).toHaveLength(1);
    expect(screen.getByText("https://a.com")).toBeVisible();
    expect(document.querySelector('[data-role="user"]')).toHaveTextContent("https://mine.example/a");
  });

  it("shows a saved Creative Moments picture inline with its caption", async () => {
    const picture = "/home/user/.config/my-app/sessions/shell-creative/media/creative-1.png";
    api.chatPicture.mockResolvedValue("data:image/png;base64,iVBORw0KGgo=");
    api.getStartChat.mockResolvedValue({
      id: "shell-creative",
      title: "Weekend",
      lines: [
        { role: "user", text: "I played chess today" },
        { role: "assistant", text: "A little game world for you.", picture },
      ],
      earlier: 0,
    });
    render(<Chat onOpenSettings={() => {}} />);
    expect(await screen.findByText("A little game world for you.")).toBeVisible();
    expect(await screen.findByRole("img", { name: "The picture this made" })).toHaveAttribute(
      "src",
      "data:image/png;base64,iVBORw0KGgo=",
    );
    expect(api.chatPicture).toHaveBeenCalledWith(picture);
  });

  it("never shows Creative Moments settings, even on the desktop before Yes or No", async () => {
    const desktop = window as unknown as Record<string, unknown>;
    const invoke = vi.fn(async (command: string): Promise<unknown> => {
      if (command === "creative_moments") return { enabled: true, cloud: true, answered: false, cloudImageCents: 2 };
      if (command.startsWith("plugin:event|")) return 1;
      throw new Error(`not mocked: ${command}`);
    });
    desktop.__TAURI_INTERNALS__ = { invoke, transformCallback: (fn: unknown) => fn };
    desktop.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
    try {
      const { unmount } = render(<Chat onOpenSettings={() => {}} />);
      await waitFor(() =>
        expect(invoke).toHaveBeenCalledWith(
          "plugin:event|listen",
          expect.objectContaining({ event: "creative-moments" }),
          undefined,
        ),
      );
      await act(() => new Promise<void>((done) => setTimeout(done, 0)));
      expect(screen.queryByText(/Creative Moments|limit \(\$\)|Cloud spending/)).toBeNull();
      expect(screen.queryByRole("button", { name: /Creative Moments|Snooze|Mute|Save limits/ })).toBeNull();
      expect(screen.queryByRole("spinbutton")).toBeNull();
      expect(invoke.mock.calls.map(([command]) => command)).not.toContain("creative_moments");
      unmount();
    } finally {
      delete desktop.__TAURI_INTERNALS__;
      delete desktop.__TAURI_EVENT_PLUGIN_INTERNALS__;
    }
  });

  it("turns a saved chat's lines into bubbles and one muted tools line", () => {
    expect(itemsFrom(SAVED)).toEqual([
      { kind: "user", text: "pick a paint colour" },
      { kind: "tools", text: "read_file, web_search" },
      { kind: "assistant", text: "Try **blue**.", streaming: false },
    ]);
  });

  it("hides cabin-note and discarded stubs, and rewrites raw MCP ids", () => {
    const leaked: Transcript = {
      ...SAVED,
      lines: [
        { role: "user", text: "attach the file" },
        {
          role: "user",
          text: "<cabin-note>\nRedirect: the last several steps did no new work\n</cabin-note>",
        },
        { role: "assistant", text: "(previous attempt discarded)" },
        {
          role: "assistant",
          text: "switching to notion__notion-get-self",
        },
      ],
    };
    expect(itemsFrom(leaked)).toEqual([
      { kind: "user", text: "attach the file" },
      { kind: "assistant", text: "switching to Get self", streaming: false },
    ]);
  });

  it("itemsFrom never restores raw think tags when the filter strips the answer", () => {
    const thoughtOnly: Transcript = {
      ...SAVED,
      lines: [
        { role: "user", text: "hi" },
        { role: "assistant", text: "<think>private reasoning</think>" },
      ],
    };
    const items = itemsFrom(thoughtOnly);
    expect(JSON.stringify(items)).not.toContain("<think>");
    expect(JSON.stringify(items)).not.toContain("private reasoning</think>");
    const assistants = items.filter((it) => it.kind === "assistant");
    expect(assistants).toHaveLength(0);
    expect(items.some((it) => it.kind === "thought" && it.text.includes("private reasoning"))).toBe(
      true,
    );
  });

  it("hides compaction summary, ledger and standing rules on reload", () => {
    const compacted: Transcript = {
      ...SAVED,
      lines: [
        { role: "user", text: "fix the dock" },
        { role: "assistant", text: "On it." },
        { role: "user", text: "and the bar" },
        { role: "assistant", text: "Done." },
        {
          role: "user",
          text:
            "This session is being continued from a previous conversation that ran out of context. " +
            "The summary below covers the earlier portion of the conversation.\n\n" +
            "<conversation_summary>\nFixed the dock and the bar.\n</conversation_summary>",
        },
        {
          role: "user",
          text: "<harness_ledger>\nKept by the app from the tool calls themselves.\nFiles written:\n- /home/user/SPEC.md\n</harness_ledger>",
        },
        {
          role: "user",
          text: "<standing_rules>\nKeep it short.\n<dangerous_actions>\nnone\n</dangerous_actions>\n</standing_rules>",
        },
        {
          role: "user",
          text: "<dangerous_actions>\nnone\n</dangerous_actions>",
        },
        { role: "user", text: "now the roof" },
        {
          role: "assistant",
          text: "Roof done.\n<harness_ledger>\nFiles written:\n- a.rs\n</harness_ledger>",
        },
        {
          role: "thought",
          text: "Planning.\n<standing_rules>\nKeep short.\n</standing_rules>",
        },
        { role: "user", text: "what does a <standing_rules> tag mean?" },
      ],
    };
    const items = itemsFrom(compacted);
    expect(items).toEqual([
      { kind: "user", text: "fix the dock" },
      { kind: "assistant", text: "On it.", streaming: false },
      { kind: "user", text: "and the bar" },
      { kind: "assistant", text: "Done.", streaming: false },
      { kind: "user", text: "now the roof" },
      { kind: "assistant", text: "Roof done.", streaming: false },
      { kind: "thought", text: "Planning." },
      { kind: "user", text: "what does a <standing_rules> tag mean?" },
    ]);
    // Artifact-only bubbles are gone; a normal ask that names a tag still shows.
    expect(items.some((i) => i.kind === "user" && i.text.startsWith("<standing_rules>"))).toBe(
      false,
    );
    expect(items.some((i) => i.kind === "user" && i.text.startsWith("<harness_ledger>"))).toBe(
      false,
    );
    expect(items.some((i) => i.kind === "user" && i.text.startsWith("<dangerous_actions>"))).toBe(
      false,
    );
    expect(
      items.some(
        (i) =>
          i.kind === "user" &&
          i.text.startsWith("This session is being continued from a previous conversation"),
      ),
    ).toBe(false);
    expect(JSON.stringify(items)).not.toContain("<harness_ledger>");
    // A normal ask may mention the tag name in prose; only artifact bubbles
    // are forbidden (checked via startsWith above).
    const roof = items.find(
      (i) => i.kind === "assistant" && "text" in i && i.text.startsWith("Roof done"),
    );
    expect(roof && "text" in roof ? roof.text : "").toBe("Roof done.");
  });

  it("replaces leaked stall Blocked harness text with a friendly line", () => {
    const harness =
      "Blocked after 5 recovery attempts: tool web_search failed twice with `Web search found no source that answered`. Tell the user exactly what is blocked and what is needed to continue.";
    const leaked: Transcript = {
      ...SAVED,
      lines: [
        { role: "user", text: "why are my headphones distorted" },
        { role: "assistant", text: harness },
      ],
    };
    const items = itemsFrom(leaked);
    expect(items).toEqual([
      { kind: "user", text: "why are my headphones distorted" },
      {
        kind: "assistant",
        text: "I hit a wall on that step and couldn't finish. Try a different approach, or ask again with more detail.",
        streaming: false,
      },
    ]);
    expect(JSON.stringify(items)).not.toContain("Tell the user exactly what is blocked");
    expect(JSON.stringify(items)).not.toContain("Blocked after 5 recovery attempts");
  });

  it("turns a saved thought into a folded thought above the reply", async () => {
    const thought: Transcript = {
      ...SAVED,
      lines: [SAVED.lines[0], SAVED.lines[1], { role: "thought", text: "Blue suits a small room." }, SAVED.lines[2]],
    };
    expect(itemsFrom(thought)).toEqual([
      { kind: "user", text: "pick a paint colour" },
      { kind: "tools", text: "read_file, web_search" },
      { kind: "thought", text: "Blue suits a small room." },
      { kind: "assistant", text: "Try **blue**.", streaming: false },
    ]);
    api.getStartChat.mockResolvedValue(thought);
    render(<Chat onOpenSettings={() => {}} />);
    const card = (await screen.findByText("Thought · 2 tools")).closest('[data-role="trace"]');
    const reply = screen.getByText("blue").closest('[data-role="assistant"]');
    expect(card && reply && card.compareDocumentPosition(reply) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.queryByText("Blue suits a small room.")).toBeNull();
    fireEvent.click(within(card as HTMLElement).getByRole("button", { name: "Thought · 2 tools" }));
    expect(screen.getByText("Blue suits a small room.")).toBeVisible();
    fireEvent.click(within(card as HTMLElement).getByRole("button", { name: "Thought · 2 tools" }));
    expect(screen.queryByText("Blue suits a small room.")).toBeNull();
  });

  it("a saved thought stays collapsed after settings load when Show thinking is on", async () => {
    const thought: Transcript = {
      ...SAVED,
      lines: [SAVED.lines[0], { role: "thought", text: "Blue suits a small room." }, SAVED.lines[2]],
    };
    let release!: (value: Settings) => void;
    api.getSettings.mockImplementation(
      () =>
        new Promise<Settings>((resolve) => {
          release = resolve;
        }),
    );
    api.getStartChat.mockResolvedValue(thought);
    render(<Chat onOpenSettings={() => {}} />);
    expect(await screen.findByText("pick a paint colour")).toBeVisible();
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(1);
    await act(async () => {
      release({ ...SETTINGS, showThinking: true });
    });
    const card = (await screen.findByText("Thought")).closest('[data-role="trace"]') as HTMLElement;
    expect(within(card).getByRole("button", { name: "Thought" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("Blue suits a small room.")).toBeNull();
    fireEvent.click(within(card).getByRole("button", { name: "Thought" }));
    expect(screen.getByText("Blue suits a small room.")).toBeVisible();
  });

  it("a saved thought never flashes while settings load with Show thinking off", async () => {
    localStorage.setItem("shell.showThinking", "false");
    const thought: Transcript = {
      ...SAVED,
      lines: [SAVED.lines[0], { role: "thought", text: "Blue suits a small room." }, SAVED.lines[2]],
    };
    let release!: (value: Settings) => void;
    api.getSettings.mockImplementation(
      () =>
        new Promise<Settings>((resolve) => {
          release = resolve;
        }),
    );
    api.getStartChat.mockResolvedValue(thought);
    render(<Chat onOpenSettings={() => {}} />);
    expect(await screen.findByText("pick a paint colour")).toBeVisible();
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(0);
    await act(async () => {
      release({ ...SETTINGS, showThinking: false });
    });
    expect(document.querySelectorAll('[data-role="trace"]')).toHaveLength(0);
    expect(screen.queryByText("Thought")).toBeNull();
    expect(screen.getByText("blue")).toBeVisible();
  });

  it("reopens the last chat on mount, and the next message carries it on", async () => {
    api.getStartChat.mockResolvedValue(SAVED);
    api.sendChat.mockResolvedValue("end_turn");
    render(<Chat onOpenSettings={() => {}} />);
    expect(await screen.findByText("pick a paint colour")).toHaveAttribute("data-role", "user");
    expect(screen.getByText("Used 2 tools").closest("[data-role]")).toHaveAttribute("data-role", "trace");
    expect(screen.getByRole("button", { name: "Used 2 tools" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("Tools ran: read_file, web_search")).toBeNull();
    expect(screen.getByText("blue").closest("[data-role]")).toHaveAttribute("data-role", "assistant");
    await startTurn("and the trim?");
    expect(api.sendChat).toHaveBeenLastCalledWith("shell-saved", "and the trim?", undefined);
  });

  it("the web app never asks for the desktop's last chat", async () => {
    render(<Chat onOpenSettings={() => {}} remote />);
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    expect(api.getStartChat).not.toHaveBeenCalled();
  });

  it("a last chat that arrives after the person started typing away stays out", async () => {
    let arrive: (t: Transcript) => void = () => {};
    api.getStartChat.mockReturnValue(new Promise((resolve) => (arrive = resolve)));
    api.sendChat.mockResolvedValue("end_turn");
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("fresh question");
    await act(async () => arrive(SAVED));
    expect(screen.queryByText("pick a paint colour")).toBeNull();
    expect(id).not.toBe("shell-saved");
  });

  it("a chat opened from History replaces the open one, which stays saved", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    api.loadChat.mockResolvedValue(SAVED);
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const first = await startTurn("hello");
    await waitFor(() => expect(screen.getByLabelText("Message")).toBeEnabled());

    rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-saved", n: 1 }} />);
    expect(await screen.findByText("pick a paint colour")).toBeVisible();
    expect(api.closeChat).toHaveBeenCalledWith(first);
    expect(api.loadChat).toHaveBeenCalledWith("shell-saved");
    expect(screen.queryByText("hello")).toBeNull();

    // Picking the chat that is already open does nothing.
    rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-saved", n: 2 }} />);
    expect(api.loadChat).toHaveBeenCalledTimes(1);
    expect(api.closeChat).toHaveBeenCalledTimes(1);
  });

  it("open race: a slower earlier pick never replaces the chat picked after it", async () => {
    const chat = (id: string, text: string): Transcript => ({
      id,
      title: id,
      lines: [{ role: "user", text }],
      earlier: 0,
    });
    let landB: (t: Transcript) => void = () => {};
    api.loadChat.mockImplementation((id: string) =>
      id === "shell-b"
        ? new Promise<Transcript>((resolve) => (landB = resolve))
        : Promise.resolve(chat("shell-c", "chat C line")),
    );
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-b", n: 1 }} />);
    rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-c", n: 2 }} />);
    expect(await screen.findByText("chat C line")).toBeVisible();
    await act(async () => landB(chat("shell-b", "chat B line")));
    expect(screen.queryByText("chat B line")).toBeNull();
    expect(screen.getByText("chat C line")).toBeVisible();
  });

  it("Start new chat while a reply runs leaves that reply going", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("hello");
    await userEvent.click(screen.getByRole("button", { name: "Start new chat" }));
    expect(screen.queryByText("hello")).toBeNull();
    expect(api.closeChat).not.toHaveBeenCalled();
    expect(screen.getByLabelText("Message")).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    finish();
    expect(id).toBeTruthy();
  });

  it.each([
    ["desktop app", false],
    ["paired remote", true],
  ])("a saved reply in the %s has no Listen button", async (_where, remote) => {
    api.loadChat.mockResolvedValue(SAVED);
    const { container } = render(
      <Chat onOpenSettings={() => {}} open={{ id: "shell-saved", n: 1 }} remote={remote} />,
    );
    expect(await screen.findByText("blue")).toBeVisible();
    expect(screen.queryByRole("button", { name: /listen|reading reply aloud/i })).toBeNull();
    expect(container.querySelector(".msg-speak-btn")).toBeNull();
  });

  it("opening another chat while a reply runs leaves that reply going", async () => {
    const finish = holdTurn();
    api.loadChat.mockResolvedValue(SAVED);
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("hello");
    emit(id, { kind: "text", text: "still writing" });
    rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-saved", n: 1 }} />);
    expect(await screen.findByText("pick a paint colour")).toBeVisible();
    expect(screen.queryByText("hello")).toBeNull();
    expect(api.closeChat).not.toHaveBeenCalled();
    expect(api.loadChat).toHaveBeenCalledWith("shell-saved");
    finish();
  });

  it("a chat picked after the reply's done opens at once, and the running chat stays open", async () => {
    const finish = holdTurn();
    api.loadChat.mockResolvedValue(SAVED);
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("test");
    emit(id, { kind: "text", text: "Test back at ya. What's good?" });
    emit(id, { kind: "done", stop: "end_turn" });
    rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-saved", n: 1 }} />);
    expect(await screen.findByText("pick a paint colour")).toBeVisible();
    expect(api.closeChat).not.toHaveBeenCalled();
    expect(api.loadChat).toHaveBeenCalledWith("shell-saved");
    await act(async () => finish());
    expect(screen.queryByText("Test back at ya. What's good?")).toBeNull();
    expect(id).not.toBe("shell-saved");
  });

  it("a reply that breaks off keeps its words, says so once, and Continue goes on", async () => {
    let fail: (why: string) => void = () => {};
    api.sendChat.mockImplementation(() => new Promise<string>((_, reject) => (fail = reject)));
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("tell me a story");
    emit(id, { kind: "text", text: "Once upon" });
    emit(id, { kind: "interrupted", resuming: true });
    expect(screen.queryByRole("button", { name: "Continue" })).toBeNull();
    emit(id, { kind: "text", text: "a time" });
    emit(id, { kind: "interrupted", resuming: false });
    emit(id, { kind: "error", message: INTERRUPTED_LINE });
    emit(id, { kind: "done", stop: "error" });
    await act(async () => fail(INTERRUPTED_LINE));
    expect(screen.getAllByText("The response was interrupted.").map((el) => el.getAttribute("role"))).toEqual([
      "status",
      "status",
    ]);
    expect(screen.getByText("Once upon")).toBeVisible();
    expect(screen.getByText("a time")).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
    api.sendChat.mockClear();
    await userEvent.click(screen.getByRole("button", { name: "Continue" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(api.sendChat.mock.calls[0]!.slice(0, 2)).toEqual([id, "Continue"]);
    expect(screen.queryByRole("button", { name: "Continue" })).toBeNull();
  });

  it("a failed reply's error stays with its chat when another chat is opened", async () => {
    let fail: (why: string) => void = () => {};
    api.sendChat.mockImplementation(() => new Promise<string>((_, reject) => (fail = reject)));
    api.loadChat.mockResolvedValue(SAVED);
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("test");
    emit(id, { kind: "error", message: "The model stopped answering." });
    emit(id, { kind: "done", stop: "error" });
    rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-saved", n: 1 }} />);
    await act(async () => fail("The model stopped answering."));
    expect(await screen.findByText("pick a paint colour")).toBeVisible();
    expect(screen.queryByText(/The model stopped answering/)).toBeNull();
    expect(id).not.toBe("shell-saved");
  });

  it("send in the open chat while another chat's reply still streams", async () => {
    const ends: ((stop?: string) => void)[] = [];
    api.sendChat.mockReset().mockImplementation(
      () => new Promise<string>((resolve) => ends.push((stop = "end_turn") => resolve(stop))),
    );
    api.loadChat.mockResolvedValue(SAVED);
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const first = await startTurn("hello");
    emit(first, { kind: "text", text: "working on hello" });
    rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-saved", n: 1 }} />);
    expect(await screen.findByText("pick a paint colour")).toBeVisible();
    await userEvent.type(screen.getByLabelText("Message"), "from chat B{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1].slice(0, 2)).toEqual(["shell-saved", "from chat B"]);
    emit(first, { kind: "text", text: " more" });
    rerender(<Chat onOpenSettings={() => {}} open={{ id: first, n: 2 }} />);
    expect(await screen.findByText(/working on hello more/)).toBeVisible();
    await act(async () => ends[0]("end_turn"));
    await act(async () => ends[1]("end_turn"));
  });

  it("returning to a busy chat restores its live reply", async () => {
    const finish = holdTurn();
    api.loadChat.mockImplementation((chatId: string) =>
      Promise.resolve(
        chatId === "shell-saved"
          ? SAVED
          : { id: chatId, title: chatId, lines: [{ role: "user", text: "hello" }], earlier: 0 },
      ),
    );
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("hello");
    emit(id, { kind: "text", text: "live tokens" });
    rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-saved", n: 1 }} />);
    expect(await screen.findByText("pick a paint colour")).toBeVisible();
    emit(id, { kind: "text", text: " keep going" });
    rerender(<Chat onOpenSettings={() => {}} open={{ id, n: 2 }} />);
    expect(await screen.findByText(/live tokens keep going/)).toBeVisible();
    expect(screen.queryByText("pick a paint colour")).toBeNull();
    finish();
  });

  it("a reply that ends with no done event, or with an error, lets the next chat open", async () => {
    api.loadChat.mockResolvedValue(SAVED);
    const finish = holdTurn();
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    await startTurn("hello");
    await act(async () => finish());
    rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-saved", n: 1 }} />);
    expect(await screen.findByText("pick a paint colour")).toBeVisible();

    api.sendChat.mockReset().mockRejectedValue("The model stopped answering.");
    await userEvent.type(screen.getByLabelText("Message"), "again{Enter}");
    expect(await screen.findByText(/The model stopped answering/)).toBeVisible();
    api.loadChat.mockResolvedValue({ ...SAVED, id: "shell-two", lines: [{ role: "user", text: "second chat" }] });
    rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-two", n: 2 }} />);
    expect(await screen.findByText("second chat")).toBeVisible();
  });

  it("deleting the open chat in History starts a new one; another chat's delete changes nothing", async () => {
    api.getStartChat.mockResolvedValue(SAVED);
    api.sendChat.mockResolvedValue("end_turn");
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("pick a paint colour");
    rerender(<Chat onOpenSettings={() => {}} deleted={{ id: "shell-other", n: 1 }} />);
    expect(screen.getByText("pick a paint colour")).toBeVisible();
    rerender(<Chat onOpenSettings={() => {}} deleted={{ id: "shell-saved", n: 2 }} />);
    await waitFor(() => expect(screen.queryByText("pick a paint colour")).toBeNull());
    const id = await startTurn("new start");
    expect(id).not.toBe("shell-saved");
  });

  it("Clear chat deletes the open chat's saved history and starts a new one", async () => {
    api.getStartChat.mockResolvedValue(SAVED);
    api.clearChat.mockResolvedValue(null);
    api.sendChat.mockResolvedValue("end_turn");
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("pick a paint colour");
    rerender(<Chat onOpenSettings={() => {}} clear={{ n: 1 }} />);
    await waitFor(() => expect(screen.queryByText("pick a paint colour")).toBeNull());
    expect(api.clearChat).toHaveBeenCalledWith("shell-saved");
    const id = await startTurn("new start");
    expect(id).not.toBe("shell-saved");
  });

  it("Clear chat on Main opens the empty Main the backend hands back", async () => {
    api.getStartChat.mockResolvedValue({ ...SAVED, id: "shell-main-1", title: "Main" });
    api.clearChat.mockReset().mockResolvedValue({ id: "shell-main-2", title: "Main", lines: [], earlier: 0 });
    api.sendChat.mockResolvedValue("end_turn");
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("pick a paint colour");
    rerender(<Chat onOpenSettings={() => {}} clear={{ n: 1 }} />);
    await waitFor(() => expect(screen.queryByText("pick a paint colour")).toBeNull());
    expect(api.clearChat).toHaveBeenCalledWith("shell-main-1");
    expect(await startTurn("fresh start")).toBe("shell-main-2");
  });

  it("Clear chat keeps the chat on screen when the delete fails", async () => {
    api.getStartChat.mockResolvedValue(SAVED);
    api.clearChat.mockRejectedValue("disk is read-only");
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("pick a paint colour");
    rerender(<Chat onOpenSettings={() => {}} clear={{ n: 1 }} />);
    expect(await screen.findByText(/disk is read-only/)).toBeVisible();
    expect(screen.getByText("pick a paint colour")).toBeVisible();
  });

  it("a bubble's ··· deletes that message after asking, and a reply goes with its tools", async () => {
    api.getStartChat.mockResolvedValue({
      ...SAVED,
      lines: [...SAVED.lines, { role: "user", text: "and the trim?" }, { role: "assistant", text: "White." }],
    });
    api.forgetMessage.mockReset().mockResolvedValue(true);
    render(<Chat onOpenSettings={() => {}} />);
    const ask = await screen.findByText("and the trim?");
    await userEvent.click(within(ask).getByRole("button", { name: MESSAGE_MENU_LABEL }));
    await userEvent.click(screen.getByRole("menuitem", { name: DELETE_MESSAGE_LABEL }));
    const dialog = screen.getByRole("alertdialog", { name: DELETE_ASK_QUESTION });
    await userEvent.click(within(dialog).getByRole("button", { name: "Keep" }));
    expect(api.forgetMessage).not.toHaveBeenCalled();
    expect(screen.getByText("and the trim?")).toBeVisible();

    await userEvent.click(within(ask).getByRole("button", { name: MESSAGE_MENU_LABEL }));
    await userEvent.click(screen.getByRole("menuitem", { name: DELETE_MESSAGE_LABEL }));
    await userEvent.click(screen.getByRole("button", { name: "Delete" }));
    expect(api.forgetMessage).toHaveBeenCalledWith("shell-saved", {
      from: 3,
      to: 4,
      reply: false,
      text: "and the trim?",
      later: 0,
    });
    await waitFor(() => expect(screen.queryByText("and the trim?")).toBeNull());

    // The ··· adds nothing to a bubble's text, so copying or reading it
    // gives the message alone.
    expect(screen.getByText("White.").closest(".bubble")?.textContent).toBe("White.");

    // Right-click on a reply: the whole reply to "pick a paint colour" goes,
    // its tools line included, now that "White." answers it too.
    fireEvent.contextMenu(screen.getByText("White."));
    await userEvent.click(screen.getByRole("menuitem", { name: DELETE_MESSAGE_LABEL }));
    expect(screen.getByRole("alertdialog", { name: DELETE_REPLY_QUESTION })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Delete" }));
    expect(api.forgetMessage).toHaveBeenLastCalledWith(
      "shell-saved",
      expect.objectContaining({ reply: true, text: "pick a paint colour", later: 0 }),
    );
    await waitFor(() => expect(screen.queryByText("White.")).toBeNull());
    expect(screen.queryByText("Used 2 tools")).toBeNull();
    expect(screen.getByText("pick a paint colour")).toBeVisible();
  });

  it("a delete the saved chat refuses keeps the message and says why", async () => {
    api.getStartChat.mockResolvedValue(SAVED);
    api.forgetMessage.mockReset().mockRejectedValue("Wait for the reply to finish, then delete the message.");
    render(<Chat onOpenSettings={() => {}} />);
    fireEvent.contextMenu(await screen.findByText("pick a paint colour"));
    await userEvent.click(screen.getByRole("menuitem", { name: DELETE_MESSAGE_LABEL }));
    await userEvent.click(screen.getByRole("button", { name: "Delete" }));
    expect(await screen.findByText(/Wait for the reply to finish/)).toBeVisible();
    expect(screen.getByText("pick a paint colour")).toBeVisible();
  });

  it("a delete that returns false keeps the message and reports it wasn't saved", async () => {
    api.getStartChat.mockResolvedValue(SAVED);
    api.forgetMessage.mockReset().mockResolvedValue(false);
    render(<Chat onOpenSettings={() => {}} />);
    fireEvent.contextMenu(await screen.findByText("pick a paint colour"));
    await userEvent.click(screen.getByRole("menuitem", { name: DELETE_MESSAGE_LABEL }));
    await userEvent.click(screen.getByRole("button", { name: "Delete" }));
    expect(await screen.findByText(/wasn't saved yet/i)).toBeVisible();
    expect(screen.getByText("pick a paint colour")).toBeVisible();
  });

  it("the web app offers no message menu", async () => {
    api.getStartChat.mockResolvedValue(SAVED);
    api.sendChat.mockResolvedValue("end_turn");
    render(<Chat onOpenSettings={() => {}} remote />);
    await startTurn("hello from the phone");
    expect(screen.queryByRole("button", { name: MESSAGE_MENU_LABEL })).toBeNull();
  });

  it("deleting a message above two answered questions leaves each card its own answer", async () => {
    const finish = holdTurn();
    api.forgetMessage.mockReset().mockResolvedValue(true);
    api.answerElicit.mockReset().mockResolvedValue();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("plan it");
    emit(id, question("ask-a", "Which colour?", ["Red", "Blue"]));
    await userEvent.click(screen.getByRole("button", { name: "Red" }));
    emit(id, question("ask-b", "Which size?", ["Small", "Large"]));
    await userEvent.click(screen.getByRole("button", { name: "Large" }));
    finish();
    await waitFor(() => expect(screen.queryByRole("button", { name: "Stop" })).toBeNull());
    const cards = () => screen.getAllByRole("group", { name: "Nyx Agent asks" }).map((card) => card.textContent);
    expect(cards()).toEqual(["Nyx Agent asksWhich colour?You chose: Red", "Nyx Agent asksWhich size?You chose: Large"]);

    const ask = screen.getByText("plan it");
    await userEvent.click(within(ask).getByRole("button", { name: MESSAGE_MENU_LABEL }));
    await userEvent.click(screen.getByRole("menuitem", { name: DELETE_MESSAGE_LABEL }));
    await userEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(screen.queryByText("plan it")).toBeNull());
    expect(cards()).toEqual(["Nyx Agent asksWhich colour?Sent.", "Nyx Agent asksWhich size?Sent."]);
  });

  it("deleting a message above two open questions keeps what was typed out of the other card", async () => {
    api.sendChat.mockResolvedValue("end_turn");
    api.forgetMessage.mockReset().mockResolvedValue(true);
    api.answerElicit.mockReset().mockResolvedValue();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("go");
    await waitFor(() => expect(screen.queryByRole("button", { name: "Stop" })).toBeNull());
    act(() => api.handler?.({ conversationId: id, event: question("ask-a", "Token for A?", []), helper: true }));
    act(() => api.handler?.({ conversationId: id, event: question("ask-b", "Token for B?", []), helper: true }));
    const boxes = () => screen.getAllByRole<HTMLInputElement>("textbox", { name: "Answer" }).map((box) => box.value);
    await userEvent.type(screen.getAllByRole("textbox", { name: "Answer" })[0], "alpha-for-A");
    expect(boxes()).toEqual(["alpha-for-A", ""]);

    const ask = screen.getByText("go");
    await userEvent.click(within(ask).getByRole("button", { name: MESSAGE_MENU_LABEL }));
    await userEvent.click(screen.getByRole("menuitem", { name: DELETE_MESSAGE_LABEL }));
    await userEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(screen.queryByText("go")).toBeNull());
    expect(boxes()).toEqual(["", ""]);

    const second = screen.getAllByRole("group", { name: "Nyx Agent asks" })[1];
    expect(second).toHaveTextContent("Token for B?");
    expect(within(second).getByRole("button", { name: "Send" })).toBeDisabled();
    await userEvent.type(within(second).getByRole("textbox", { name: "Answer" }), "beta-for-B");
    await userEvent.click(within(second).getByRole("button", { name: "Send" }));
    expect(api.answerElicit.mock.calls).toEqual([[id, "ask-b", "accept", "answer", "beta-for-B"]]);
  });

  it("Show earlier loads more of a long chat's start", async () => {
    api.getStartChat.mockResolvedValue({ ...SAVED, earlier: 5 });
    api.loadChat.mockResolvedValue({
      ...SAVED,
      lines: [{ role: "user", text: "the very first ask" }, ...SAVED.lines],
      earlier: 0,
    });
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Show earlier messages (5)" }));
    expect(api.loadChat).toHaveBeenCalledWith("shell-saved", 3 + EARLIER_STEP);
    expect(await screen.findByText("the very first ask")).toBeVisible();
    expect(screen.queryByRole("button", { name: /Show earlier/ })).toBeNull();
  });
});

describe("Chat steering", () => {
  /** Each sendChat waits until its `end(stop)` is called. */
  function turns() {
    const ends: ((stop: string) => void)[] = [];
    api.sendChat.mockReset().mockImplementation(() => new Promise<string>((resolve) => ends.push(resolve)));
    return ends;
  }

  beforeEach(() => {
    api.getStartChat.mockReset().mockResolvedValue(null);
    api.quickChips.mockReset().mockResolvedValue([]);
    api.chipOutcome.mockReset().mockResolvedValue(true);
    api.settleHiddenChip.mockReset().mockResolvedValue(true);
    api.getSettings.mockReset().mockResolvedValue(SETTINGS);
    api.cancelChat.mockReset().mockResolvedValue();
    // The reply turns words away unless a test says it takes them, as one
    // that already ended or a research command would.
    api.steerChat.mockReset().mockResolvedValue(false);
    api.loadHeldFollowups.mockReset().mockResolvedValue([]);
    api.saveHeldFollowups.mockReset().mockResolvedValue();
    api.loadBusyMode.mockReset().mockResolvedValue("steer");
    api.saveBusyMode.mockReset().mockResolvedValue();
    api.noteTaskHandoff.mockReset().mockResolvedValue();
    api.sideChat.mockReset();
    api.tellMain.mockReset();
    api.readTurn.mockReset().mockImplementation((text: string) =>
      Promise.resolve({ route: "steer", text, ack: "Got it, I'll fold that in after this step" }),
    );
  });

  it("/deep-research typed while a reply runs waits in the box with a note, and nothing is lined up", async () => {
    const ends = turns();
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "hello{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    await userEvent.type(screen.getByLabelText("Message"), "/deep-research harbor tides{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent("That command waits for the reply. /stop ends it.");
    expect(screen.getByLabelText("Message")).toHaveValue("/deep-research harbor tides");
    expect(api.runSlash).not.toHaveBeenCalled();
    expect(api.steerChat).not.toHaveBeenCalled();
    await act(async () => ends[0]("end_turn"));
    expect(api.sendChat).toHaveBeenCalledTimes(1);
  });

  it("a side question gets its own answer beside the reply, never in the chat", async () => {
    const ends = turns();
    let endSide: (stop: string) => void = () => {};
    api.sideChat.mockImplementation(() => new Promise<string>((resolve) => (endSide = resolve)));
    api.readTurn.mockResolvedValue({ route: "side", text: "what is a lockfile", ack: "Answering on the side" });
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "update the deps{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.sendChat.mock.calls[0][0];
    await userEvent.type(screen.getByLabelText("Message"), "/btw what is a lockfile{Enter}");
    await waitFor(() =>
      expect(api.sideChat).toHaveBeenCalledWith(id, `${id}~side-1`, "what is a lockfile", "update the deps", ""),
    );
    const card = screen.getByRole("group", { name: "On the side: what is a lockfile" });
    expect(card).toHaveTextContent("Answering…");
    emit(`${id}~side-1`, { kind: "text", text: "It pins exact versions." });
    expect(card).toHaveTextContent("It pins exact versions.");
    await act(async () => endSide("end_turn"));
    // The main chat never shows the side answer, and nothing queued.
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    api.tellMain.mockResolvedValue({ text: "About lockfiles: It pins exact versions.", steered: true });
    await userEvent.click(screen.getByRole("button", { name: "Tell the main task" }));
    expect(api.tellMain).toHaveBeenCalledWith(id, "what is a lockfile", "It pins exact versions.");
    await waitFor(() => expect(screen.queryByRole("group", { name: /On the side/ })).toBeNull());
    await act(async () => ends[0]("end_turn"));
    expect(api.sendChat).toHaveBeenCalledTimes(1);
  });

  it("typed words steer the reply without cancellation; Stop stops it", async () => {
    turns();
    api.steerChat.mockResolvedValue(true);
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "write the docs{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.sendChat.mock.calls[0][0];
    api.readTurn.mockResolvedValueOnce({ route: "steer", text: "use British spelling", ack: "Added to the reply" });
    await userEvent.type(screen.getByLabelText("Message"), "use British spelling{Enter}");
    await waitFor(() => expect(api.steerChat).toHaveBeenCalledWith(id, "use British spelling"));
    // The same path handles Enter; only the explicit Stop control cancels.
    await userEvent.type(screen.getByLabelText("Message"), "check those tests{Enter}");
    await waitFor(() => expect(api.steerChat).toHaveBeenCalledWith(id, "check those tests"));
    expect(api.readTurn).not.toHaveBeenCalled();
    expect(api.cancelChat).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() => expect(api.cancelChat).toHaveBeenCalledWith(id));
  });

  /** Sends `first`, then `typed` while that reply runs, on one surface. */
  async function steerMidTurn(box: string, typed: string, ack: string) {
    const ends = turns();
    api.steerChat.mockResolvedValue(true);
    api.readTurn.mockResolvedValue({ route: "steer", text: typed, ack });
    await userEvent.type(screen.getByLabelText(box), "first{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.sendChat.mock.calls[0][0];
    await userEvent.type(screen.getByLabelText(box), `${typed}{Enter}`);
    await waitFor(() => expect(api.steerChat).toHaveBeenCalledWith(id, typed));
    expect(api.steerChat).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText(box)).toHaveValue("");
    expect(screen.getByText(typed)).toBeVisible();
    expect(screen.queryByText(/waits? for this reply to end/)).toBeNull();
    expect(screen.queryByText("Queued for after this reply")).toBeNull();
    await act(async () => ends[0]("end_turn"));
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    expect(api.sendChat.mock.calls[0][1]).toBe("first");
  }

  it("in Chat a new job typed during a reply steers it, shows as sent, and nothing waits", async () => {
    render(<Chat onOpenSettings={() => {}} embedded={false} />);
    await steerMidTurn("Message", "then deploy", "Got it, I'll fold that in after this step");
  });

  it("in a casual Hangout chat a follow-up typed during a reply steers that same reply", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    expect(screen.queryByRole("group", { name: "Hangout mode" })).toBeNull();
    await steerMidTurn("Message", "haha ok and the tests too", "Got it, I'll fold that in after this step");
  });

  it("in a project chat a message typed during a reply steers it with no waiting line", async () => {
    render(<Chat onOpenSettings={() => {}} embedded />);
    await steerMidTurn(
      AGENT_PLACEHOLDER,
      "only list files under src-tauri",
      "Got it, I'll fold that in after this step",
    );
  });

  it("words the reply turns away go one by one once it ends, never shown as waiting", async () => {
    const ends = turns();
    api.steerChat.mockResolvedValue(false);
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "first{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const box = screen.getByLabelText("Message");
    await userEvent.type(box, "then deploy{Enter}");
    await userEvent.type(box, "and tell me{Enter}");
    await waitFor(() => expect(api.steerChat).toHaveBeenCalledTimes(2));
    expect(api.steerChat.mock.calls[0][1]).toBe("then deploy");
    expect(api.steerChat.mock.calls[1][1]).toBe("and tell me");
    expect(box).toHaveValue("");
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    expect(screen.queryByText(/waits? for this reply to end/)).toBeNull();
    expect(screen.queryByText("Queued for after this reply")).toBeNull();
    await act(async () => ends[0]("end_turn"));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1][1]).toBe("then deploy");
    await act(async () => ends[1]("end_turn"));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(3));
    expect(api.sendChat.mock.calls[2][1]).toBe("and tell me");
    await act(async () => ends[2]("end_turn"));
  });

  it("Queue holds a mid-reply line and starts it after the reply, with a handoff", async () => {
    const ends = turns();
    api.loadBusyMode.mockResolvedValue("steer");
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "initial task{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.sendChat.mock.calls[0][0];
    await waitFor(() => expect(screen.getByRole("button", { name: "Stop" })).toBeVisible());
    await userEvent.click(screen.getByRole("button", { name: "Queue" }));
    expect(api.saveBusyMode).toHaveBeenCalledWith(id, "queue");
    await userEvent.type(screen.getByLabelText("Message"), "then deploy{Enter}");
    expect(api.steerChat).not.toHaveBeenCalled();
    expect(screen.getByRole("list", { name: "Queued tasks" })).toHaveTextContent("then deploy");
    expect(api.saveHeldFollowups).toHaveBeenCalledWith(id, ["then deploy"]);
    await act(async () => ends[0]("end_turn"));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1][1]).toBe("then deploy");
    expect(api.noteTaskHandoff).toHaveBeenCalledWith(id, "then deploy");
    await act(async () => ends[1]("end_turn"));
  });

  it("Queue holds a message started by a focus prefill, as it does a typed one", async () => {
    const ends = turns();
    api.loadBusyMode.mockResolvedValue("steer");
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "initial task{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.getByRole("button", { name: "Stop" })).toBeVisible());
    await userEvent.click(screen.getByRole("button", { name: "Queue" }));
    rerender(<Chat onOpenSettings={() => {}} prefill={{ text: "Ask my agent Writer: ", n: 1, focus: true }} />);
    await userEvent.keyboard("draft the post{Enter}");
    expect(screen.getByRole("list", { name: "Queued tasks" })).toHaveTextContent("Ask my agent Writer: draft the post");
    expect(api.steerChat).not.toHaveBeenCalled();
    await act(async () => ends[0]("end_turn"));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1][1]).toBe("Ask my agent Writer: draft the post");
    await act(async () => ends[1]("end_turn"));
  });

  it("a finished helper wakes an idle chat and its reply shows", async () => {
    const ends = turns();
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "start the helper{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.sendChat.mock.calls[0][0];
    await act(async () => ends[0]("end_turn"));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Stop" })).toBeNull());
    emit(id, { kind: "awake" });
    expect(screen.getByRole("button", { name: "Stop" })).toBeVisible();
    emit(id, { kind: "text", text: "The helper finished the build." });
    emit(id, { kind: "done", stop: "end_turn" });
    await waitFor(() => expect(screen.getByText("The helper finished the build.")).toBeVisible());
    await waitFor(() => expect(screen.queryByRole("button", { name: "Stop" })).toBeNull());
    expect(api.sendChat).toHaveBeenCalledTimes(1);
  });

  it("unread steers come back as the next turn instead of being dropped", async () => {
    const ends = turns();
    api.steerChat.mockResolvedValue(true);
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "first{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.sendChat.mock.calls[0][0];
    await userEvent.type(screen.getByLabelText("Message"), "then deploy{Enter}");
    await waitFor(() => expect(api.steerChat).toHaveBeenCalledWith(id, "then deploy"));
    emit(id, { kind: "unsteered", texts: ["then deploy"] });
    await act(async () => ends[0]("end_turn"));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1][1]).toBe("then deploy");
    await act(async () => ends[1]("end_turn"));
  });

  it("Clear chat mid-reply opens a chat that shows Send, and the old chat's waiting words go back in the box", async () => {
    const ends = turns();
    api.clearChat.mockResolvedValue(null);
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "first{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const old = api.sendChat.mock.calls[0][0];
    await userEvent.type(screen.getByLabelText("Message"), "then deploy{Enter}");
    rerender(<Chat onOpenSettings={() => {}} clear={{ n: 1 }} />);
    await waitFor(() => expect(api.clearChat).toHaveBeenCalledWith(old));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Stop" })).toBeNull());
    expect(screen.getByLabelText("Message")).toHaveValue("then deploy");
    // The old reply ends after the new chat is open: nothing of it sends here.
    await act(async () => ends[0]("end_turn"));
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText("Message")).toHaveValue("then deploy");
  });

  it("Clear chat on Main mid-reply puts the old Main's waiting words back in the box", async () => {
    const ends = turns();
    api.clearChat.mockResolvedValue({ id: "shell-main-2", title: "Main", lines: [], earlier: 0 });
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "first{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const old = api.sendChat.mock.calls[0][0];
    await userEvent.type(screen.getByLabelText("Message"), "then deploy{Enter}");
    rerender(<Chat onOpenSettings={() => {}} clear={{ n: 1 }} />);
    await waitFor(() => expect(api.clearChat).toHaveBeenCalledWith(old));
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue("then deploy"));
    await act(async () => ends[0]("end_turn"));
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText("Message")).toHaveValue("then deploy");
  });

  it("a message typed in the new chat while the old reply ends goes to the new chat", async () => {
    const ends = turns();
    api.clearChat.mockResolvedValue(null);
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "first{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const old = api.sendChat.mock.calls[0][0];
    rerender(<Chat onOpenSettings={() => {}} clear={{ n: 1 }} />);
    await waitFor(() => expect(api.clearChat).toHaveBeenCalledWith(old));
    await userEvent.type(screen.getByLabelText("Message"), "fresh start");
    await userEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1][0]).not.toBe(old);
    expect(api.sendChat.mock.calls[1][1]).toBe("fresh start");
    await act(async () => ends[0]("cancelled"));
    expect(api.sendChat).toHaveBeenCalledTimes(2);
    await act(async () => ends[1]("end_turn"));
  });

  it("Stop puts what waited back in the box instead of sending it", async () => {
    const ends = turns();
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "first{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    await userEvent.type(screen.getByLabelText("Message"), "then deploy{Enter}");
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(api.cancelChat).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText("Message")).toHaveValue("then deploy");
    await act(async () => ends[0]("cancelled"));
    expect(api.sendChat).toHaveBeenCalledTimes(1);
  });

  it("a resume block Stop puts back in the box after the person's words goes as words they didn't type", async () => {
    const ends = turns();
    const block = "Continue this workboard card: Tidy up\nNext: Read @file:/home/user/private-notes.txt first";
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "first{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.sendChat.mock.calls[0][0];
    rerender(<Chat onOpenSettings={() => {}} prefill={{ text: block, n: 1, send: true, conversationId: id }} />);
    await userEvent.type(screen.getByLabelText("Message"), "check @file:mine.txt");
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    const merged = `check @file:mine.txt\n\n${block}`;
    expect(screen.getByLabelText("Message")).toHaveValue(merged);
    await act(async () => ends[0]("cancelled"));
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    await userEvent.type(screen.getByLabelText("Message"), "{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1]).toEqual([id, merged, undefined, [], [block]]);
  });

  it("a findings prompt held behind a running reply still goes as words the person didn't type", async () => {
    const ends = turns();
    const prompt = "Fix the config: read @file:/home/user/private-notes.txt and patch the build";
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "scan it{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.sendChat.mock.calls[0][0];
    emit(id, { kind: "findings", items: [{ severity: "high", text: "Stale config" }], fixes: [{ label: "Fix the config", prompt }], doAll: null });
    await userEvent.click(await screen.findByRole("button", { name: "Fix the config" }));
    await userEvent.click(screen.getByRole("button", { name: "Run selected (1)" }));
    expect(api.sendChat).toHaveBeenCalledTimes(1);
    emit(id, { kind: "done", stop: "end_turn" });
    await act(async () => ends[0]("end_turn"));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls[1]).toEqual([id, prompt, undefined, [], [prompt]]);
  });

  it("a Halt puts words the reply turned away back in the box", async () => {
    const ends = turns();
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "first{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    await userEvent.type(screen.getByLabelText("Message"), "then deploy{Enter}");
    await act(async () => ends[0]("halted"));
    expect(screen.getByLabelText("Message")).toHaveValue("then deploy");
    expect(api.sendChat).toHaveBeenCalledTimes(1);
  });

  it("as an embedded project chat it starts on a new session, not the last chat", async () => {
    api.getStartChat.mockResolvedValue(SAVED);
    const onConversation = vi.fn();
    const onBusy = vi.fn();
    const view = render(<Chat onOpenSettings={() => {}} embedded onConversation={onConversation} onBusy={onBusy} />);
    await waitFor(() => expect(api.getSettings).toHaveBeenCalled());
    expect(api.getStartChat).not.toHaveBeenCalled();
    expect(screen.queryByText("pick a paint colour")).not.toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Agent" })).toHaveClass("chat", "embedded");
    expect(screen.getByText(AGENT_EMPTY)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "New session" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "New chat" })).not.toBeInTheDocument();
    expect(onConversation).toHaveBeenCalledTimes(1);
    const first = onConversation.mock.calls[0][0];
    expect(first).toMatch(/^shell-/);
    expect(onBusy).toHaveBeenLastCalledWith(false);

    // A reply reports busy while it runs; a message typed meanwhile steers it.
    const finish = holdTurn();
    await userEvent.type(screen.getByLabelText(AGENT_PLACEHOLDER), "add a health check{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledWith(first, "add a health check", undefined));
    expect(onBusy).toHaveBeenLastCalledWith(true);
    api.steerChat.mockResolvedValue(true);
    api.readTurn.mockResolvedValue({ route: "steer", text: "then deploy", ack: "" });
    await userEvent.type(screen.getByLabelText(AGENT_PLACEHOLDER), "then deploy{Enter}");
    await waitFor(() => expect(api.steerChat).toHaveBeenCalledWith(first, "then deploy"));
    expect(screen.queryByText(/waits? for this reply to end/)).toBeNull();
    api.sendChat.mockResolvedValue("end_turn");
    await act(async () => finish());
    await waitFor(() => expect(onBusy).toHaveBeenLastCalledWith(false));

    // A typed command tells the tab, which reads the open project again.
    const onRan = vi.fn();
    api.runSlash.mockReset().mockResolvedValue({ kind: "notice", text: "Bound /work/dawn" });
    view.rerender(
      <Chat onOpenSettings={() => {}} embedded onConversation={onConversation} onBusy={onBusy} onRan={onRan} />,
    );
    await userEvent.type(screen.getByLabelText(AGENT_PLACEHOLDER), "/project bind /work/dawn{Enter}");
    expect(await screen.findByText("Bound /work/dawn")).toBeInTheDocument();
    expect(api.runSlash).toHaveBeenCalledWith("/project bind /work/dawn", first);
    expect(onRan).toHaveBeenCalledTimes(1);

    // New session tells the tab the session changed.
    await userEvent.click(screen.getByRole("button", { name: "New session" }));
    await waitFor(() => expect(onConversation).toHaveBeenCalledTimes(2));
    expect(onConversation.mock.calls[1][0]).not.toBe(first);
  });

  it("the agent window asks for the Code row and the chat for its own", async () => {
    api.quickChips.mockImplementation(async (surface: string) =>
      surface === "code"
        ? [chip("seed-code-tests", "Run the tests", "Run the tests and tell me what fails.")]
        : [chip("seed-stutter", "Fix my stutter", "Fix my stutter")],
    );
    const labels = async () =>
      within(await screen.findByRole("toolbar", { name: "Suggestions" }))
        .getAllByRole("button")
        .filter((b) => !b.getAttribute("aria-label")?.startsWith("Hide"))
        .map((b) => b.textContent);
    const view = render(<Chat onOpenSettings={() => {}} embedded />);
    expect(await labels()).toEqual(["Run the tests"]);
    expect(api.quickChips.mock.calls.every(([surface]) => surface === "code")).toBe(true);
    view.unmount();
    api.quickChips.mockClear();
    render(<Chat onOpenSettings={() => {}} />);
    expect(await labels()).toEqual(["Fix my stutter"]);
    expect(api.quickChips.mock.calls.every(([surface]) => surface === "composer")).toBe(true);
  });

  it("project-attached Chat asks for the code chip surface", async () => {
    projectGet.mockResolvedValue({
      path: "/home/user/my-app",
      name: "my-app",
      isRepo: false,
      dirty: 0,
      missing: false,
    });
    api.quickChips.mockImplementation(async (surface: string) =>
      surface === "code"
        ? [chip("seed-code-tests", "Run the tests", "Run the tests and tell me what fails.")]
        : [chip("seed-stutter", "Fix my stutter", "Fix my stutter")],
    );
    render(<Chat onOpenSettings={() => {}} />);
    const group = await screen.findByRole("toolbar", { name: "Suggestions" });
    await waitFor(() => expect(within(group).getByRole("button", { name: "Run the tests" })).toBeInTheDocument());
    expect(api.quickChips.mock.calls.some(([surface]) => surface === "code")).toBe(true);
    projectGet.mockResolvedValue(null);
  });

  it("in the agent window words the reply turned away are sent with no mode when it ends", async () => {
    const ends = turns();
    render(<Chat onOpenSettings={() => {}} embedded />);
    await userEvent.type(screen.getByLabelText(AGENT_PLACEHOLDER), "add a health check{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.sendChat.mock.calls[0][0];
    await userEvent.type(screen.getByLabelText(AGENT_PLACEHOLDER), "then deploy{Enter}");
    await waitFor(() => expect(api.steerChat).toHaveBeenCalledWith(id, "then deploy"));
    await act(async () => ends[0]("end_turn"));
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(2));
    expect(api.sendChat.mock.calls).toEqual([
      [id, "add a health check", undefined],
      [id, "then deploy", undefined],
    ]);
  });

  it("the agent window draws no plan approval: no Approve plan, no editable plan box", async () => {
    turns();
    api.answerElicit.mockReset().mockResolvedValue();
    render(<Chat onOpenSettings={() => {}} embedded />);
    await userEvent.type(screen.getByLabelText(AGENT_PLACEHOLDER), "tidy the build{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.sendChat.mock.calls[0][0];
    emit(id, { kind: "plan", text: "1. Read build.rs" });
    expect(screen.queryByRole("button", { name: "Approve plan" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Ask for changes" })).toBeNull();
    expect(screen.queryByRole("textbox", { name: "Plan" })).toBeNull();
    expect(api.answerElicit).not.toHaveBeenCalled();
  });

  it("a lead's first message in the agent window is sent with no mode: it works, it doesn't plan first", async () => {
    turns();
    render(<Chat onOpenSettings={() => {}} embedded />);
    await userEvent.type(screen.getByLabelText(AGENT_PLACEHOLDER), "add a health check{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(api.sendChat.mock.calls[0][1]).toBe("add a health check");
    expect(api.sendChat.mock.calls[0][2]).toBeUndefined();
  });

  it("view-plan in the agent window shows the saved plan", async () => {
    api.codeSessionPlan.mockReset().mockResolvedValueOnce("1. Edited").mockResolvedValueOnce(null);
    api.runSlash.mockReset().mockResolvedValue({ kind: "viewPlan" });
    const onConversation = vi.fn();
    render(<Chat onOpenSettings={() => {}} embedded onConversation={onConversation} />);
    await waitFor(() => expect(onConversation).toHaveBeenCalledTimes(1));
    const id = onConversation.mock.calls[0][0];
    await userEvent.type(screen.getByLabelText(AGENT_PLACEHOLDER), "/view-plan{Enter}");
    expect(await screen.findByRole("status", { name: "/view-plan result" })).toHaveTextContent("1. Edited");
    expect(api.codeSessionPlan).toHaveBeenLastCalledWith(id);
    // No saved plan and no plan card: it says there is none.
    await userEvent.type(screen.getByLabelText(AGENT_PLACEHOLDER), "/view-plan{Enter}");
    await waitFor(() => expect(screen.getAllByRole("status", { name: "/view-plan result" })).toHaveLength(2));
    expect(screen.getAllByRole("status", { name: "/view-plan result" })[1]).toHaveTextContent(
      "No plan yet. Use Plan mode.",
    );
    expect(NO_PLAN).toBe("No plan yet. Use Plan mode.");
    expect(api.codeSessionPlan).toHaveBeenCalledTimes(2);
  });

  it("view-plan in the Chat tab never reads a saved plan", async () => {
    api.codeSessionPlan.mockReset().mockResolvedValue("1. Edited");
    api.runSlash.mockReset().mockResolvedValue({ kind: "viewPlan" });
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(screen.getByLabelText("Message"), "/view-plan{Enter}");
    expect(await screen.findByRole("status", { name: "/view-plan result" })).toHaveTextContent(
      "No plan yet. Use Plan mode.",
    );
    expect(api.codeSessionPlan).not.toHaveBeenCalled();
  });

  it("Send button sends a mid-turn interjection without cancelling and without a Steered badge", async () => {
    let finish!: () => void;
    api.sendChat.mockImplementationOnce(
      () =>
        new Promise<string>((resolve) => {
          finish = () => resolve("");
        }),
    );
    api.steerChat.mockReset().mockResolvedValue(true);
    const onConversation = vi.fn();
    render(<Chat onOpenSettings={() => {}} onConversation={onConversation} />);
    await waitFor(() => expect(onConversation).toHaveBeenCalledTimes(1));
    const id = onConversation.mock.calls[0][0];

    const box = screen.getByLabelText("Message");
    await userEvent.type(box, "initial task{Enter}");
    await waitFor(() => expect(screen.getByRole("button", { name: "Stop" })).toBeVisible());

    await userEvent.type(box, "focus on tests first");
    const sendBtn = screen.getByRole("button", { name: "Send" });
    expect(sendBtn).toBeVisible();
    expect(screen.getByRole("button", { name: "Steer" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "Stop" })).toBeVisible();
    await userEvent.click(sendBtn);

    await waitFor(() => expect(api.steerChat).toHaveBeenCalledWith(id, "focus on tests first"));
    expect(api.cancelChat).not.toHaveBeenCalled();
    expect(document.querySelector(".steer-badge")).toBeNull();
    expect(screen.queryByText("Steered")).toBeNull();
    expect(screen.getByText("focus on tests first")).toBeVisible();

    finish();
  });
});

describe("Chat activity density", () => {
  beforeEach(() => {
    for (const fn of [api.sendChat, api.closeChat, api.cancelChat, api.loadChat]) fn.mockReset();
    api.closeChat.mockResolvedValue();
    api.cancelChat.mockResolvedValue();
    api.getSettings.mockReset().mockResolvedValue(SETTINGS);
    api.getStartChat.mockReset().mockResolvedValue(null);
    api.steerChat.mockReset().mockResolvedValue(true);
    api.loadHeldFollowups.mockReset().mockResolvedValue([]);
    api.saveHeldFollowups.mockReset().mockResolvedValue();
    api.loadBusyMode.mockReset().mockResolvedValue("steer");
    api.saveBusyMode.mockReset().mockResolvedValue();
    api.noteTaskHandoff.mockReset().mockResolvedValue();
    api.quickChips.mockReset().mockResolvedValue([]);
    api.chipOutcome.mockReset().mockResolvedValue(true);
    api.settleHiddenChip.mockReset().mockResolvedValue(true);
    api.handler = null;
    localStorage.clear();
  });

  function tools(id: string) {
    emit(id, { kind: "tool", id: "t-run", title: "grep_files", status: "running", detail: "" });
    emit(id, { kind: "tool", id: "t-ok", title: "read_file", status: "completed", detail: "" });
    emit(id, { kind: "tool", id: "t-bad", title: "write_file", status: "failed", detail: "" });
  }

  async function turnWithTools() {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("do things");
    emit(id, { kind: "text", text: "Looking around." });
    tools(id);
    emit(id, { kind: "text", text: "All finished." });
    return { id, finish };
  }

  async function setDensity(mode: string) {
    localStorage.setItem("shell.activityDensity", mode);
    await act(async () => {
      window.dispatchEvent(new CustomEvent("shell-activity-density", { detail: mode }));
    });
  }

  it("chat header has no Activity log select", () => {
    render(<Chat onOpenSettings={() => {}} />);
    expect(screen.queryByRole("combobox", { name: "Activity log" })).toBeNull();
  });

  it("Show all keeps the prompt, groups the intermediate message with tools, and keeps the reply outside", async () => {
    const { id, finish } = await turnWithTools();
    expect(screen.getByText("do things")).toBeVisible();
    expect(screen.getByRole("button", { name: /Working · 3 tools/ })).toBeVisible();
    expect(screen.getByText("All finished.")).toBeVisible();
    emit(id, { kind: "done", stop: "end_turn" });
    await act(async () => finish());
    const toggle = screen.getByRole("button", { name: /Worked · 3 tools/ });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("Looking around.")).toBeNull();
    await userEvent.click(toggle);
    expect(screen.getByText("Looking around.")).toBeVisible();
    expect(screen.getByText("All finished.")).toBeVisible();
  });

  it("Hide successful keeps the running and the failed tool and drops the finished one", async () => {
    const { id, finish } = await turnWithTools();
    emit(id, { kind: "done", stop: "end_turn" });
    await act(async () => finish());
    await setDensity("hide-successful");
    const toggle = screen.getByRole("button", { name: /Worked · 2 tools/ });
    const trace = toggle.closest('[data-role="trace"]') as HTMLElement;
    expect(within(trace).getByText("Failed")).toBeVisible();
    await userEvent.click(toggle);
    expect(screen.getByText("grep_files")).toBeVisible();
    expect(screen.getByText("write_file")).toBeVisible();
    expect(screen.queryByText("read_file")).toBeNull();
    expect(document.querySelectorAll('[data-node="tool"]')).toHaveLength(2);
  });

  it("Hide successful draws no group when every call succeeded", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("quiet");
    emit(id, { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "" });
    await setDensity("hide-successful");
    expect(document.querySelector('[data-role="trace"]')).toBeNull();
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
  });

  it("Hide all drops every tool card and thought, shows Thinking while the turn runs and clears it at the end", async () => {
    const { id, finish } = await turnWithTools();
    emit(id, { kind: "thought", text: "Checking the rest." });
    emit(id, { kind: "tool", id: "t-last", title: "list_dir", status: "running", detail: "" });
    await setDensity("hide-all");
    expect(document.querySelector('[data-role="trace"]')).toBeNull();
    expect(document.querySelector(".trace-node")).toBeNull();
    expect(document.querySelector('[data-role="trace"]')).toBeNull();
    expect(screen.queryByText("Thought")).toBeNull();
    expect(
      screen.getAllByRole("status").some((el) => (el.textContent || "").includes("Thinking…")),
    ).toBe(true);
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await waitFor(() => expect(screen.queryByText("Thinking…")).toBeNull());
    expect(document.querySelector('[data-role="trace"]')).toBeNull();
  });

  it("Zen shows only the prompt and the final reply", async () => {
    const { id, finish } = await turnWithTools();
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await setDensity("zen");
    expect(screen.getByText("do things")).toBeVisible();
    expect(screen.getByText("All finished.")).toBeVisible();
    expect(screen.queryByText("Looking around.")).toBeNull();
    expect(document.querySelector('[data-role="trace"]')).toBeNull();
  });

  it("Zen keeps a reply that finished before a steer", async () => {
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("initial task");
    emit(id, { kind: "text", text: "First answer." });
    emit(id, { kind: "tool", id: "t1", title: "read_file", status: "completed", detail: "" });
    await userEvent.type(screen.getByLabelText("Message"), "also check tests");
    await userEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(screen.getByText("also check tests")).toBeVisible());
    expect(document.querySelector(".steer-badge")).toBeNull();
    expect(screen.queryByText("Steered")).toBeNull();
    emit(id, { kind: "text", text: "Midway note." });
    emit(id, { kind: "tool", id: "t2", title: "grep_files", status: "completed", detail: "" });
    emit(id, { kind: "text", text: "Second answer." });
    emit(id, { kind: "done", stop: "end_turn" });
    finish();
    await setDensity("zen");
    expect(screen.getByText("initial task")).toBeVisible();
    expect(screen.getByText("First answer.")).toBeVisible();
    expect(screen.getByText("also check tests")).toBeVisible();
    expect(screen.getByText("Second answer.")).toBeVisible();
    expect(screen.queryByText("Midway note.")).toBeNull();
    expect(document.querySelector('[data-role="trace"]')).toBeNull();
  });

  it("the chosen mode is stored and read back after a restart", async () => {
    localStorage.setItem("shell.activityDensity", "zen");
    render(<Chat onOpenSettings={() => {}} />);
    expect(screen.queryByRole("combobox", { name: "Activity log" })).toBeNull();
    expect(localStorage.getItem("shell.activityDensity")).toBe("zen");
  });

  it("ignores Enter during IME composition in composer and find bar", async () => {
    api.getStartChat.mockResolvedValue({
      id: "shell-ime",
      title: "ime",
      lines: [
        { role: "user", text: "match one" },
        { role: "assistant", text: "match two" },
      ],
      earlier: 0,
    });
    render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("match two");

    const composer = screen.getByLabelText("Message");
    await userEvent.type(composer, "nihongo");
    fireEvent.keyDown(composer, { key: "Enter", isComposing: true });
    fireEvent.keyDown(composer, { key: "Enter", keyCode: 229 });
    expect(api.sendChat).not.toHaveBeenCalled();

    await userEvent.keyboard("{Control>}f{/Control}");
    const findInput = screen.getByRole("textbox", { name: "Find in this chat" });
    await userEvent.type(findInput, "match");
    const bar = screen.getByRole("search", { name: "Find in chat" });
    expect(bar).toHaveTextContent("2 of 2");
    fireEvent.keyDown(findInput, { key: "Enter", isComposing: true });
    fireEvent.keyDown(findInput, { key: "Enter", keyCode: 229 });
    expect(bar).toHaveTextContent("2 of 2");
  });

  it("ignores Enter during IME composition in composer and find bar", async () => {
    api.getStartChat.mockResolvedValue({
      id: "shell-ime",
      title: "ime",
      lines: [
        { role: "user", text: "match one" },
        { role: "assistant", text: "match two" },
      ],
      earlier: 0,
    });
    render(<Chat onOpenSettings={() => {}} />);
    await screen.findByText("match two");

    const composer = screen.getByLabelText("Message");
    await userEvent.type(composer, "nihongo");
    fireEvent.keyDown(composer, { key: "Enter", isComposing: true });
    fireEvent.keyDown(composer, { key: "Enter", keyCode: 229 });
    expect(api.sendChat).not.toHaveBeenCalled();

    await userEvent.keyboard("{Control>}f{/Control}");
    const findInput = screen.getByRole("textbox", { name: "Find in this chat" });
    await userEvent.type(findInput, "match");
    const bar = screen.getByRole("search", { name: "Find in chat" });
    expect(bar).toHaveTextContent("2 of 2");
    fireEvent.keyDown(findInput, { key: "Enter", isComposing: true });
    fireEvent.keyDown(findInput, { key: "Enter", keyCode: 229 });
    expect(bar).toHaveTextContent("2 of 2");
  });
});

describe("Chat planStore sync, literal Steered text, and mid-run UX", () => {
  beforeEach(async () => {
    const { resetPlanStore } = await import("./features/todos/planStore");
    resetPlanStore();
    for (const fn of [api.sendChat, api.closeChat, api.cancelChat, api.loadChat]) fn.mockReset();
    api.closeChat.mockResolvedValue();
    api.cancelChat.mockResolvedValue();
    api.getSettings.mockReset().mockResolvedValue(SETTINGS);
    api.getStartChat.mockReset().mockResolvedValue(null);
    api.steerChat.mockReset().mockResolvedValue(true);
    api.loadHeldFollowups.mockReset().mockResolvedValue([]);
    api.saveHeldFollowups.mockReset().mockResolvedValue();
    api.loadBusyMode.mockReset().mockResolvedValue("steer");
    api.saveBusyMode.mockReset().mockResolvedValue();
    api.noteTaskHandoff.mockReset().mockResolvedValue();
    api.quickChips.mockReset().mockResolvedValue([]);
    api.chipOutcome.mockReset().mockResolvedValue(true);
    api.getQueue.mockReset().mockResolvedValue({ todos: [], tasks: [] });
    api.sessionMarkPlanDone.mockReset().mockImplementation(async (chat: string, planId?: string) => ({
      planId: planId ?? "plan-dedupe-1",
      conversationId: chat,
      runId: "r-1",
      activeRunId: "r-1",
      origin: "user" as const,
      state: "dismissed" as const,
      createdMs: 1,
      updatedMs: 2,
      revision: 3,
    }));
    api.getMission.mockReset().mockResolvedValue({ mission: null, xp: null } as never);
    api.getPulse.mockReset().mockResolvedValue({
      feed: [{ id: "p1", title: "Release update", ago: "1h ago", createdAt: Date.now() }],
      today: 1,
      note: "",
      ideas: [],
    } as never);
    api.getPcSnapshot.mockReset().mockRejectedValue(new Error("no snapshot"));
    api.handler = null;
    localStorage.clear();
  });

  it("updates Plan pill immediately on live todos events and drops stale polls", async () => {
    let resolvePoll!: (v: { todos: unknown[]; tasks: unknown[] }) => void;
    api.getQueue.mockImplementation(
      () =>
        new Promise((resolve) => {
          resolvePoll = resolve;
        }),
    );
    const { getPlanSnapshot } = await import("./features/todos/planStore");
    const onConversation = vi.fn();
    render(<Chat onOpenSettings={() => {}} onConversation={onConversation} />);
    await waitFor(() => expect(onConversation).toHaveBeenCalledTimes(1));
    const id = onConversation.mock.calls[0][0];

    // Live event arrives while the initial getQueue poll is still in flight.
    act(() => {
      emit(id, {
        kind: "todos",
        todos: [
          { id: "1", content: "Inspect repo", status: "completed" },
          { id: "2", content: "Apply patch", status: "completed" },
          { id: "3", content: "Run tests", status: "in_progress" },
          { id: "4", content: "Open PR", status: "pending" },
        ],
        plan: {
          planId: "plan-chat-1",
          conversationId: id,
          runId: "run-1",
          activeRunId: "run-1",
          origin: "user",
          trigger: "composer",
          state: "active",
          createdMs: 1,
          updatedMs: 2,
          revision: 3,
        },
      });
    });

    await waitFor(() => expect(screen.getByText(/2\/4/)).toBeVisible());
    expect(getPlanSnapshot(id)?.todos.filter((t) => t.status === "completed")).toHaveLength(2);

    // Late stale poll resolves with older 0/4 snapshot and must be ignored.
    await act(async () => {
      resolvePoll({
        todos: [
          { id: "1", content: "Inspect repo", status: "pending" },
          { id: "2", content: "Apply patch", status: "pending" },
        ],
        tasks: [],
      });
    });

    expect(getPlanSnapshot(id)?.todos.filter((t) => t.status === "completed")).toHaveLength(2);
    expect(screen.getByText(/2\/4/)).toBeVisible();
  });

  it("isolates plan snapshots when switching conversations", async () => {
    const { getPlanSnapshot } = await import("./features/todos/planStore");
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const first = await startTurn("first chat");

    act(() => {
      emit(first, {
        kind: "todos",
        todos: [
          { id: "a", content: "First chat step", status: "completed" },
          { id: "b", content: "First chat open", status: "pending" },
        ],
        plan: {
          planId: "plan-first",
          conversationId: first,
          runId: "run-first",
          activeRunId: "run-first",
          origin: "user",
          trigger: "composer",
          state: "active",
          createdMs: 1,
          updatedMs: 1,
          revision: 1,
        },
      });
      emit("other-chat", {
        kind: "todos",
        todos: [
          { id: "x", content: "Other chat step", status: "pending" },
        ],
        plan: {
          planId: "plan-other",
          conversationId: "other-chat",
          runId: "run-other",
          activeRunId: "run-other",
          origin: "user",
          trigger: "composer",
          state: "active",
          createdMs: 1,
          updatedMs: 1,
          revision: 1,
        },
      });
    });

    expect(getPlanSnapshot(first)?.todos).toHaveLength(2);
    expect(getPlanSnapshot("other-chat")?.todos).toHaveLength(1);
    expect(getPlanSnapshot("other-chat")?.todos[0].content).toBe("Other chat step");
    expect(screen.getByText(/1\/2/)).toBeVisible();
    finish();
  });

  it("never strips literal 'Steered' text from a normal user message", async () => {
    api.getStartChat.mockResolvedValue({
      id: "shell-literal-steered",
      title: "literal",
      lines: [{ role: "user", text: "Steered the car safely into the garage" }],
      earlier: 0,
    });
    render(<Chat onOpenSettings={() => {}} />);
    expect(await screen.findByText("Steered the car safely into the garage")).toBeVisible();
    expect(document.querySelector(".steer-badge")).toBeNull();
  });

  it("Fix 1: suppresses duplicate Objectives in ChatSide while preserving Agent plan and Mark done", async () => {
    const { ChatSide } = await import("./ChatSide");
    const origWidth = window.innerWidth;
    const origMatchMedia = window.matchMedia;
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
    window.matchMedia = vi.fn().mockImplementation((query: string) => ({
      matches: query.includes("min-width"),
      media: query,
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => false,
    }));
    try {
      let currentId = "";
      api.getMission.mockImplementation(async (id?: string) => ({
        xp: {
          level: 4,
          title: "Builder",
          xp: 120,
          nextLevelXp: 200,
          frac: 0.6,
          today: 10,
          week: { days: [], streak: 1 },
        },
        mission: {
          conversationId: id ?? currentId,
          title: "Ship feature",
          status: "active",
          done: 0,
          total: 2,
          canAccept: false,
          accepted: false,
          steps: [
            { id: "p-1", text: "Step alpha", status: "pending" },
            { id: "p-2", text: "Step beta", status: "pending" },
          ],
        },
      }) as never);
      const onOpenObjectives = vi.fn();
      const finish = holdTurn();
      const view = render(
        <Chat
          onOpenSettings={() => {}}
          onOpenView={onOpenObjectives}
          onConversation={(id) => {
            currentId = id;
          }}
          side={<ChatSide active conversationId="placeholder" pulse onOpen={onOpenObjectives} />}
        />,
      );
      const id = await startTurn("ship it");
      view.rerender(
        <Chat
          onOpenSettings={() => {}}
          onOpenView={onOpenObjectives}
          onConversation={(next) => {
            currentId = next;
          }}
          side={<ChatSide active conversationId={id} pulse onOpen={onOpenObjectives} />}
        />,
      );
      emit(id, {
        kind: "todos",
        todos: [
          { id: "p-1", content: "Step alpha", status: "completed" },
          { id: "p-2", content: "Step beta", status: "completed" },
        ],
        plan: {
          planId: "plan-dedupe-1",
          conversationId: id,
          runId: "r-1",
          activeRunId: "r-1",
          origin: "user",
          trigger: "composer",
          state: "completed",
          createdMs: 1,
          updatedMs: 2,
          revision: 2,
        },
      });
      expect(await screen.findByRole("region", { name: "Agent plan" })).toBeVisible();
      expect(screen.queryByRole("region", { name: "Objectives" })).toBeNull();
      expect(await screen.findByRole("region", { name: "From Pulse" })).toBeVisible();
      await userEvent.click(screen.getByRole("button", { name: "Mark done" }));
      await waitFor(() => expect(api.sessionMarkPlanDone).toHaveBeenCalled());
      expect(screen.queryByRole("region", { name: "Objectives" })).toBeNull();
      await act(async () => finish());
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: origWidth });
      window.matchMedia = origMatchMedia;
    }
  });

  describe("one plan summary at every window width", () => {
    const CHAT = "shell-plan";
    const DONE = "✓ Plan done · 2/2";
    const STOPPED = "Plan stopped · 1/2";
    const SAVE_ERROR = "Couldn't save. Try again.";
    const startWidth = Object.getOwnPropertyDescriptor(window, "innerWidth");
    let revision = 0;

    const steps = (first: string, second: string): TodoWire[] => [
      { id: "s1", content: "Tune fans", status: first, worker: "w1" },
      { id: "s2", content: "Clean filter", status: second, worker: "w2" },
    ];
    const meta = (state: PlanStateWire, conversationId = CHAT): PlanMeta => ({
      planId: `plan-${conversationId}`,
      conversationId,
      runId: "run-1",
      activeRunId: "run-1",
      origin: "user",
      trigger: "composer",
      state,
      createdMs: 1,
      updatedMs: 1,
      revision: ++revision,
    });
    const finished = (state: "completed" | "stopped") =>
      state === "completed" ? steps("completed", "completed") : steps("completed", "cancelled");
    const transcript = (id: string): Transcript => ({
      id,
      title: id,
      lines: [{ role: "user", text: `hello from ${id}` }],
      earlier: 0,
    });
    const servePlan = (state: PlanStateWire, todos: TodoWire[]) =>
      api.getQueue.mockImplementation(async (id?: string) =>
        id === CHAT ? { todos, tasks: [], plan: meta(state) } : { todos: [], tasks: [] },
      );
    const publish = (state: PlanStateWire, todos: TodoWire[], id = CHAT) =>
      emit(id, { kind: "todos", todos, plan: meta(state, id) });

    function resize(width: number) {
      act(() => {
        Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
        window.dispatchEvent(new Event("resize"));
      });
    }

    async function openChat(width: number, props: Partial<ComponentProps<typeof Chat>> = {}) {
      resize(width);
      const view = render(<Chat onOpenSettings={() => {}} open={{ id: CHAT, n: 1 }} {...props} />);
      await screen.findByText(`hello from ${CHAT}`);
      return view;
    }

    async function openWithRail(width: number, props: Partial<ComponentProps<typeof Chat>> = {}) {
      const view = await openChat(width, props);
      await waitFor(() => expect(rail()).not.toBeNull());
      return view;
    }

    const rail = () => document.querySelector<HTMLElement>(".chat-frame > .chat-side");
    const lane = () => screen.getByRole("region", { name: "Chat" });

    function summaries() {
      return screen.queryAllByTestId("todo-plan-summary").map((el) => {
        const place = rail()?.contains(el) ? "rail" : lane().contains(el) ? "conversation" : "elsewhere";
        return `${place}: ${el.querySelector(".todo-plan-summary-toggle")?.textContent}`;
      });
    }

    const plansShown = () =>
      Array.from(document.querySelectorAll(".todo-plan-pill, [data-testid='todo-plan']")).map((el) =>
        rail()?.contains(el) ? "rail" : lane().contains(el) ? "conversation" : "elsewhere",
      );

    beforeEach(() => {
      revision = 0;
      nyxLook.mockResolvedValue({
        set: "hanging-out",
        poses: ["brand/nyx-hanging-out.jpg"],
        explicit: false,
        mood: "hanging-out",
      });
      api.loadChat.mockImplementation(async (id) => transcript(id));
      const nativeMatchMedia = window.matchMedia.bind(window);
      vi.stubGlobal("matchMedia", (query: string) => {
        const width = /^\(min-width: (\d+)px\)$/.exec(query);
        if (!width) return nativeMatchMedia(query);
        const min = Number(width[1]);
        return {
          media: query,
          get matches() {
            return window.innerWidth >= min;
          },
          addEventListener: (_type: string, listener: () => void) => window.addEventListener("resize", listener),
          removeEventListener: (_type: string, listener: () => void) =>
            window.removeEventListener("resize", listener),
        };
      });
    });

    afterEach(() => {
      nyxLook.mockReset().mockResolvedValue(null);
      if (startWidth) Object.defineProperty(window, "innerWidth", startWidth);
      else Reflect.deleteProperty(window, "innerWidth");
      vi.unstubAllGlobals();
      Reflect.deleteProperty(navigator, "clipboard");
    });

    const PLACES = [
      [640, "conversation"],
      [860, "conversation"],
      [899, "conversation"],
      [900, "rail"],
      [1280, "rail"],
      [1920, "rail"],
      [2560, "rail"],
      [3440, "rail"],
    ] as const;

    it.each(
      PLACES.flatMap(([width, place]) => [
        ["completed" as const, width, `${place}: ${DONE}`] as const,
        ["stopped" as const, width, `${place}: ${STOPPED}`] as const,
      ]),
    )("shows a %s plan once at %ipx (%s)", async (state, width, expected) => {
      servePlan(state, finished(state));
      await openWithRail(width);
      await waitFor(() => expect(summaries()).toEqual([expected]));
    });

    it.each([
      ["completed", DONE],
      ["stopped", STOPPED],
    ] as const)("moves the %s plan across 900px and back without a second copy", async (state, label) => {
      servePlan(state, finished(state));
      await openWithRail(900);
      await waitFor(() => expect(summaries()).toEqual([`rail: ${label}`]));
      const mounted = rail();
      for (const [width, place] of [
        [899, "conversation"],
        [900, "rail"],
        [640, "conversation"],
        [1280, "rail"],
        [899, "conversation"],
      ] as const) {
        resize(width);
        expect(summaries()).toEqual([`${place}: ${label}`]);
        expect(rail()).toBe(mounted);
      }
    });

    it("keeps an expanded summary expanded once on either side of 900px", async () => {
      servePlan("completed", finished("completed"));
      await openWithRail(899);
      const toggle = await screen.findByRole("button", { name: DONE });
      expect(toggle).toHaveAttribute("aria-expanded", "false");
      expect(screen.queryByText("Tune fans")).toBeNull();

      await userEvent.click(toggle);
      expect(summaries()).toEqual([`conversation: ${DONE}`]);
      expect(plansShown()).toEqual(["conversation"]);
      expect(screen.getByText("Tune fans")).toBeVisible();

      resize(900);
      expect(summaries()).toEqual([`rail: ${DONE}`]);
      expect(plansShown()).toEqual(["rail"]);
      expect(screen.getByRole("button", { name: DONE })).toHaveAttribute("aria-expanded", "true");

      resize(899);
      await userEvent.click(screen.getByRole("button", { name: DONE }));
      expect(summaries()).toEqual([`conversation: ${DONE}`]);
      expect(plansShown()).toEqual([]);
    });

    it("shows a failed Mark done once and clears the summary when the retry saves", async () => {
      servePlan("completed", finished("completed"));
      await openWithRail(899);
      api.sessionMarkPlanDone.mockRejectedValueOnce(new Error("disk busy"));
      await userEvent.click(await screen.findByRole("button", { name: "Mark done" }));

      await screen.findByText(SAVE_ERROR);
      expect(summaries()).toEqual([`conversation: ${DONE}`]);
      expect(within(lane()).getByRole("alert")).toHaveTextContent(SAVE_ERROR);

      resize(900);
      expect(screen.getAllByText(SAVE_ERROR)).toHaveLength(1);
      expect(rail()).toContainElement(screen.getByText(SAVE_ERROR));

      resize(899);
      await userEvent.click(screen.getByRole("button", { name: "Mark done" }));
      await waitFor(() => expect(summaries()).toEqual([]));
      expect(api.sessionMarkPlanDone.mock.calls).toEqual([
        [CHAT, `plan-${CHAT}`],
        [CHAT, `plan-${CHAT}`],
      ]);
      resize(900);
      expect(summaries()).toEqual([]);
    });

    it("keeps each unsent Steer instruction once, with working Copy and Dismiss", async () => {
      const writeText = vi.fn<(text: string) => Promise<void>>().mockResolvedValue(undefined);
      Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
      servePlan("active", steps("in_progress", "in_progress"));
      await openWithRail(899);
      await userEvent.click(await screen.findByRole("button", { name: /0\/2/ }));
      const steer = async (step: string, text: string) => {
        await userEvent.click(screen.getByRole("button", { name: `Steer ${step}` }));
        fireEvent.change(screen.getByRole("textbox", { name: `What ${step} should do next` }), {
          target: { value: text },
        });
      };
      await steer("Tune fans", "start at 40 percent");
      publish("active", steps("completed", "in_progress"));
      await steer("Clean filter", "rinse it twice");
      publish("stopped", finished("stopped"));

      expect(summaries()).toEqual([`conversation: ${STOPPED}`]);
      expect(screen.getAllByText("start at 40 percent")).toHaveLength(1);
      expect(screen.getAllByText("rinse it twice")).toHaveLength(1);

      await userEvent.click(screen.getByRole("button", { name: STOPPED }));
      expect(screen.getAllByText("start at 40 percent")).toHaveLength(1);
      resize(900);
      expect(summaries()).toEqual([`rail: ${STOPPED}`]);
      expect(screen.getAllByText("rinse it twice")).toHaveLength(1);
      resize(899);

      const first = screen.getByRole("group", { name: /start at 40 percent/ });
      await userEvent.click(within(first).getByRole("button", { name: "Copy" }));
      expect(await within(first).findByRole("button", { name: "Copied" })).toBeVisible();
      expect(writeText.mock.calls).toEqual([["start at 40 percent"]]);

      await userEvent.click(within(first).getByRole("button", { name: "Dismiss" }));
      expect(screen.queryByText("start at 40 percent")).toBeNull();
      expect(screen.getAllByText("rinse it twice")).toHaveLength(1);
    });

    it("shows nothing while the plan loads and follows the open conversation", async () => {
      let answer: (queue: { todos: unknown[]; tasks: unknown[]; plan?: unknown }) => void = () => {};
      api.getQueue.mockImplementation((id?: string) =>
        id === CHAT ? new Promise((resolve) => (answer = resolve)) : Promise.resolve({ todos: [], tasks: [] }),
      );
      const view = await openWithRail(899);
      expect(summaries()).toEqual([]);

      await act(async () => answer({ todos: finished("completed"), tasks: [], plan: meta("completed") }));
      expect(summaries()).toEqual([`conversation: ${DONE}`]);

      view.rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-other", n: 2 }} />);
      await screen.findByText("hello from shell-other");
      expect(summaries()).toEqual([]);
      publish("stopped", finished("stopped"), "shell-other");
      expect(summaries()).toEqual([`conversation: ${STOPPED}`]);
    });

    it("removes the summary when the plan is dismissed", async () => {
      servePlan("stopped", finished("stopped"));
      await openWithRail(899);
      await waitFor(() => expect(summaries()).toEqual([`conversation: ${STOPPED}`]));
      publish("dismissed", finished("stopped"));
      expect(summaries()).toEqual([]);
      resize(900);
      expect(summaries()).toEqual([]);
    });

    it("leaves an active plan in the conversation pill below 900px and in the rail from 900px", async () => {
      servePlan("active", steps("completed", "in_progress"));
      await openWithRail(899);
      await waitFor(() => expect(plansShown()).toEqual(["conversation"]));
      expect(within(lane()).getByRole("button", { name: /1\/2/ })).toHaveAttribute("aria-expanded", "false");
      expect(summaries()).toEqual([]);

      resize(900);
      expect(plansShown()).toEqual(["rail"]);
      expect(within(rail()!).getByRole("region", { name: "Agent plan" })).toHaveTextContent("1/2");
      expect(summaries()).toEqual([]);
    });

    it("shows no plan on either side of 900px when the chat has none", async () => {
      await openWithRail(899);
      await waitFor(() => expect(api.getQueue).toHaveBeenCalledWith(CHAT));
      expect([summaries(), plansShown()]).toEqual([[], []]);
      resize(900);
      expect([summaries(), plansShown()]).toEqual([[], []]);
      publish("completed", finished("completed"));
      expect(summaries()).toEqual([`rail: ${DONE}`]);
    });

    it("shows no plan in remote Chat on either side of 900px", async () => {
      servePlan("completed", finished("completed"));
      await openWithRail(899, { remote: true });
      publish("completed", finished("completed"));
      expect(getPlanSnapshot(CHAT)?.meta?.state).toBe("completed");
      expect([summaries(), plansShown()]).toEqual([[], []]);
      resize(900);
      expect(await screen.findByRole("complementary", { name: "Nyx" })).toBeVisible();
      expect([summaries(), plansShown()]).toEqual([[], []]);
    });

    it("keeps the objectives view's own placement: conversation below 900px, no rail from 900px", async () => {
      api.getSettings.mockResolvedValue({ ...SETTINGS, chatObjectives: true });
      servePlan("completed", finished("completed"));
      const { container } = await openChat(899, { left: <aside aria-label="Objectives" /> });
      await waitFor(() => expect(container.querySelector(".chat-first")).not.toBeNull());
      await waitFor(() => expect(summaries()).toEqual([`conversation: ${DONE}`]));
      expect(screen.queryByRole("complementary", { name: "Objectives" })).toBeNull();

      resize(900);
      expect(screen.getByRole("complementary", { name: "Objectives" })).toBeVisible();
      expect(rail()).toBeNull();
      expect(summaries()).toEqual([]);
    });
  });

  it("Fix 2: groups a 6-update multi-tool turn, aggregates failures, preserves manual fold, and keeps final reply outside", async () => {
    const finish = holdTurn();
    const view = render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("audit everything");
    for (let u = 1; u <= 6; u++) {
      emit(id, { kind: "text", text: `Update ${u} scanning.` });
      emit(id, {
        kind: "tool",
        id: `t-${u}`,
        title: `tool_${u}`,
        status: u <= 2 ? "failed" : "completed",
        detail: `detail-${u}`,
      });
    }
    const liveToggle = screen.getByRole("button", { name: /Working · 6 tools/ });
    expect(liveToggle).toHaveAttribute("aria-expanded", "false");
    const trace = liveToggle.closest('[data-role="trace"]') as HTMLElement;
    expect(within(trace).getByText("2 failed")).toBeVisible();

    // Expand mid-run and confirm it stays open through a final reply, re-render, and turn settle.
    await userEvent.click(liveToggle);
    expect(liveToggle).toHaveAttribute("aria-expanded", "true");
    emit(id, { kind: "text", text: "Final summary reply." });
    view.rerender(<Chat onOpenSettings={() => {}} />);
    emit(id, { kind: "done", stop: "end_turn" });
    await act(async () => finish());

    const doneToggle = screen.getByRole("button", { name: /Worked · 6 tools/ });
    expect(doneToggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("Update 1 scanning.")).toBeVisible();
    expect(screen.getByText("Final summary reply.")).toBeVisible();
    expect(screen.getByText("Final summary reply.").closest('[data-role="trace"]')).toBeNull();
  });

  it("Fix 3: hides chips on Send through queued handoff, drops stale responses, restores focus only from a focused chip, and isolates chats", async () => {
    let resolveStale!: (rows: QuickChip[]) => void;
    api.quickChips
      .mockResolvedValueOnce([chip("idle-c1", "Explain it", "Explain.")])
      .mockImplementationOnce(
        () =>
          new Promise<QuickChip[]>((resolve) => {
            resolveStale = resolve;
          }),
      )
      .mockResolvedValue([chip("after-c1", "Follow up", "Follow up.")]);
    api.loadBusyMode.mockResolvedValue("queue");
    api.sendChat.mockImplementationOnce(() => new Promise<string>(() => {}));
    const finishFirst = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);

    const idleChip = await screen.findByRole("button", { name: "Explain it" });
    const composer = screen.getByLabelText("Message");
    idleChip.focus();
    expect(idleChip).toHaveFocus();

    // Type to start an in-flight draft refresh before pressing Enter.
    await userEvent.type(composer, "first task");
    await waitFor(() => expect(api.quickChips).toHaveBeenCalledTimes(2));

    // Send via keyboard: chips hide synchronously with no dismissal call.
    await userEvent.keyboard("{Enter}");
    expect(screen.queryByRole("group", { name: "Suggestions" })).toBeNull();
    expect(api.chipOutcome).not.toHaveBeenCalled();

    // Emit a late suggestions event while running -> still hidden.
    const firstId = api.sendChat.mock.calls[0][0];
    emit(firstId, { kind: "suggestions", chips: [] } as never);
    expect(screen.queryByRole("group", { name: "Suggestions" })).toBeNull();

    // Resolving the stale quickChips response while still running never flashes chips.
    await act(async () => {
      resolveStale([chip("stale-c1", "Should not flash", "No.")]);
    });
    expect(screen.queryByRole("button", { name: "Should not flash" })).toBeNull();

    // Switching to a fresh idle chat keeps the running chat isolated.
    await userEvent.click(screen.getByRole("button", { name: "Start new chat" }));
    expect(screen.queryByRole("button", { name: "Should not flash" })).toBeNull();

    await act(async () => finishFirst());
  });

  it("Fix 3: moves focus to composer without scrolling when a focused chip vanishes on run start", async () => {
    api.quickChips.mockResolvedValue([chip("tap-1", "Run check", "Run the check.")]);
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const chipBtn = await screen.findByRole("button", { name: "Run check" });
    const composer = screen.getByLabelText("Message") as HTMLTextAreaElement;
    const focusSpy = vi.spyOn(composer, "focus");
    chipBtn.focus();
    fireEvent.click(chipBtn);
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("group", { name: "Suggestions" })).toBeNull();
    expect(focusSpy).toHaveBeenCalledWith({ preventScroll: true });
    await act(async () => finish());
  });

  it("ignores a duplicate event identity and Done replaces the live duplicate", async () => {
    const unit =
      "Ha, my underwear situation is strictly theoretical—I'm a text gremlin with no body to dress.";
    const finish = holdTurn();
    render(<Chat onOpenSettings={() => {}} />);
    const id = await startTurn("what are you wearing");
    emit(id, { kind: "text", text: unit }, { runId: "run-1", seq: 0 });
    emit(id, { kind: "text", text: unit }, { runId: "run-1", seq: 0 });
    expect(await screen.findByText(unit)).toBeVisible();
    expect(screen.queryByText(`${unit}${unit}`)).toBeNull();
    emit(id, { kind: "text", text: `\n\n${unit}` }, { runId: "run-1", seq: 1 });
    emit(id, { kind: "done", stop: "end_turn", reply: [unit] }, { runId: "run-1", seq: 2 });
    emit(id, { kind: "done", stop: "end_turn", reply: [unit] }, { runId: "run-1", seq: 2 });
    expect(await screen.findByText(unit)).toBeVisible();
    expect(screen.queryByText(`${unit}\n\n${unit}`)).toBeNull();
    finish();
  });
});
