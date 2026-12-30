import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  call,
  callBytes,
  clearRememberedToken,
  CODE_REFUSED,
  GAP_EVENT,
  isRemembered,
  loadRememberedToken,
  NOT_GROKHUB,
  NOT_PAIRED,
  onPairChange,
  pair,
  paired,
  rememberPhone,
  REMEMBERED_TOKEN_KEY,
  sendBytes,
  subscribe,
  unpair,
  UNREACHABLE,
} from "./transport";

const BASE = "http://192.168.1.20:4620";
const CODE = "pair-abcdefghijkl";

type Route = (init: RequestInit | undefined) => Response | Promise<Response>;

/** A desktop that serves the remote API; `routes` maps a path to its reply. */
function desktop(routes: Record<string, Route>) {
  const seen: { url: string; init: RequestInit | undefined }[] = [];
  let push: (text: string) => void = () => {};
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      push = (text) => controller.enqueue(new TextEncoder().encode(text));
    },
  });
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    seen.push({ url, init });
    const path = url.slice(BASE.length);
    if (path === "/remote/v1/hello") return Response.json({ kind: "grokhub-remote", version: 1 });
    if (path === "/remote/v1/events") {
      const auth = new Headers(init?.headers).get("Authorization");
      if (auth !== `Bearer ${CODE}`) return new Response("", { status: 401 });
      return new Response(stream, { headers: { "Content-Type": "text/event-stream" } });
    }
    const route = routes[path];
    return route ? route(init) : new Response("", { status: 404 });
  });
  vi.stubGlobal("fetch", fetch);
  return { seen, push: (text: string) => push(text) };
}

