import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatEnvelope, ChatEvent, PersonalityPage, Preset, Settings } from "./api";

const api = vi.hoisted(() => ({
  handler: null as ((envelope: ChatEnvelope) => void) | null,
  sendChat: vi.fn<(id: string, text: string) => Promise<string>>(),
  getSettings: vi.fn<() => Promise<Settings>>(),
  getPersonalities: vi.fn<() => Promise<PersonalityPage>>(),
}));

const desktop = vi.hoisted(() => ({
  call: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
}));

vi.mock("./api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./api")>();
  const { chatTabApiStubs } = await import("./chatTabApiStubs");
  return {
  ...chatTabApiStubs(),
  nyxLook: actual.nyxLook,
  nyxTiles: actual.nyxTiles,
  quickChips: () => Promise.resolve([]),
  chipOutcome: () => Promise.resolve(true),
  sendChat: api.sendChat,
  getSettings: api.getSettings,
  saveSettings: vi.fn(),
  answerElicit: vi.fn(),
  cancelChat: vi.fn(),
  closeChat: vi.fn(() => Promise.resolve()),
  getStartChat: vi.fn(() => Promise.resolve(null)),
  loadChat: vi.fn(),
  getPersonalities: api.getPersonalities,
  setPersonality: vi.fn(),
  setExplicitPersonalities: vi.fn(),
  confirmAdult: vi.fn(),
  setQuipHeat: vi.fn(),
  setDynamicChat: vi.fn(),
  duplicatePersonality: vi.fn(),
  savePersonality: vi.fn(),
  deletePersonality: vi.fn(),
  onChatEvent: (handler: (envelope: ChatEnvelope) => void) => {
    api.handler = handler;
    return Promise.resolve(() => {});
  },
  helperQuestions: () => Promise.resolve([]),
  onEventGap: () => Promise.resolve(() => {}),
  // The rest of the composer has its own tests (Chat.test.tsx, AttachChips.test.tsx).
  slashHits: vi.fn(() => Promise.resolve([])),
  runSlash: vi.fn(),
  transcribe: vi.fn(),
  onFileDrop: () => Promise.resolve(() => {}),
  stageAttachment: vi.fn(),
  stageAttachmentPaths: vi.fn(),
  pickAttachments: vi.fn(),
  removeAttachment: vi.fn(),
};
});

// "undo that" in the chat is answered by auto setup.
const auto = vi.hoisted(() => ({
  settingAsk: vi.fn<(text: string) => Promise<string | null>>(() => Promise.resolve(null)),
}));
vi.mock("./autoSetupApi", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./autoSetupApi")>()),
  settingAsk: auto.settingAsk,
}));

vi.mock("./transport", () => ({
  call: desktop.call,
  inShell: () => false,
  subscribe: () => Promise.resolve(() => {}),
}));

import { CHAT_EMPTY, Chat } from "./Chat";
import { Personality } from "./Personality";
import { activityOf, artUrl, clipUrls, NYX_ANIM_BASE, PoseCycle } from "./nyx";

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
  notifications: false,
  dockPanels: false,
  dockLayout: { panes: [{ tabs: ["chat"], active: 0, share: 1000, id: "pane-1" }], focused: 0 },
};

/** The desktop's nyx_look for Nyx herself: one set per mood, as the shell
 * names them (src-tauri/src/nyx.rs). */
const SETS: Record<string, string[]> = {
  "hanging-out": ["brand/nyx-hanging-out.jpg", "brand/nyx/defaults/nyx/4.jpg"],
  thinking: ["brand/nyx/actions/thinking/1.jpg", "brand/nyx/actions/thinking/2.jpg"],
  working: ["brand/nyx-working.jpg", "brand/nyx/actions/working/1.jpg"],
};

function nyxLookCalls() {
  return desktop.call.mock.calls.filter(([command]) => command === "nyx_look");
}

function dockPicture(): string {
  const dock = screen.getByRole("complementary", { name: "Nyx" });
  const media = dock.querySelector("video, img");
  return media?.getAttribute("poster") ?? media?.getAttribute("src") ?? "";
}

