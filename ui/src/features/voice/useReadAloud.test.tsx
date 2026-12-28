import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { NOTHING_TO_READ, useReadAloud } from "./useReadAloud";

const calls = vi.hoisted(() => ({
  voicePieces: vi.fn(),
  voiceSpeak: vi.fn(),
  fetchRemoteTtsAudio: vi.fn(),
}));
vi.mock("../../api", () => ({ voicePieces: calls.voicePieces, voiceSpeak: calls.voiceSpeak }));
vi.mock("../../transport", () => ({ fetchRemoteTtsAudio: calls.fetchRemoteTtsAudio }));

/** The page's speakers: what played, and whether it still does. */
class FakeAudio {
  static played: FakeAudio[] = [];
  onended: (() => void) | null = null;
  onerror: (() => void) | null = null;
  paused = false;
  constructor(readonly src: string) {
    FakeAudio.played.push(this);
  }
  play() {
    return Promise.resolve();
  }
  pause() {
    this.paused = true;
  }
}

const srcs = () => FakeAudio.played.map((a) => a.src);
const end = (i: number) => act(async () => FakeAudio.played[i].onended?.());

function listen(over: Partial<Parameters<typeof useReadAloud>[0]> = {}) {
  const onError = vi.fn();
  const props = { conversationId: "shell-a", remote: false, voiceOn: false, onError, ...over };
  return { onError, ...renderHook((p) => useReadAloud(p), { initialProps: props }), props };
}

describe("useReadAloud", () => {
  beforeEach(() => {
    FakeAudio.played = [];
    vi.stubGlobal("Audio", FakeAudio);
    calls.voicePieces.mockReset().mockResolvedValue(["One.", "Two.", "Three."]);
    calls.voiceSpeak
      .mockReset()
      .mockImplementation((text: string) => Promise.resolve({ mime: "audio/wav", audio: text, line: null }));
    calls.fetchRemoteTtsAudio.mockReset();
  });

  it("plays a reply's pieces in order in the chat's voice, one ahead at most", async () => {
    const { result } = listen();
    await act(async () => result.current.toggle("m1", "**One.** Two. Three."));
    expect(calls.voicePieces).toHaveBeenCalledWith("**One.** Two. Three.");
    expect(result.current.speakingId).toBe("m1");
    expect(srcs()).toEqual(["data:audio/wav;base64,One."]);
    expect(calls.voiceSpeak.mock.calls).toEqual([
      ["One.", "shell-a"],
      ["Two.", "shell-a"],
    ]);
    await end(0);
    await end(1);
    expect(srcs()).toHaveLength(3);
    expect(result.current.speakingId).toBe("m1");
    await end(2);
    expect(result.current.speakingId).toBeNull();
  });

  it("the same reply's button stops it, and another reply's takes over", async () => {
    const { result } = listen();
    await act(async () => result.current.toggle("m1", "first"));
    await act(async () => result.current.toggle("m2", "second"));
    expect(FakeAudio.played.map((a) => a.paused)).toEqual([true, false]);
    expect(result.current.speakingId).toBe("m2");
    await act(async () => result.current.toggle("m2", "second"));
    expect(result.current.speakingId).toBeNull();
    expect(FakeAudio.played.map((a) => a.paused)).toEqual([true, true]);
    // Only the two first pieces ever played.
    expect(srcs()).toHaveLength(2);
  });

  it("leaving the chat or starting voice mode stops it", async () => {
    const { result, rerender, props } = listen();
    await act(async () => result.current.toggle("m1", "hi"));
    rerender({ ...props, conversationId: "shell-b" });
    expect(result.current.speakingId).toBeNull();
    await act(async () => result.current.toggle("m2", "hi"));
    rerender({ ...props, conversationId: "shell-b", voiceOn: true });
    expect(result.current.speakingId).toBeNull();
    expect(FakeAudio.played.map((a) => a.paused)).toEqual([true, true]);
  });

  it("says why when there is nothing to read or the voice fails", async () => {
    const { result, onError } = listen();
    calls.voicePieces.mockResolvedValueOnce([]);
    await act(async () => result.current.toggle("m1", "```sh\nls\n```"));
    await waitFor(() => expect(onError).toHaveBeenLastCalledWith(NOTHING_TO_READ));
    calls.voiceSpeak.mockRejectedValue("No voice here.");
    await act(async () => result.current.toggle("m1", "hi"));
    await waitFor(() => expect(onError).toHaveBeenLastCalledWith("No voice here."));
    expect(result.current.speakingId).toBeNull();
  });

  it("the web app plays the paired desktop's file", async () => {
    vi.stubGlobal("URL", Object.assign(URL, { createObjectURL: () => "blob:reply", revokeObjectURL: vi.fn() }));
    calls.fetchRemoteTtsAudio.mockResolvedValue({ blob: new Blob(["x"]), voice: "" });
    const { result } = listen({ remote: true });
    await act(async () => result.current.toggle("m1", "hi"));
    expect(calls.fetchRemoteTtsAudio).toHaveBeenCalledWith("hi", "shell-a");
    expect(calls.voicePieces).not.toHaveBeenCalled();
    expect(srcs()).toEqual(["blob:reply"]);
    await end(0);
    expect(result.current.speakingId).toBeNull();
    expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:reply");
  });
});
