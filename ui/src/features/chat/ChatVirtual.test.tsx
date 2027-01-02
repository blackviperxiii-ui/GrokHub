import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ComponentProps } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatEvent } from "../../api";

const { api, markdownRenderCounts, chatListeners } = vi.hoisted(() => ({
  api: {
    getStartChat: vi.fn(),
    getSettings: vi.fn(),
    getBehavior: vi.fn(),
    getQueue: vi.fn(),
    helperQuestions: vi.fn(),
    loadChat: vi.fn(),
    closeChat: vi.fn(() => Promise.resolve()),
    sendChat: vi.fn(),
    steerChat: vi.fn(),
    onChatEvent: vi.fn(),
    onEventGap: vi.fn(() => Promise.resolve(() => {})),
    onTasksChanged: vi.fn(() => Promise.resolve(() => {})),
    onFileDrop: vi.fn(() => Promise.resolve(() => {})),
  },
  markdownRenderCounts: new Map<string, number>(),
  chatListeners: new Set<(ev: { conversationId: string; event: ChatEvent }) => void>(),
}));

vi.mock("../../api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api")>();
  return { ...actual, ...api };
});

vi.mock("../../voiceSession", () => ({
  useVoiceSession: () => ({
    state: "idle",
    caption: "",
    muted: false,
    error: null,
    toggleMic: vi.fn(),
    toggleMute: vi.fn(),
    setMuted: vi.fn(),
    stopSpeaking: vi.fn(),
  }),
}));

vi.mock("../../Markdown", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../Markdown")>();
  const RealMarkdown = actual.Markdown;
  return {
    ...actual,
    Markdown: (props: ComponentProps<typeof RealMarkdown>) => {
      markdownRenderCounts.set(props.text, (markdownRenderCounts.get(props.text) ?? 0) + 1);
      return <RealMarkdown {...props} />;
    },
  };
});

import { Chat } from "../../Chat";
import { revealInLog } from "./revealInLog";

type ResizeCb = (entries: ResizeObserverEntry[]) => void;

function emitChatEvent(conversationId: string, event: ChatEvent) {
  for (const cb of chatListeners) cb({ conversationId, event });
}

function buildTranscriptLines(count: number) {
  const lines: Array<{ role: "user" | "assistant"; text: string }> = [];
  for (let i = 0; i < count; i++) {
    if (i % 2 === 0) {
      lines.push({
        role: "user",
        text: `User message #${i}`,
      });
    } else if (i === 7) {
      lines.push({
        role: "assistant",
        text: `Matched reply needle-top-alpha #7\n\n\`\`\`ts\nconst revealedToken = 7;\n\`\`\``,
      });
    } else if (i === count - 5) {
      lines.push({
        role: "assistant",
        text: `Bottom reply #${i}\n\n\`\`\`ts\nconst bottomToken = ${i};\n\`\`\``,
      });
    } else {
      lines.push({
        role: "assistant",
        text: `Assistant reply #${i}: routine summary line.`,
      });
    }
  }
  return lines;
}

