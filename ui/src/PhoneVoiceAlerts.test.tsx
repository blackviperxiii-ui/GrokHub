import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, waitFor, cleanup } from "@testing-library/react";
import { WEB, onRemoteAlert, transcribe, voiceSpeak } from "./api";
import { fetchRemoteTtsAudio, pair, unpair } from "./transport";

const BASE = "http://192.168.1.20:4620";
const CODE = "secret-code-123";

function mockPairedDesktop(routes: Record<string, (init?: RequestInit) => Response | Promise<Response>>) {
  let push: (text: string) => void = () => {};
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      push = (text) => controller.enqueue(new TextEncoder().encode(text));
    },
  });
  const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
    const path = url.slice(BASE.length);
    if (path === "/remote/v1/hello") return Response.json({ kind: "grokhub-remote", version: 1 });
    if (path === "/remote/v1/events") {
      const authHeader = new Headers(init?.headers).get("Authorization");
      if (authHeader !== `Bearer ${CODE}`) return new Response("", { status: 401 });
      return new Response(stream, { headers: { "Content-Type": "text/event-stream" } });
    }
    const route = routes[path];
    return route ? route(init) : new Response("", { status: 404 });
  });
  vi.stubGlobal("fetch", fetchMock);
  return { fetchMock, push: (text: string) => push(text) };
}

describe("phone companion scoped voice & private alerts (0.1953)", () => {
  beforeEach(() => {
    unpair();
    localStorage.clear();
    vi.restoreAllMocks();
  });

  afterEach(() => {
    unpair();
    cleanup();
    vi.unstubAllGlobals();
  });

  it("WEB capabilities advertise voice alongside remote and pulse", () => {
    expect(WEB.remote).toBe(true);
    expect(WEB.pulse).toBe(true);
    expect(WEB.voice).toBe(true);
  });

  it("fetchRemoteTtsAudio streams TTS audio from /remote/v1/tts with bearer auth", async () => {
    const audioBytes = new Uint8Array([0xff, 0xfb, 0x90, 0x00]);
    const { fetchMock } = mockPairedDesktop({
      "/remote/v1/tts": () =>
        new Response(audioBytes, {
          status: 200,
          headers: {
            "Content-Type": "audio/mpeg",
            "X-Nyx-Voice": "Eve",
          },
        }),
    });
    await pair(CODE, BASE);

    const out = await fetchRemoteTtsAudio("Build completed on branch feat.", "conv-1");
    expect(out.voice).toBe("Eve");
    expect(out.blob.size).toBe(4);
    expect(fetchMock).toHaveBeenCalledWith(
      `${BASE}/remote/v1/tts`,
      expect.objectContaining({
        method: "POST",
        headers: expect.objectContaining({
          Authorization: `Bearer ${CODE}`,
        }),
      }),
    );
  });

  it("transcribe and voiceSpeak route to scoped remote endpoints when outside Tauri shell", async () => {
    const { fetchMock } = mockPairedDesktop({
      "/remote/v1/call/transcribe_remote": () =>
        Response.json({ ok: true, value: { words: "check build", line: "xAI" } }),
      "/remote/v1/call/speak_remote": () =>
        Response.json({ ok: true, value: { audio: "AAAA", mime: "audio/mpeg", line: "Eve" } }),
    });
    await pair(CODE, BASE);

    const heard = await transcribe("AAAA", "conv-42");
    expect(heard.words).toBe("check build");
    expect(fetchMock).toHaveBeenCalledWith(
      `${BASE}/remote/v1/call/transcribe_remote`,
      expect.objectContaining({
        body: JSON.stringify({ wav: "AAAA", conversationId: "conv-42" }),
      }),
    );

    const spoken = await voiceSpeak("Done!", "conv-42");
    expect(spoken.mime).toBe("audio/mpeg");
    expect(spoken.line).toBe("Eve");
    expect(fetchMock).toHaveBeenCalledWith(
      `${BASE}/remote/v1/call/speak_remote`,
      expect.objectContaining({
        body: JSON.stringify({ text: "Done!", conversationId: "conv-42" }),
      }),
    );
  });

  it("onRemoteAlert receives Needs-you and run_done payloads over SSE", async () => {
    const { push } = mockPairedDesktop({});
    const received: string[] = [];
    const unlisten = await onRemoteAlert((alert) => {
      received.push(`${alert.kind}:${alert.id}:${alert.title}`);
    });
    await pair(CODE, BASE);
    push(
      'id: 1\ndata: {"event":"remote://alert","payload":{"id":"a1","kind":"needs_you","title":"Needs you","body":"Approve deploy?","conversationId":"c1","url":"/"}}\n\n',
    );
    await waitFor(() => expect(received).toEqual(["needs_you:a1:Needs you"]));
    unlisten();
  });

  it("Mic exposes 20s remote maxMs cap", async () => {
    const { REMOTE_MAX_MS, Mic } = await import("./Mic");
    expect(REMOTE_MAX_MS).toBe(20_000);
    render(
      <Mic
        onText={() => {}}
        onError={() => {}}
        busy={false}
        active
        maxMs={REMOTE_MAX_MS}
      />,
    );
    expect(screen.getByRole("button")).toBeEnabled();
  });
});