describe("transport (web app)", () => {
  beforeEach(() => {
    unpair();
    localStorage.clear();
    sessionStorage.clear();
  });
  afterEach(() => {
    unpair();
    vi.unstubAllGlobals();
  });

  it("refuses a command before pairing", async () => {
    await expect(call("get_settings")).rejects.toBe(NOT_PAIRED);
  });

  it("pairs, sends commands with the code and returns their value", async () => {
    const box = desktop({
      "/remote/v1/call/send_chat": () => Response.json({ ok: true, value: "end_turn" }),
    });
    await pair(` ${CODE} `, `${BASE}/`);
    expect(paired()).toBe(true);

    await expect(call("send_chat", { conversationId: "c1", text: "hi" })).resolves.toBe(
      "end_turn",
    );
    const sent = box.seen.find((s) => s.url.endsWith("/call/send_chat"));
    expect(sent?.init?.method).toBe("POST");
    expect(new Headers(sent?.init?.headers).get("Authorization")).toBe(`Bearer ${CODE}`);
    expect(sent?.init?.body).toBe('{"conversationId":"c1","text":"hi"}');
    expect(sent?.init?.credentials).toBe("omit");
  });

  it("keeps the code out of every browser store", async () => {
    desktop({});
    await pair(CODE, BASE);
    expect(localStorage.length).toBe(0);
    expect(sessionStorage.length).toBe(0);
    expect(document.cookie).toBe("");
  });

  it("rejects with the desktop's own message, like invoke", async () => {
    desktop({
      "/remote/v1/call/save_settings": () =>
        Response.json({ ok: false, error: "The web app can't change settings." }),
    });
    await pair(CODE, BASE);
    await expect(call("save_settings")).rejects.toBe("The web app can't change settings.");
  });

  it("drops the pairing when the desktop refuses the code", async () => {
    desktop({ "/remote/v1/call/get_settings": () => new Response("", { status: 401 }) });
    await pair(CODE, BASE);
    const changes: boolean[] = [];
    const stop = onPairChange((now) => changes.push(now));
    await expect(call("get_settings")).rejects.toBe(CODE_REFUSED);
    expect(paired()).toBe(false);
    expect(changes).toEqual([false]);
    stop();
  });

  it("says when the code is wrong, the address isn't Nyx Agent, or it can't be reached", async () => {
    desktop({});
    await expect(pair("wrong-code", BASE)).rejects.toThrow(CODE_REFUSED);
    expect(paired()).toBe(false);

    vi.stubGlobal("fetch", vi.fn(async () => Response.json({ kind: "something-else" })));
    await expect(pair(CODE, BASE)).rejects.toThrow(NOT_GROKHUB);

    vi.stubGlobal(
      "fetch",
      vi.fn(async () => {
        throw new TypeError("Failed to fetch");
      }),
    );
    await expect(pair(CODE, BASE)).rejects.toThrow(UNREACHABLE);
    await expect(pair("  ", BASE)).rejects.toThrow("Enter the pairing code Nyx Agent shows.");
  });

  it("passes on why the desktop turned the stream away", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) =>
        String(url).endsWith("/hello")
          ? Response.json({ kind: "grokhub-remote", version: 1 })
          : Response.json({ ok: false, error: "Too many open tabs." }, { status: 503 }),
      ),
    );
    await expect(pair(CODE, BASE)).rejects.toThrow("Too many open tabs.");
    expect(paired()).toBe(false);
  });

  it("hands each event on the stream to its listeners", async () => {
    const box = desktop({});
    await pair(CODE, BASE);
    const got: unknown[] = [];
    const stop = await subscribe("chat://event", (payload) => got.push(payload));
    const other: unknown[] = [];
    await subscribe("other://event", (payload) => other.push(payload));

    const envelope = { conversationId: "c1", event: { kind: "text", text: "Hel" } };
    box.push(": ping\n\n");
    // One frame split across two chunks, with CRLF line ends.
    box.push(`data: ${JSON.stringify({ event: "chat://event", payload: envelope }).slice(0, 20)}`);
    box.push(`${JSON.stringify({ event: "chat://event", payload: envelope }).slice(20)}\r\n\r\n`);
    await vi.waitFor(() => expect(got).toEqual([envelope]));
    expect(other).toEqual([]);

    stop();
    box.push(`data: ${JSON.stringify({ event: "chat://event", payload: envelope })}\n\n`);
    await new Promise((done) => setTimeout(done, 20));
    expect(got).toHaveLength(1);
  });

  it("a call returns only after the events it caused have arrived", async () => {
    const box = desktop({
      "/remote/v1/call/send_chat": () => Response.json({ ok: true, value: "end_turn", seq: 2 }),
    });
    await pair(CODE, BASE);
    const got: unknown[] = [];
    await subscribe("chat://event", (payload) => got.push(payload));
    const gaps: unknown[] = [];
    await subscribe(GAP_EVENT, (payload) => gaps.push(payload));
    box.push("id: 0\n\n");
    let done = false;
    const sent = call("send_chat", { conversationId: "c1", text: "hi" }).then(() => (done = true));
    const frame = (id: number, text: string) =>
      `id: ${id}\ndata: ${JSON.stringify({ event: "chat://event", payload: { conversationId: "c1", text } })}\n\n`;
    box.push(frame(1, "Hel"));
    await new Promise((wait) => setTimeout(wait, 20));
    expect(done).toBe(false);
    box.push(frame(2, "lo"));
    await sent;
    expect(got).toEqual([
      { conversationId: "c1", text: "Hel" },
      { conversationId: "c1", text: "lo" },
    ]);
    expect(gaps).toEqual([]);
  });

  it("tells the gap listeners when a call's events never arrive", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    let opens = 0;
    let close: () => void = () => {};
    let push: (text: string) => void = () => {};
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        if (url.endsWith("/hello")) return Response.json({ kind: "grokhub-remote", version: 1 });
        if (url.endsWith("/call/send_chat")) return Response.json({ ok: true, value: "end_turn", seq: 3 });
        opens += 1;
        // The stream opens once; after it drops the desktop can't be reached for it.
        if (opens > 1) throw new TypeError("Failed to fetch");
        const body = new ReadableStream<Uint8Array>({
          start(controller) {
            push = (text) => controller.enqueue(new TextEncoder().encode(text));
            close = () => controller.close();
          },
        });
        return new Response(body, { headers: { "Content-Type": "text/event-stream" } });
      }),
    );
    try {
      await pair(CODE, BASE);
      const gaps: unknown[] = [];
      await subscribe(GAP_EVENT, (payload) => gaps.push(payload));
      push("id: 1\n\n");
      await vi.advanceTimersByTimeAsync(0);
      close();
      let value: string | undefined;
      const sent = call<string>("send_chat", { conversationId: "c1", text: "hi" }).then(
        (stop) => (value = stop),
      );
      await vi.advanceTimersByTimeAsync(14000);
      expect(value).toBeUndefined();
      expect(gaps).toEqual([]);
      await vi.advanceTimersByTimeAsync(1100);
      await sent;
      expect(value).toBe("end_turn");
      expect(gaps).toEqual([null]);
    } finally {
      vi.useRealTimers();
    }
  });


  it("a call that ran no turn raises no gap when its wait runs out", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    let opens = 0;
    let close: () => void = () => {};
    let push: (text: string) => void = () => {};
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        if (url.endsWith("/hello")) return Response.json({ kind: "grokhub-remote", version: 1 });
        if (url.endsWith("/call/quick_chips")) return Response.json({ ok: true, value: "chips", seq: 3 });
        opens += 1;
        // The stream opens once; after it drops the desktop can't be reached for it.
        if (opens > 1) throw new TypeError("Failed to fetch");
        const body = new ReadableStream<Uint8Array>({
          start(controller) {
            push = (text) => controller.enqueue(new TextEncoder().encode(text));
            close = () => controller.close();
          },
        });
        return new Response(body, { headers: { "Content-Type": "text/event-stream" } });
      }),
    );
    try {
      await pair(CODE, BASE);
      const gaps: unknown[] = [];
      await subscribe(GAP_EVENT, (payload) => gaps.push(payload));
      push("id: 1\n\n");
      await vi.advanceTimersByTimeAsync(0);
      close();
      let value: string | undefined;
      const sent = call<string>("quick_chips", { surface: "chat" }).then(
        (stop) => (value = stop),
      );
      await vi.advanceTimersByTimeAsync(14000);
      expect(value).toBeUndefined();
      expect(gaps).toEqual([]);
      await vi.advanceTimersByTimeAsync(1100);
      await sent;
      expect(value).toBe("chips");
      expect(gaps).toEqual([]);
    } finally {
      vi.useRealTimers();
    }
  });
  it("reopens a dropped stream from the last event it saw", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const opened: (string | null)[] = [];
    let close: () => void = () => {};
    let push: (text: string) => void = () => {};
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string, init?: RequestInit) => {
        if (url.endsWith("/hello")) return Response.json({ kind: "grokhub-remote", version: 1 });
        opened.push(new Headers(init?.headers).get("Last-Event-ID"));
        const body = new ReadableStream<Uint8Array>({
          start(controller) {
            push = (text) => controller.enqueue(new TextEncoder().encode(text));
            close = () => controller.close();
          },
        });
        return new Response(body, { headers: { "Content-Type": "text/event-stream" } });
      }),
    );
    try {
      await pair(CODE, BASE);
      push("id: 4\n\n");
      push(`id: 5\ndata: ${JSON.stringify({ event: "chat://event", payload: {} })}\n\n`);
      await vi.waitFor(() => expect(opened).toEqual([null]));
      await new Promise((wait) => setTimeout(wait, 0));
      close();
      await vi.advanceTimersByTimeAsync(1100);
      await vi.waitFor(() => expect(opened).toEqual([null, "5"]));
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps reading and advances the reconnect cursor when a subscriber throws", async () => {
    vi.useFakeTimers();
    const log = vi.spyOn(console, "error").mockImplementation(() => {});
    const opened: (string | null)[] = [];
    let push: (text: string) => void = () => {};
    let close: () => void = () => {};
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string, init?: RequestInit) => {
        if (url.endsWith("/hello")) return Response.json({ kind: "grokhub-remote", version: 1 });
        if (url.endsWith("/call/send_chat")) {
          return Response.json({ ok: true, value: "end_turn", seq: 12 });
        }
        opened.push(new Headers(init?.headers).get("Last-Event-ID"));
        const body = new ReadableStream<Uint8Array>({
          start(controller) {
            push = (text) => controller.enqueue(new TextEncoder().encode(text));
            close = () => controller.close();
          },
        });
        return new Response(body, { headers: { "Content-Type": "text/event-stream" } });
      }),
    );
    const stops: Array<() => void> = [];
    try {
      await pair(CODE, BASE);
      const got: unknown[] = [];
      const event = "test://throwing-listener";
      stops.push(await subscribe(event, () => { throw new Error("listener"); }));
      stops.push(await subscribe(event, (payload) => got.push(payload)));
      const frame = (id: number, payload: string) =>
        `id: ${id}\ndata: ${JSON.stringify({ event, payload })}\n\n`;
      const sent = call("send_chat");
      push(frame(11, "first"));
      await vi.advanceTimersByTimeAsync(0);
      expect(got).toEqual(["first"]);
      push("id: 12\ndata: null\n\n" + frame(13, "second"));
      await vi.advanceTimersByTimeAsync(0);
      await expect(sent).resolves.toBe("end_turn");
      expect(got).toEqual(["first", "second"]);
      expect(log).toHaveBeenCalledTimes(2);
      await vi.advanceTimersByTimeAsync(1100);
      expect(opened).toEqual([null]); // no reconnect while the stream is healthy
      close();
      await vi.advanceTimersByTimeAsync(1100);
      expect(opened).toEqual([null, "13"]);
    } finally {
      stops.forEach((stop) => stop());
      unpair();
      log.mockRestore();
      vi.useRealTimers();
    }
  });

  it("remembers a phone via /remember, keeps token on UNREACHABLE, clears only on 401", async () => {
    const persistent = "nyxp_persistent_abc123";
    let allowPersistent = true;
    const body = new ReadableStream<Uint8Array>({
      start() {},
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string, init?: RequestInit) => {
        const path = url.slice(BASE.length);
        const auth = new Headers(init?.headers).get("Authorization");
        if (path === "/remote/v1/hello") return Response.json({ kind: "grokhub-remote", version: 1 });
        if (path === "/remote/v1/events") {
          const valid = auth === `Bearer ${CODE}` || (allowPersistent && auth === `Bearer ${persistent}`);
          if (!valid) return new Response("", { status: 401 });
          return new Response(body.locked ? "" : body, {
            headers: { "Content-Type": "text/event-stream" },
          });
        }
        if (path === "/remote/v1/remember") {
          return Response.json({ ok: true, token: persistent });
        }
        if (path === "/remote/v1/call/get_settings") {
          if (!allowPersistent && auth === `Bearer ${persistent}`) {
            return new Response("", { status: 401 });
          }
          if (auth === "Bearer transient") {
            return Promise.reject(new Error("offline"));
          }
          return Response.json({ ok: true, value: { model: "grok-4.7" } });
        }
        return new Response("", { status: 404 });
      }),
    );

    await pair(CODE, BASE);
    expect(await rememberPhone()).toBe(true);
    expect(isRemembered()).toBe(true);
    expect(loadRememberedToken()).toBe(persistent);
    expect(localStorage.getItem(REMEMBERED_TOKEN_KEY)).toBe(persistent);

    // Network failure / UNREACHABLE during a subsequent request does NOT clear localStorage.
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => Promise.reject(new Error("offline"))),
    );
    await expect(call("get_settings")).rejects.toBe(UNREACHABLE);
    expect(loadRememberedToken()).toBe(persistent);

    // Revocation (401) DOES clear localStorage immediately.
    allowPersistent = false;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        if (url.endsWith("/call/get_settings")) return new Response("", { status: 401 });
        return Response.json({ kind: "grokhub-remote", version: 1 });
      }),
    );
    await expect(call("get_settings")).rejects.toBe(CODE_REFUSED);
    expect(loadRememberedToken()).toBe("");
    clearRememberedToken();
  });

  it("does not write localStorage when /remember returns non-JSON HTML fallback", async () => {
    desktop({
      "/remote/v1/remember": () =>
        new Response("<!doctype html><html></html>", {
          status: 200,
          headers: { "Content-Type": "text/html; charset=utf-8" },
        }),
    });
    await pair(CODE, BASE);
    expect(await rememberPhone()).toBe(false);
    expect(localStorage.length).toBe(0);
  });

  it("reads a file's bytes from either form the shell sends them in", async () => {
    const invoke = vi.fn();
    vi.stubGlobal("__TAURI_INTERNALS__", { invoke, transformCallback: () => 0 });
    const raw = new Uint8Array([0, 128, 255]).buffer;
    invoke.mockResolvedValueOnce(raw);
    expect(await callBytes("print_lab_preview", { name: "a.stl" })).toBe(raw);
    invoke.mockResolvedValueOnce([0, 128, 255]);
    expect(new Uint8Array(await callBytes("print_lab_preview"))).toEqual(new Uint8Array([0, 128, 255]));
    invoke.mockResolvedValueOnce({ bytesBase64: "AID/" });
    await expect(callBytes("print_lab_preview")).rejects.toThrow("can't read");
  });

  it("sends a file as the whole body of the call, with the rest in headers", async () => {
    const invoke = vi.fn().mockResolvedValue({ name: "a.stl" });
    const bytes = new Uint8Array([0, 128, 255]).buffer;
    await expect(sendBytes("print_lab_import_dropped", bytes, {})).rejects.toThrow("on your computer");
    vi.stubGlobal("__TAURI_INTERNALS__", { invoke, transformCallback: () => 0 });
    expect(await sendBytes("print_lab_import_dropped", bytes, { "x-file-name": "a.stl" })).toEqual({ name: "a.stl" });
    expect(invoke).toHaveBeenCalledWith("print_lab_import_dropped", bytes, { headers: { "x-file-name": "a.stl" } });
  });
});