describe("Chat message list virtualization", () => {
  let clipboardWriteText: ReturnType<typeof vi.fn>;
  let resizeCallbacks: ResizeCb[] = [];
  let clientHeightOverride = 520;
  let scrollHeightOverride: number | null = null;
  const origClientHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
  const origScrollHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollHeight");

  beforeEach(() => {
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      cb(performance.now());
      return 1;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});
    markdownRenderCounts.clear();
    chatListeners.clear();
    resizeCallbacks = [];
    clientHeightOverride = 520;
    scrollHeightOverride = null;

    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      get() {
        return this.classList?.contains("log") ? clientHeightOverride : 0;
      },
      configurable: true,
    });
    Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
      get() {
        if (!this.classList?.contains("log")) return 0;
        if (scrollHeightOverride !== null) return scrollHeightOverride;
        const inner = this.querySelector(".log-virtual-list") as HTMLElement | null;
        return inner ? Math.max(clientHeightOverride, Number.parseInt(inner.style.height || "0", 10)) : clientHeightOverride;
      },
      configurable: true,
    });

    clipboardWriteText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText: clipboardWriteText },
      configurable: true,
    });

    class MockResizeObserver {
      constructor(cb: ResizeCb) {
        resizeCallbacks.push(cb);
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal("ResizeObserver", MockResizeObserver);

    api.getSettings.mockResolvedValue({
      hasApiKey: true,
      signedIn: true,
      model: "grok-4",
      showThinking: true,
      alwaysCollapseThoughts: false,
    });
    api.getBehavior.mockResolvedValue({
      behavior: { autocomplete: false, composerGlow: false },
    });
    api.getQueue.mockResolvedValue({ items: [], todos: [] });
    api.helperQuestions.mockResolvedValue([]);
    api.sendChat.mockImplementation(() => new Promise(() => {}));
    api.steerChat.mockResolvedValue(true);
    api.onChatEvent.mockImplementation(
      (cb: (payload: { conversationId: string; event: ChatEvent }) => void) => {
        chatListeners.add(cb);
        return Promise.resolve(() => {
          chatListeners.delete(cb);
        });
      },
    );
    window.HTMLElement.prototype.scrollIntoView = vi.fn();
  });

  afterEach(() => {
    if (origClientHeightDesc) {
      Object.defineProperty(HTMLElement.prototype, "clientHeight", origClientHeightDesc);
    }
    if (origScrollHeightDesc) {
      Object.defineProperty(HTMLElement.prototype, "scrollHeight", origScrollHeightDesc);
    }
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  it("mounts only a bounded virtual window for a 2,000-message fixture", async () => {
    api.getStartChat.mockResolvedValue({
      id: "chat-virtual-2k",
      title: "2k virtual chat",
      lines: buildTranscriptLines(2000),
    });

    const { container } = render(<Chat onOpenSettings={() => {}} active />);
    await screen.findByText(/Bottom reply #1995/);

    const mountedRows = container.querySelectorAll(".log-virtual-row");
    expect(mountedRows.length).toBeGreaterThan(0);
    expect(mountedRows.length).toBeLessThan(80);
    expect(screen.queryByText(/Matched reply needle-top-alpha #7/)).toBeNull();

    const virtualList = container.querySelector(".log-virtual-list") as HTMLElement | null;
    expect(virtualList).not.toBeNull();
    expect(Number.parseInt(virtualList?.style.height || "0", 10)).toBeGreaterThan(50000);
  });

  it("preserves pin-to-bottom auto-scroll when at bottom and keeps scrollTop when scrolled up", async () => {
    api.getStartChat.mockResolvedValue({
      id: "chat-virtual-pin",
      title: "pin chat",
      lines: buildTranscriptLines(2000),
    });

    render(<Chat onOpenSettings={() => {}} active />);
    await screen.findByText(/Assistant reply #1999/);

    const log = screen.getByRole("log");
    clientHeightOverride = 500;
    scrollHeightOverride = 120000;

    act(() => {
      for (const cb of resizeCallbacks) cb([]);
    });
    expect(log.scrollTop).toBe(119500);

    // Scroll up away from the bottom and verify late growth does not pull back down.
    fireEvent.wheel(log, { deltaY: -40 });
    log.scrollTop = 2400;
    fireEvent.scroll(log);
    expect(screen.getByRole("button", { name: "Jump to latest" })).toBeVisible();

    scrollHeightOverride = 120400;
    act(() => {
      emitChatEvent("chat-virtual-pin", {
        kind: "text",
        text: " streamed delta",
      });
      for (const cb of resizeCallbacks) cb([]);
    });
    expect(log.scrollTop).toBe(2400);

    // Scrolling back within the bottom threshold re-pins and follows growth again.
    log.scrollTop = scrollHeightOverride - 500 - 10;
    fireEvent.scroll(log);
    expect(screen.queryByRole("button", { name: "Jump to latest" })).toBeNull();
    scrollHeightOverride = 120900;
    act(() => {
      for (const cb of resizeCallbacks) cb([]);
    });
    expect(log.scrollTop).toBe(120400);
  });

  it("stops following the end to reveal an element above the view", async () => {
    api.getStartChat.mockResolvedValue({ id: "chat-virtual-reveal", title: "reveal chat", lines: buildTranscriptLines(2000) });
    render(<Chat onOpenSettings={() => {}} active />);
    const target = await screen.findByText(/Assistant reply #1999/);
    const log = screen.getByRole("log");
    clientHeightOverride = 500;
    scrollHeightOverride = 120000;
    const grow = () => act(() => { for (const cb of resizeCallbacks) cb([]); });
    grow();
    expect(log.scrollTop).toBe(119500);

    target.scrollIntoView = vi.fn();
    target.getBoundingClientRect = () => new DOMRect(0, 100, 300, 30);
    act(() => revealInLog(target, { block: "nearest", behavior: "smooth" }));
    expect(target.scrollIntoView).toHaveBeenCalledExactlyOnceWith({ block: "nearest", behavior: "smooth" });
    expect(screen.queryByRole("button", { name: "Jump to latest" })).toBeNull();

    target.getBoundingClientRect = () => new DOMRect(0, -300, 300, 30);
    act(() => revealInLog(target, { block: "nearest", behavior: "smooth" }));
    log.scrollTop = 119495;
    fireEvent.scroll(log);
    expect(screen.getByRole("button", { name: "Jump to latest" })).toBeVisible();
    log.scrollTop = 119200;
    fireEvent.scroll(log);
    scrollHeightOverride = 120400;
    grow();
    expect(log.scrollTop).toBe(119200);
  });

  it("reveals off-screen matches via Find-in-chat, preserves Copy before and after, and renders steered messages without a Steered badge", async () => {
    api.getStartChat.mockResolvedValue({
      id: "chat-virtual-find-copy",
      title: "find copy chat",
      lines: buildTranscriptLines(2000),
    });

    const { container } = render(<Chat onOpenSettings={() => {}} active />);
    await screen.findByText(/Bottom reply #1995/);

    // Copy works on initially visible message #1995.
    const bottomCopyBtn = screen.getByRole("button", { name: "Copy" });
    fireEvent.click(bottomCopyBtn);
    await waitFor(() => {
      expect(clipboardWriteText).toHaveBeenCalledWith("const bottomToken = 1995;");
    });

    // Start an active turn so busyRef.current becomes true, then steer while busy.
    const composer = screen.getByLabelText("Message");
    fireEvent.change(composer, { target: { value: "start turn" } });
    fireEvent.keyDown(composer, { key: "Enter" });
    await screen.findByText("start turn");

    fireEvent.change(composer, { target: { value: "steer now" } });
    fireEvent.keyDown(composer, { key: "Enter" });
    await screen.findByText("steer now");
    expect(container.querySelector(".steer-badge")).toBeNull();
    expect(screen.queryByText("Steered")).toBeNull();

    // Open Find-in-chat and search for off-screen message #7.
    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    const findInput = await screen.findByPlaceholderText(/Find/i);
    fireEvent.change(findInput, { target: { value: "needle-top-alpha" } });

    const revealedText = await screen.findByText(/Matched reply needle-top-alpha #7/);
    const revealedBubble = revealedText.closest(".bubble");
    expect(revealedBubble?.getAttribute("data-find")).toBe("current");

    // Copy works on the newly revealed off-screen code block too.
    const allCopyBtns = Array.from(container.querySelectorAll("button.md-copy"));
    expect(allCopyBtns.length).toBeGreaterThan(0);
    fireEvent.click(allCopyBtns[0]);
    await waitFor(() => {
      expect(clipboardWriteText).toHaveBeenCalledWith("const revealedToken = 7;");
    });
  });

  it("keeps untouched memoized message rows from re-rendering while chunks stream", async () => {
    api.getStartChat.mockResolvedValue({
      id: "chat-virtual-memo",
      title: "memo chat",
      lines: [
        { role: "user", text: "First question" },
        { role: "assistant", text: "Untouched prior reply" },
      ],
    });

    render(<Chat onOpenSettings={() => {}} active />);
    await screen.findByText("Untouched prior reply");
    expect(markdownRenderCounts.get("Untouched prior reply")).toBe(1);

    const composer = screen.getByLabelText("Message");
    fireEvent.change(composer, { target: { value: "stream next" } });
    fireEvent.keyDown(composer, { key: "Enter" });
    await screen.findByText("stream next");

    const rendersBeforeStreaming = markdownRenderCounts.get("Untouched prior reply");
    for (let k = 0; k < 20; k++) {
      act(() => {
        emitChatEvent("chat-virtual-memo", {
          kind: "text",
          text: ` chunk-${k}`,
        });
      });
    }

    await screen.findByText(/chunk-19/);
    expect(markdownRenderCounts.get("Untouched prior reply")).toBe(rendersBeforeStreaming);
  });

  it("auto-expands and highlights grouped commentary when found via Find-in-chat", async () => {
    api.getStartChat.mockResolvedValue({
      id: "chat-virtual-grouped-find",
      title: "grouped find",
      lines: [
        { role: "user", text: "refactor it" },
        { role: "assistant", text: "Intermediate unique-commentary-token step." },
        { role: "tools", text: "read_file, edit_file" },
        { role: "assistant", text: "All done." },
      ],
    });
    render(<Chat onOpenSettings={() => {}} active />);
    await screen.findByText("All done.");
    expect(screen.queryByText(/unique-commentary-token/)).toBeNull();

    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    const findInput = await screen.findByPlaceholderText(/Find/i);
    fireEvent.change(findInput, { target: { value: "unique-commentary-token" } });

    const commentary = await screen.findByText(/unique-commentary-token/);
    expect(commentary.closest('[data-node="commentary"]')).not.toBeNull();
  });
});
