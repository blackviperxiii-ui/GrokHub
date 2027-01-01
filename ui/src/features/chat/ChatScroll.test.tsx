import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

async function flushFollowFrames() {
  await act(async () => {
    await new Promise<void>((resolve) => {
      requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
    });
  });
}
import type { Settings } from "../../api";

const api = vi.hoisted(() => ({
  getStartChat: vi.fn(),
  getSettings: vi.fn(),
  loadChat: vi.fn(),
  closeChat: vi.fn(() => Promise.resolve()),
  sendChat: vi.fn(),
  onChatEvent: vi.fn(() => Promise.resolve(() => {})),
  onEventGap: vi.fn(() => Promise.resolve(() => {})),
  onTasksChanged: vi.fn(() => Promise.resolve(() => {})),
  helperQuestions: vi.fn(() => Promise.resolve([])),
  getQueue: vi.fn(() => Promise.resolve(null)),
  getCapabilities: vi.fn(() => Promise.resolve({ grokSignIn: false, tray: true })),
  getProfile: vi.fn(() => Promise.resolve({ shownName: "", avatarUrl: null })),
  getNyxFace: vi.fn(() => Promise.resolve(null)),
  quickChips: vi.fn(() => Promise.resolve([])),
  replyPick: vi.fn(() => Promise.resolve(null)),
  listChatTabs: vi.fn(() => Promise.resolve([])),
  listArchivedChats: vi.fn(() => Promise.resolve([])),
  listDeletedChats: vi.fn(() => Promise.resolve([])),
  onFileDrop: vi.fn(() => Promise.resolve(() => {})),
  getLiveWall: vi.fn(() => Promise.resolve(null)),
}));

vi.mock("../../api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api")>();
  return { ...actual, ...api };
});
vi.mock("./voiceSession", () => ({
  useVoiceSession: () => ({
    state: "idle",
    caption: "",
    feed: () => {},
    start: () => {},
    stop: () => {},
  }),
}));

import { Chat } from "../../Chat";

const SETTINGS: Settings = {
  closeToTray: true,
  hasApiKey: true,
  signedIn: null,
  workspace: "",
  workspacePath: "/work",
  approvals: "always",
  desktopControl: false,
  theme: "system",
  version: "3.8.0",
  summonHotkey: false,
  notifications: true,
  dockPanels: false,
  dockLayout: { panes: [{ tabs: ["chat"], active: 0, share: 1000, id: "pane-1" }], focused: 0 },
};