function emit(conversationId: string, event: ChatEvent) {
  act(() => api.handler?.({ conversationId, event }));
}

describe("activityOf", () => {
  it("names what the chat does, not each chunk of text", () => {
    expect(activityOf([], false)).toBe("hanging-out");
    expect(activityOf([{ kind: "user", text: "hi" }], true)).toBe("thinking");
    expect(activityOf([{ kind: "assistant", text: "Sure", streaming: true }], true)).toBe("thinking");
    expect(
      activityOf([{ kind: "tool", id: "t1", title: "web_fetch https://example.com", status: "running", detail: "" }], true),
    ).toBe("tool:web_fetch https://example.com");
    // No permission card waits in the log, so a finished tool reads as thinking.
    expect(
      activityOf([{ kind: "tool", id: "t2", title: "bash", status: "completed", detail: "ls" }], true),
    ).toBe("tool:bash");
    expect(activityOf([{ kind: "user", text: "rm -rf build" }], true)).not.toBe("working");
  });
});

describe("PoseCycle", () => {
  it("holds a pose while the set and mood hold and moves on one when either changes", () => {
    const cycle = new PoseCycle();
    expect(cycle.pick("pirate", "hanging-out", 5)).toBe(0);
    expect(cycle.pick("pirate", "hanging-out", 5)).toBe(0);
    expect(cycle.pick("pirate", "thinking", 5)).toBe(1);
    expect(cycle.pick("working", "working", 10)).toBe(0);
    expect(cycle.pick("pirate", "working", 5)).toBe(2);
    expect(cycle.pick("one", "working", 1)).toBe(0);
    expect(cycle.pick("one", "reading", 1)).toBe(0);
  });
});

describe("artUrl", () => {
  it("bundles her pictures and nothing else", async () => {
    expect(await artUrl("brand/nyx/defaults/pirate/1.jpg")).toContain("pirate/1.jpg");
    expect(await artUrl("brand/nyx-working.jpg")).toContain("nyx-working.jpg");
    expect(await artUrl("brand/nyx-gaming.jpg")).toBeNull();
    expect(await artUrl("brand/nyx/actions/gaming/2.jpg")).toBeNull();
    expect(await artUrl("brand/logo-mark.svg")).toBeNull();
    expect(await artUrl("../../etc/passwd")).toBeNull();
  });
});

describe("clipUrls", () => {
  it("maps Nyx card paths to release webm and mp4 URLs", () => {
    expect(clipUrls("brand/nyx-hanging-out.jpg")).toEqual({
      webm: `${NYX_ANIM_BASE}/nyx-hanging-out.webm`,
      mp4: `${NYX_ANIM_BASE}/nyx-hanging-out.mp4`,
    });
    expect(clipUrls("brand/nyx/actions/coding/2.jpg")).toEqual({
      webm: `${NYX_ANIM_BASE}/nyx__actions__coding__2.webm`,
      mp4: `${NYX_ANIM_BASE}/nyx__actions__coding__2.mp4`,
    });
    expect(clipUrls("brand/nyx/defaults/pirate/1.jpg")).toEqual({
      webm: `${NYX_ANIM_BASE}/nyx__defaults__pirate__1.webm`,
      mp4: `${NYX_ANIM_BASE}/nyx__defaults__pirate__1.mp4`,
    });
    expect(clipUrls("brand/logo-mark.svg")).toBeNull();
    expect(clipUrls("../../etc/passwd")).toBeNull();
    expect(clipUrls(null)).toBeNull();
  });
});

