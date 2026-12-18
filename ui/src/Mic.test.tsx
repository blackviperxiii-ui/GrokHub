import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Settings, HeardWords } from "./api";

const api = vi.hoisted(() => ({
  transcribe: vi.fn<(wav: string, conversationId?: string | null) => Promise<HeardWords>>(),
  sendChat: vi.fn<(...args: unknown[]) => Promise<string>>(),
  loadChat: vi.fn<(id: string, limit?: number) => Promise<unknown>>(),
}));

vi.mock("./api", async () => {
  const { chatTabApiStubs } = await import("./chatTabApiStubs");
  return {
  ...chatTabApiStubs(),
  quickChips: () => Promise.resolve([]),
  chipOutcome: () => Promise.resolve(true),
  // No chat saved from an earlier launch.
  getStartChat: () => Promise.resolve(null),
  loadChat: api.loadChat,
  transcribe: api.transcribe,
  sendChat: api.sendChat,
  getSettings: () =>
    Promise.resolve({
      closeToTray: true,
      hasApiKey: true,
      workspace: "",
      workspacePath: "/home/user",
      approvals: "always",
      desktopControl: false,
      theme: "system",
      version: "3.5.0",
      summonHotkey: false,
      notifications: true,
      dockPanels: false,
      dockLayout: { panes: [{ tabs: ["chat"], active: 0, share: 1000, id: "pane-1" }], focused: 0 },
    } satisfies Settings),
  saveSettings: vi.fn(),
  answerElicit: vi.fn(),
  cancelChat: vi.fn(),
  closeChat: vi.fn(() => Promise.resolve()),
  onChatEvent: () => Promise.resolve(() => {}),
  helperQuestions: () => Promise.resolve([]),
  onEventGap: () => Promise.resolve(() => {}),
  // Attachments have their own tests (AttachChips.test.tsx).
  onFileDrop: () => Promise.resolve(() => {}),
  stageAttachment: vi.fn(),
  stageAttachmentPaths: vi.fn(),
  pickAttachments: vi.fn(),
  removeAttachment: vi.fn(),
};
});

import { Chat } from "./Chat";
import { appendDraft, capNote, closeMic, Mic, MIC_DENIED, NOTHING_HEARD, TAP_MS } from "./Mic";

/** A fake mic at 48 kHz: `feed` plays samples into the open recording. */
function fakeMic() {
  const mic = {
    processor: null as { onaudioprocess: ((e: unknown) => void) | null } | null,
    stopped: 0,
    closed: 0,
    feed(samples: Float32Array) {
      act(() => mic.processor?.onaudioprocess?.({ inputBuffer: { getChannelData: () => samples } }));
    },
  };
  const stream = { getTracks: () => [{ stop: () => (mic.stopped += 1) }] };
  const getUserMedia = vi.fn((_: MediaStreamConstraints) => Promise.resolve(stream));
  class FakeContext {
    sampleRate = 48000;
    destination = {};
    createMediaStreamSource() {
      return { connect: () => {}, disconnect: () => {} };
    }
    createScriptProcessor() {
      const node = { onaudioprocess: null, connect: () => {}, disconnect: () => {} };
      mic.processor = node;
      return node;
    }
    close() {
      mic.closed += 1;
      return Promise.resolve();
    }
  }
  vi.stubGlobal("AudioContext", FakeContext);
  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true,
    value: { getUserMedia },
  });
  return Object.assign(mic, { getUserMedia });
}

function decode(base64: string): DataView {
  const raw = atob(base64);
  const bytes = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
  return new DataView(bytes.buffer);
}

const MIC = /hold to talk/i;

/** Long enough that letting go ends a hold, not a tap. */
function later() {
  vi.setSystemTime(Date.now() + TAP_MS + 200);
}

/** Let go of a hold using the active mouse pointer (jsdom reserves id 1). */
function letGo(button: HTMLElement) {
  later();
  fireEvent.pointerUp(button, { pointerId: 1, pointerType: "mouse" });
}

/** The page hides (minimized, sent to the tray, another tab). */
function setHidden(hidden: boolean) {
  Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
}