describe("Chat pinned bottom scroll", () => {
  let resizeCallbacks: ResizeObserverCallback[] = [];
  const origResizeObserver = globalThis.ResizeObserver;

  beforeEach(() => {
    vi.clearAllMocks();
    resizeCallbacks = [];
    globalThis.ResizeObserver = class MockResizeObserver {
      constructor(cb: ResizeObserverCallback) {
        resizeCallbacks.push(cb);
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;
    api.getSettings.mockResolvedValue(SETTINGS);
    api.getStartChat.mockResolvedValue({
      id: "chat-scroll-1",
      title: "long chat",
      lines: [
        { role: "user", text: "first message" },
        { role: "assistant", text: "last message with image" },
      ],
      earlier: 0,
    });
  });

  afterEach(() => {
    globalThis.ResizeObserver = origResizeObserver;
  });

  it("re-snaps on late +400px height changes while pinned and preserves scroll when scrolled up", async () => {
    let clientHeight = 500;
    let scrollHeight = 1000;
    const { rerender } = render(<Chat onOpenSettings={() => {}} active />);
    await screen.findByText("last message with image");

    const log = screen.getByRole("log");
    Object.defineProperty(log, "clientHeight", { configurable: true, get: () => clientHeight });
    Object.defineProperty(log, "scrollHeight", { configurable: true, get: () => scrollHeight });

    // Initial snap places scrollTop at bottom (1000 - 500 = 500).
    resizeCallbacks.forEach((cb) => cb([], {} as ResizeObserver));
    await flushFollowFrames();
    expect(log.scrollTop).toBe(500);

    // Late +400px height change (e.g. image/markdown/companion load) re-snaps while pinned.
    scrollHeight = 1400;
    resizeCallbacks.forEach((cb) => cb([], {} as ResizeObserver));
    await flushFollowFrames();
    expect(log.scrollTop).toBe(900);

    // User scrolls up intentionally (wheel) -> unpins and shows Jump to latest.
    fireEvent.wheel(log, { deltaY: -40 });
    log.scrollTop = 200;
    fireEvent.scroll(log);
    expect(screen.getByRole("button", { name: "Jump to latest" })).toBeVisible();

    // Another late +400px height change does NOT yank the user away from 200.
    scrollHeight = 1800;
    resizeCallbacks.forEach((cb) => cb([], {} as ResizeObserver));
    await flushFollowFrames();
    expect(log.scrollTop).toBe(200);

    // Tab switch away & back while scrolled up preserves position.
    rerender(<Chat onOpenSettings={() => {}} active={false} />);
    rerender(<Chat onOpenSettings={() => {}} active />);
    expect(log.scrollTop).toBe(200);

    // Scrolling back to bottom re-pins; switching tab away & back snaps to bottom.
    log.scrollTop = 1300;
    fireEvent.scroll(log);
    expect(screen.queryByRole("button", { name: "Jump to latest" })).toBeNull();
    scrollHeight = 2000;
    rerender(<Chat onOpenSettings={() => {}} active={false} />);
    rerender(<Chat onOpenSettings={() => {}} active />);
    await flushFollowFrames();
    expect(log.scrollTop).toBe(1500);
  });

  it("an old wheel tick at the end does not let later growth un-pin the log", async () => {
    let clientHeight = 500;
    let scrollHeight = 1000;
    render(<Chat onOpenSettings={() => {}} active />);
    await screen.findByText("last message with image");

    const log = screen.getByRole("log");
    Object.defineProperty(log, "clientHeight", { configurable: true, get: () => clientHeight });
    Object.defineProperty(log, "scrollHeight", { configurable: true, get: () => scrollHeight });
    resizeCallbacks.forEach((cb) => cb([], {} as ResizeObserver));
    await flushFollowFrames();
    expect(log.scrollTop).toBe(500);

    // A wheel tick while already at the end moves nothing.
    fireEvent.wheel(log, { deltaY: 40 });

    // A second later a reply grows the log, and its scroll event lands before the re-snap.
    const now = performance.now.bind(performance);
    const later = vi.spyOn(performance, "now").mockImplementation(() => now() + 1000);
    try {
      scrollHeight = 1400;
      fireEvent.scroll(log);
      await flushFollowFrames();
    } finally {
      later.mockRestore();
    }
    expect(log.scrollTop).toBe(900);
    expect(screen.queryByRole("button", { name: "Jump to latest" })).toBeNull();
  });

  it("Jump to latest re-pins after the user scrolls up", async () => {
    let clientHeight = 500;
    let scrollHeight = 1000;
    render(<Chat onOpenSettings={() => {}} active />);
    await screen.findByText("last message with image");

    const log = screen.getByRole("log");
    Object.defineProperty(log, "clientHeight", { configurable: true, get: () => clientHeight });
    Object.defineProperty(log, "scrollHeight", { configurable: true, get: () => scrollHeight });
    resizeCallbacks.forEach((cb) => cb([], {} as ResizeObserver));
    await flushFollowFrames();
    expect(log.scrollTop).toBe(500);

    fireEvent.wheel(log, { deltaY: -40 });
    log.scrollTop = 100;
    fireEvent.scroll(log);
    const jump = screen.getByRole("button", { name: "Jump to latest" });
    scrollHeight = 1600;
    fireEvent.click(jump);
    await flushFollowFrames();
    expect(log.scrollTop).toBe(1100);
    expect(screen.queryByRole("button", { name: "Jump to latest" })).toBeNull();
  });

  it("keeps scrollTop when scrolled up and stays pinned when expanding/collapsing grouped activity", async () => {
    api.getStartChat.mockResolvedValue({
      id: "chat-scroll-group",
      title: "grouped scroll",
      lines: [
        { role: "user", text: "investigate" },
        { role: "assistant", text: "Mid-run commentary line" },
        { role: "tools", text: "read_file, grep_files" },
        { role: "assistant", text: "Done." },
      ],
      earlier: 0,
    });
    let clientHeight = 500;
    let scrollHeight = 1000;
    render(<Chat onOpenSettings={() => {}} active />);
    await screen.findByText("Done.");

    const log = screen.getByRole("log");
    Object.defineProperty(log, "clientHeight", { configurable: true, get: () => clientHeight });
    Object.defineProperty(log, "scrollHeight", { configurable: true, get: () => scrollHeight });
    resizeCallbacks.forEach((cb) => cb([], {} as ResizeObserver));
    await flushFollowFrames();
    expect(log.scrollTop).toBe(500);

    // Scroll up, expand grouped activity, verify user is not yanked down.
    fireEvent.wheel(log, { deltaY: -40 });
    log.scrollTop = 180;
    fireEvent.scroll(log);
    const toggle = screen.getByRole("button", { name: /Worked · 2 tools/ });
    fireEvent.click(toggle);
    await screen.findByText("Mid-run commentary line");
    scrollHeight = 1300;
    resizeCallbacks.forEach((cb) => cb([], {} as ResizeObserver));
    await flushFollowFrames();
    expect(log.scrollTop).toBe(180);

    // Re-pin and collapse: remains pinned at bottom.
    log.scrollTop = 800;
    fireEvent.scroll(log);
    fireEvent.click(toggle);
    scrollHeight = 1000;
    resizeCallbacks.forEach((cb) => cb([], {} as ResizeObserver));
    await flushFollowFrames();
    expect(log.scrollTop).toBe(500);
  });
});