describe("Nyx in the chat", () => {
  beforeEach(() => {
    api.sendChat.mockReset();
    api.getSettings.mockReset().mockResolvedValue(SETTINGS);
    api.handler = null;
    desktop.call.mockReset().mockImplementation((command, args) => {
      if (command !== "nyx_look") return Promise.reject(new Error(`unexpected ${command}`));
      const mood = args?.tool !== undefined ? "working" : String(args?.mood);
      return Promise.resolve({ set: mood, poses: SETS[mood], explicit: false, mood });
    });
    window.innerWidth = 1280;
    // jsdom 31.3 has a fixed top-level media viewport: assigning innerWidth
    // does not resize it. Model the width queries from the test viewport.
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
        removeEventListener: (_type: string, listener: () => void) => window.removeEventListener("resize", listener),
      };
    });
  });

  afterEach(() => {
    window.innerWidth = 1024;
    vi.unstubAllGlobals();
  });

  it("shows her face in the empty chat and by Grok's replies", async () => {
    let finish: () => void = () => {};
    api.sendChat.mockImplementation(() => new Promise((resolve) => (finish = () => resolve("end_turn"))));
    const { container } = render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(container.querySelector(".nyx-face-96")).not.toBeNull());
    expect(container.querySelector(".nyx-face-96")?.getAttribute("src")).toContain("nyx-hanging-out.jpg");

    await userEvent.type(screen.getByLabelText("Message"), "hello{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalled());
    const id = api.sendChat.mock.calls[0][0];
    emit(id, { kind: "text", text: "Hi there" });
    const reply = await screen.findByText("Hi there");
    const row = reply.closest(".nyx-row");
    expect(row).not.toBeNull();
    expect(row?.querySelector(".nyx-face-32")).not.toBeNull();
    expect(screen.getByText("hello").closest(".nyx-row")).toBeNull();
    act(() => finish());
  });

  it("changes pose on a tool event and not on every chunk of text", async () => {
    let finish: () => void = () => {};
    api.sendChat.mockImplementation(() => new Promise((resolve) => (finish = () => resolve("end_turn"))));
    render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(dockPicture()).toContain("nyx-hanging-out.jpg"));

    await userEvent.type(screen.getByLabelText("Message"), "run the tests{Enter}");
    const id = await waitFor(() => api.sendChat.mock.calls[0][0]);
    await waitFor(() => expect(dockPicture()).toContain("thinking/1.jpg"));
    expect(screen.getByText("Thinking")).toBeVisible();
    const asked = nyxLookCalls().length;

    for (const text of ["Running ", "the ", "tests"]) emit(id, { kind: "text", text });
    await screen.findByText("Running the tests");
    expect(nyxLookCalls()).toHaveLength(asked);
    expect(dockPicture()).toContain("thinking/1.jpg");

    emit(id, { kind: "tool", id: "t1", title: "bash cargo test", status: "running", detail: "" });
    await waitFor(() => expect(dockPicture()).toContain("nyx-working.jpg"));
    expect(nyxLookCalls().at(-1)?.[1]).toEqual({ tool: "bash cargo test" });
    expect(screen.getByText("Working")).toBeVisible();

    // The same tool finishing is no new activity.
    emit(id, { kind: "tool", id: "t1", title: "bash cargo test", status: "done", detail: "ok" });
    expect(nyxLookCalls()).toHaveLength(asked + 1);

    // Back to thinking: that set moves on to its next pose.
    emit(id, { kind: "text", text: "All green." });
    await waitFor(() => expect(dockPicture()).toContain("thinking/2.jpg"));
    act(() => finish());
  });

  it("leaves the dock out on narrow windows and keeps the face", async () => {
    window.innerWidth = 700;
    const { container } = render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(container.querySelector(".nyx-face-96")).not.toBeNull());
    expect(screen.queryByRole("complementary", { name: "Nyx" })).toBeNull();

    // The dock may not be listening yet when the window widens; it must
    // still catch up rather than miss the change.
    act(() => {
      window.innerWidth = 1200;
      window.dispatchEvent(new Event("resize"));
    });
    expect(await screen.findByRole("complementary", { name: "Nyx" })).toBeVisible();
  });

  it("shows the side rail from 900px (compact at 1200px, wide at 1280px+), and hides below 900px", async () => {
    const { unmount } = render(<Chat onOpenSettings={() => {}} side={<p>Side cards</p>} />);
    const dock = await screen.findByRole("complementary", { name: "Nyx" });
    const column = dock.parentElement;
    expect(column).toHaveClass("chat-side");
    expect(column).toContainElement(screen.getByText("Side cards"));
    unmount();

    window.innerWidth = 1200;
    const mid = render(<Chat onOpenSettings={() => {}} side={<p>Side cards</p>} />);
    expect(await screen.findByRole("complementary", { name: "Nyx" })).toBeVisible();
    expect(screen.getByText("Side cards")).toBeVisible();
    mid.unmount();

    window.innerWidth = 700;
    render(<Chat onOpenSettings={() => {}} side={<p>Side cards</p>} />);
    expect(screen.queryByRole("complementary", { name: "Nyx" })).toBeNull();
    expect(screen.queryByText("Side cards")).toBeNull();
  });

  it("puts Objectives beside chat on the left and the snapshot on the right in place of her", async () => {
    api.getSettings.mockResolvedValue({ ...SETTINGS, chatObjectives: true });
    const columns = { side: <p>Side cards</p>, left: <aside aria-label="Objectives" />, snapshot: <aside aria-label="Snapshot" /> };
    const { container, unmount } = render(<Chat onOpenSettings={() => {}} {...columns} />);
    const left = await screen.findByRole("complementary", { name: "Objectives" });
    const frame = container.querySelector(".chat-frame");
    expect(frame).toHaveClass("chat-first");
    expect(Array.from(frame?.children ?? []).map((el) => el.getAttribute("aria-label"))).toEqual([
      "Objectives",
      "Chat",
      "Snapshot",
    ]);
    expect(left).toBeVisible();
    await waitFor(() => expect(nyxLookCalls().length).toBeGreaterThan(0));
    expect(screen.queryByRole("complementary", { name: "Nyx" })).toBeNull();
    expect(screen.queryByText("Side cards")).toBeNull();
    unmount();

    window.innerWidth = 1000;
    const mid = render(<Chat onOpenSettings={() => {}} {...columns} />);
    expect(await screen.findByRole("complementary", { name: "Objectives" })).toBeVisible();
    expect(screen.queryByRole("complementary", { name: "Snapshot" })).toBeNull();
    mid.unmount();

    window.innerWidth = 800;
    const narrow = render(<Chat onOpenSettings={() => {}} {...columns} />);
    await waitFor(() => expect(narrow.container.querySelector(".chat-first")).not.toBeNull());
    expect(screen.queryByRole("complementary", { name: "Objectives" })).toBeNull();
    expect(screen.queryByRole("complementary", { name: "Snapshot" })).toBeNull();
    expect(screen.queryByRole("complementary", { name: "Nyx" })).toBeNull();
  });

  it("keeps her dock when Objectives beside chat is off, and on a paired browser", async () => {
    const columns = { left: <aside aria-label="Objectives" />, snapshot: <aside aria-label="Snapshot" /> };
    const { unmount } = render(<Chat onOpenSettings={() => {}} {...columns} />);
    expect(await screen.findByRole("complementary", { name: "Nyx" })).toBeVisible();
    expect(screen.queryByRole("complementary", { name: "Objectives" })).toBeNull();
    unmount();

    api.getSettings.mockResolvedValue({ ...SETTINGS, chatObjectives: true });
    render(<Chat onOpenSettings={() => {}} remote {...columns} />);
    expect(await screen.findByRole("complementary", { name: "Nyx" })).toBeVisible();
    expect(screen.queryByRole("complementary", { name: "Objectives" })).toBeNull();
  });

  it("lays out again when auto setup turns Objectives beside chat on or off while the chat is open", async () => {
    const columns = { left: <aside aria-label="Objectives" />, snapshot: <aside aria-label="Snapshot" /> };
    const view = render(<Chat onOpenSettings={() => {}} {...columns} tuned={{ n: 1 }} />);
    expect(await screen.findByRole("complementary", { name: "Nyx" })).toBeVisible();
    const lane = screen.getByRole("region", { name: "Chat" });
    const box = screen.getByLabelText("Message");
    await userEvent.type(box, "half a thought");

    // Yes on the wide-screen offer: a new auto setup reply, the chat still open.
    api.getSettings.mockResolvedValue({ ...SETTINGS, chatObjectives: true });
    view.rerender(<Chat onOpenSettings={() => {}} {...columns} tuned={{ n: 2 }} />);
    expect(await screen.findByRole("complementary", { name: "Objectives" })).toBeVisible();
    expect(screen.queryByRole("complementary", { name: "Nyx" })).toBeNull();
    // The lane moved rather than starting over: same box, same draft, focus kept.
    expect(screen.getByRole("region", { name: "Chat" })).toBe(lane);
    expect(screen.getByLabelText("Message")).toBe(box);
    expect(box).toHaveValue("half a thought");
    expect(box).toHaveFocus();
    await userEvent.clear(box);

    // "undo that", typed in this chat, puts it back.
    api.getSettings.mockResolvedValue(SETTINGS);
    auto.settingAsk.mockResolvedValueOnce("Objectives beside chat is off again.");
    await userEvent.type(screen.getByLabelText("Message"), "undo that{Enter}");
    expect(await screen.findByText("Objectives beside chat is off again.")).toBeVisible();
    expect(await screen.findByRole("complementary", { name: "Nyx" })).toBeVisible();
    expect(screen.queryByRole("complementary", { name: "Objectives" })).toBeNull();
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("gives the agent window no column, side cards or dock", async () => {
    const { container } = render(<Chat onOpenSettings={() => {}} embedded side={<p>Side cards</p>} />);
    await waitFor(() => expect(nyxLookCalls().length).toBeGreaterThan(0));
    expect(container.querySelector(".chat-frame, .chat-side")).toBeNull();
    expect(screen.queryByText("Side cards")).toBeNull();
    expect(screen.queryByRole("complementary", { name: "Nyx" })).toBeNull();
  });

  it("shows no Nyx at all for a voice with no art", async () => {
    desktop.call.mockReset().mockResolvedValue(null);
    const { container } = render(<Chat onOpenSettings={() => {}} />);
    await waitFor(() => expect(nyxLookCalls()).toHaveLength(1));
    expect(container.querySelector(".nyx-face")).toBeNull();
    expect(screen.queryByRole("complementary", { name: "Nyx" })).toBeNull();
    expect(screen.getByText(CHAT_EMPTY)).toBeVisible();
  });
});