describe("push to talk", () => {
  beforeEach(() => {
    api.transcribe.mockReset();
    api.sendChat.mockReset();
    api.loadChat.mockReset();
    // Only the clock is fake, and it still runs: `later` jumps it past a tap.
    vi.useFakeTimers({ toFake: ["Date"], shouldAdvanceTime: true });
  });
  afterEach(async () => {
    await closeMic();
    vi.useRealTimers();
    vi.unstubAllGlobals();
    Reflect.deleteProperty(document, "hidden");
  });

  it("holding records, letting go transcribes into the draft and sends nothing", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "open the build log", line: null });
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(await screen.findByLabelText("Message"), "please");

    const button = await screen.findByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    expect(screen.getByRole("button", { name: /Listening/ })).toHaveAttribute("aria-pressed", "true");
    // While held, a listening orb takes the mic glyph's place; the button still names it.
    expect(button.querySelector("canvas.orb")).toHaveAttribute("aria-hidden", "true");
    expect(button.querySelector("svg")).toBeNull();
    // 4800 samples at 48 kHz is 0.1 s: 1600 at 16 kHz.
    mic.feed(new Float32Array(4800).fill(0.25));
    letGo(button);

    await waitFor(() => expect(api.transcribe).toHaveBeenCalledTimes(1));
    const wav = decode(api.transcribe.mock.calls[0][0]);
    expect(wav.getUint32(24, true)).toBe(16000);
    expect(wav.getUint32(40, true)).toBe(3200);
    expect(wav.getInt16(44, true)).toBe(8191);
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue("please open the build log"));
    expect(api.sendChat).not.toHaveBeenCalled();
    // The mic stays open for the next hold, and closes with the chat.
    expect(mic.stopped).toBe(0);
    await closeMic();
    expect(mic.stopped).toBe(1);
    expect(mic.closed).toBe(1);
  });

  it("asks for echo cancellation, noise suppression and level control", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "hi", line: null });
    render(<Chat onOpenSettings={() => {}} />);
    const button = await screen.findByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    expect(mic.getUserMedia.mock.calls[0][0]).toEqual({
      audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
    });
    mic.feed(new Float32Array(480).fill(0.1));
    letGo(button);
    await waitFor(() => expect(api.transcribe).toHaveBeenCalledTimes(1));
  });

  it("the next hold starts at once and keeps the moment before the press", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "one", line: null });
    render(<Chat onOpenSettings={() => {}} />);
    const button = await screen.findByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    mic.feed(new Float32Array(4800).fill(0.25));
    letGo(button);
    await waitFor(() => expect(api.transcribe).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(button).not.toBeDisabled());

    // Talking just before the second press: the first word starts early.
    mic.feed(new Float32Array(4800).fill(0.5));
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(button).toHaveAttribute("aria-pressed", "true"));
    mic.feed(new Float32Array(4800).fill(0.25));
    letGo(button);
    await waitFor(() => expect(api.transcribe).toHaveBeenCalledTimes(2));
    expect(mic.getUserMedia).toHaveBeenCalledTimes(1);
    const wav = decode(api.transcribe.mock.calls[1][0]);
    expect(wav.getUint32(40, true)).toBe(6400);
    expect(wav.getInt16(44, true)).toBe(16383);
  });

  it("the last word, said as you let go, is kept", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "done", line: null });
    render(<Chat onOpenSettings={() => {}} />);
    const button = await screen.findByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    mic.feed(new Float32Array(4800).fill(0.25));
    letGo(button);
    // Still arriving just after the release.
    mic.feed(new Float32Array(4800).fill(0.25));
    await waitFor(() => expect(api.transcribe).toHaveBeenCalledTimes(1));
    expect(decode(api.transcribe.mock.calls[0][0]).getUint32(40, true)).toBe(6400);
  });

  it("Ctrl+G holds to talk too", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "hello", line: null });
    render(<Chat onOpenSettings={() => {}} />);
    fireEvent.keyDown(window, { key: "g", ctrlKey: true });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    mic.feed(new Float32Array(480).fill(0.1));
    later();
    fireEvent.keyUp(window, { key: "g", ctrlKey: true });
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue("hello"));
  });

  it("a Ctrl+G hold ends when the window loses focus, with no key let go", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "said before switching away", line: null });
    render(<Chat onOpenSettings={() => {}} />);
    fireEvent.keyDown(window, { key: "g", ctrlKey: true });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    expect(screen.getByRole("button", { name: /Listening/ })).toHaveAttribute("aria-pressed", "true");
    mic.feed(new Float32Array(4800).fill(0.25));
    fireEvent.blur(window);
    await waitFor(() => expect(api.transcribe).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue("said before switching away"));
    expect(screen.getByRole("button", { name: MIC })).toHaveAttribute("aria-pressed", "false");
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("a permission prompt that takes focus before the mic opens does not end the hold", async () => {
    const mic = fakeMic();
    let allow: () => void = () => {};
    const stream = { getTracks: () => [{ stop: () => {} }] };
    mic.getUserMedia.mockImplementation(() => new Promise((resolve) => (allow = () => resolve(stream as never))));
    api.transcribe.mockResolvedValue({ words: "what I said after Allow", line: null });
    render(<Chat onOpenSettings={() => {}} />);
    fireEvent.keyDown(window, { key: "g", ctrlKey: true });
    // The prompt opens and takes focus: no keyup reaches the page.
    fireEvent.blur(window);
    await act(async () => {
      allow();
    });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    expect(screen.getByRole("button", { name: /Listening/ })).toHaveAttribute("aria-pressed", "true");
    mic.feed(new Float32Array(4800).fill(0.25));
    later();
    fireEvent.keyUp(window, { key: "g" });
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue("what I said after Allow"));
    expect(api.transcribe).toHaveBeenCalledTimes(1);
  });

  it("a denied mic shows a note and sends nothing to transcribe", async () => {
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: {
        getUserMedia: vi.fn(() => Promise.reject(new DOMException("denied", "NotAllowedError"))),
      },
    });
    vi.stubGlobal("AudioContext", class {});
    render(<Chat onOpenSettings={() => {}} />);
    const button = await screen.findByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    letGo(button);
    expect(await screen.findByRole("alert")).toHaveTextContent(MIC_DENIED);
    expect(api.transcribe).not.toHaveBeenCalled();
  });

  it("the words are heard for this chat, and an on-device line shows as a hint, not the error line", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({
      words: "turn on the lights",
      line: "Heard on this computer with Parakeet v3 speech to text: this chat runs here.",
    });
    api.loadChat.mockResolvedValue({
      id: "shell-saved",
      title: "lights",
      lines: [{ role: "user", text: "are the lights on" }],
      earlier: 0,
    });
    const { rerender } = render(<Chat onOpenSettings={() => {}} />);
    rerender(<Chat onOpenSettings={() => {}} open={{ id: "shell-saved", n: 1 }} />);
    expect(await screen.findByText("are the lights on")).toBeVisible();
    const button = screen.getByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    mic.feed(new Float32Array(4800).fill(0.25));
    letGo(button);
    await waitFor(() => expect(api.transcribe).toHaveBeenCalledTimes(1));
    expect(api.transcribe.mock.calls[0][1]).toBe("shell-saved");
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue("turn on the lights"));
    expect(
      screen.getByText("Heard on this computer with Parakeet v3 speech to text: this chat runs here."),
    ).toHaveClass("voice-line");
    expect(screen.queryByRole("alert")).toBeNull();
    // The next hold starts without the old line.
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() =>
      expect(screen.queryByText("Heard on this computer with Parakeet v3 speech to text: this chat runs here.")).toBeNull(),
    );
    letGo(button);
  });

  it("a line heard for one chat never shows after another chat opens", async () => {
    const mic = fakeMic();
    let heard = (_: HeardWords) => {};
    api.transcribe.mockImplementationOnce(() => new Promise((res) => (heard = res)));
    const hints: string[] = [];
    const words: string[] = [];
    const props = {
      onText: (w: string) => words.push(w),
      onError: () => {},
      onHint: (l: string) => hints.push(l),
      active: true,
    };
    const { rerender } = render(<Mic {...props} conversationId="chat-here" />);
    const button = screen.getByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    mic.feed(new Float32Array(4800).fill(0.25));
    letGo(button);
    await waitFor(() => expect(api.transcribe).toHaveBeenCalledTimes(1));
    expect(api.transcribe.mock.calls[0][1]).toBe("chat-here");
    // A cloud chat opens while this computer is still hearing it.
    rerender(<Mic {...props} conversationId="chat-online" />);
    await act(async () =>
      heard({ words: "turn on the lights", line: "Heard on this computer with Parakeet v3 speech to text: this chat runs here." }),
    );
    expect(words).toEqual(["turn on the lights"]);
    expect(hints).toEqual([""]);
  });

  it("a chat that plainly runs online shows no line", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "open the build log", line: null });
    const { container } = render(<Chat onOpenSettings={() => {}} />);
    const button = screen.getByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    mic.feed(new Float32Array(4800).fill(0.25));
    letGo(button);
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue("open the build log"));
    expect(container.querySelector(".voice-line")).toBeNull();
  });

  it("the desktop's refusal shows in its words", async () => {
    const mic = fakeMic();
    api.transcribe.mockRejectedValue("Voice needs an xAI API key. Add one in Settings → Account.");
    render(<Chat onOpenSettings={() => {}} />);
    const button = await screen.findByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    mic.feed(new Float32Array(480));
    letGo(button);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Voice needs an xAI API key. Add one in Settings → Account.",
    );
  });

  it("a quick tap starts talking and the next tap stops it", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "check the logs", line: null });
    render(<Chat onOpenSettings={() => {}} />);
    const button = await screen.findByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerUp(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    // Still listening after a tap, with the way to stop it named.
    expect(screen.getByRole("button", { name: /tap to stop/ })).toHaveAttribute("aria-pressed", "true");
    mic.feed(new Float32Array(4800).fill(0.25));
    later();
    expect(api.transcribe).not.toHaveBeenCalled();
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerUp(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue("check the logs"));
    expect(api.transcribe).toHaveBeenCalledTimes(1);
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("Enter and Space on the focused mic start and stop it", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "by keyboard", line: null });
    render(<Chat onOpenSettings={() => {}} />);
    const button = await screen.findByRole("button", { name: MIC });
    button.focus();
    await userEvent.keyboard("{Enter}");
    await waitFor(() => expect(mic.processor).not.toBeNull());
    expect(button).toHaveAttribute("aria-pressed", "true");
    mic.feed(new Float32Array(4800).fill(0.25));
    await userEvent.keyboard(" ");
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue("by keyboard"));
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("works while a reply is under way", async () => {
    const mic = fakeMic();
    api.sendChat.mockImplementationOnce(() => new Promise<string>(() => {}));
    api.transcribe.mockResolvedValue({ words: "focus on tests", line: null });
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.type(await screen.findByLabelText("Message"), "start the task{Enter}");
    await waitFor(() => expect(screen.getByRole("button", { name: "Stop" })).toBeVisible());
    const button = screen.getByRole("button", { name: MIC });
    expect(button).toBeEnabled();
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    mic.feed(new Float32Array(4800).fill(0.25));
    letGo(button);
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue("focus on tests"));
  });

  it("the open mic shows a dot, and hiding the window closes it", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "hello", line: null });
    const { container } = render(<Chat onOpenSettings={() => {}} />);
    const button = await screen.findByRole("button", { name: MIC });
    expect(container.querySelector(".mic-on-dot")).toBeNull();
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    mic.feed(new Float32Array(4800).fill(0.25));
    letGo(button);
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue("hello"));
    expect(container.querySelector(".mic-on-dot")).not.toBeNull();
    expect(screen.getByRole("button", { name: /mic is still on/ })).toBeEnabled();
    expect(mic.stopped).toBe(0);
    setHidden(true);
    await waitFor(() => expect(mic.stopped).toBe(1));
    expect(container.querySelector(".mic-on-dot")).toBeNull();
  });

  it("hiding the window ends a recording, keeps its words and closes the mic", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "said before hiding", line: null });
    render(<Chat onOpenSettings={() => {}} />);
    const button = await screen.findByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerUp(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    mic.feed(new Float32Array(4800).fill(0.25));
    setHidden(true);
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue("said before hiding"));
    await waitFor(() => expect(mic.stopped).toBe(1));
  });

  it("a recording with no words shows a plain note", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "  ", line: null });
    render(<Chat onOpenSettings={() => {}} />);
    const button = await screen.findByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    mic.feed(new Float32Array(4800).fill(0.01));
    letGo(button);
    expect(await screen.findByRole("alert")).toHaveTextContent(NOTHING_HEARD);
  });

  it("the length cap ends a recording with a note and keeps its words", async () => {
    const mic = fakeMic();
    api.transcribe.mockResolvedValue({ words: "a long thought", line: null });
    const notes: string[] = [];
    const words: string[] = [];
    render(<Mic onText={(w) => words.push(w)} onError={(n) => notes.push(n)} active maxMs={400} />);
    const button = screen.getByRole("button", { name: MIC });
    fireEvent.pointerDown(button, { pointerId: 1, pointerType: "mouse" });
    fireEvent.pointerUp(button, { pointerId: 1, pointerType: "mouse" });
    await waitFor(() => expect(mic.processor).not.toBeNull());
    mic.feed(new Float32Array(4800).fill(0.25));
    await waitFor(() => expect(words).toEqual(["a long thought"]), { timeout: 3000 });
    expect(notes).toEqual([capNote(400)]);
    expect(screen.getByRole("button", { name: MIC })).toHaveAttribute("aria-pressed", "false");
  });

  it("the web app offers push-to-talk mic", async () => {
    render(<Chat onOpenSettings={() => {}} remote />);
    expect(await screen.findByRole("button", { name: MIC })).toBeEnabled();
  });

  it("words go after the typed text with one space", () => {
    expect(appendDraft("", " hi ")).toBe("hi");
    expect(appendDraft("fix this  ", "now")).toBe("fix this now");
    expect(appendDraft("keep", "  ")).toBe("keep");
  });
});