function preset(id: string, name: string, custom = false): Preset {
  return {
    id,
    name,
    description: `${name}'s voice.`,
    sample: "",
    toneRules: "",
    emoji: "none",
    verbosity: "normal",
    explicit: false,
    custom,
  };
}

describe("Personality tiles", () => {
  it("show each voice's picture, and none for a voice with no art", async () => {
    api.getPersonalities.mockResolvedValue({
      current: "nyx",
      presets: [preset("nyx", "Nyx"), preset("pirate", "Pirate"), preset("pirate-copy", "Pirate copy", true)],
      problems: [],
      explicit: false,
      ageCheck: false,
      heat: "cheeky",
      dynamicChat: true,
    });
    desktop.call.mockReset().mockImplementation((command, args) => {
      expect(command).toBe("nyx_tiles");
      expect(args).toEqual({ ids: ["nyx", "pirate", "pirate-copy"] });
      return Promise.resolve({
        nyx: "brand/nyx-hanging-out.jpg",
        pirate: "brand/nyx/defaults/pirate/1.jpg",
      });
    });
    render(<Personality />);
    const pirate = await screen.findByRole("listitem", { name: "Pirate" });
    await waitFor(() => expect(pirate.querySelector(".persona-thumb")).not.toBeNull());
    const pirateThumb = pirate.querySelector(".persona-thumb");
    expect(pirateThumb?.getAttribute("poster") ?? pirateThumb?.getAttribute("src")).toContain("pirate/1.jpg");
    const nyxThumb = screen.getByRole("listitem", { name: "Nyx" }).querySelector(".persona-thumb");
    expect(nyxThumb?.getAttribute("poster") ?? nyxThumb?.getAttribute("src")).toContain("nyx-hanging-out.jpg");
    expect(screen.getByRole("listitem", { name: "Pirate copy" }).querySelector(".persona-thumb")).toBeNull();
  });
});
