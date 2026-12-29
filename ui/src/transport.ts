// How the UI reaches GrokHub (cross-platform Phase 5). Inside the Tauri shell
// it calls the shell's commands directly. In a plain browser (the web app) it
// is a remote for GrokHub running on your computer: the same commands go over
// HTTP to that desktop, which serves this page, and events arrive on one
// server-sent event stream. The protocol is in docs/cross-platform/README.md.
//
// The pairing code is a secret. It lives in this module's memory only, never
// in localStorage, sessionStorage, IndexedDB or a cookie. "Remember this phone"
// swaps it for a revocable token kept in localStorage, so a reload reconnects;
// without that, a reload asks for the code again.
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { PRODUCT_NAME } from "./brand";

export { convertFileSrc, type UnlistenFn };

export const REMOTE_PREFIX = "/remote/v1";
export const REMOTE_KIND = "grokhub-remote";
export const REMEMBERED_TOKEN_KEY = "nyx.web.remembered_token";

export const NOT_PAIRED = `Pair this browser with ${PRODUCT_NAME} on your computer first.`;
export const CODE_REFUSED = `${PRODUCT_NAME} on your computer refused that pairing code. Pair again.`;
export const NOT_GROKHUB = `That address isn't ${PRODUCT_NAME} on your computer.`;
export const UNREACHABLE = `Can't reach ${PRODUCT_NAME} on your computer. Is it open?`;
/** Sent instead of events the desktop no longer kept for a reconnecting tab. */
export const GAP_EVENT = "remote://gap";
/** How long a call waits for the events it caused before it returns anyway. */
const CATCH_UP_MS = 15000;

/** True inside the Tauri shell; false in a plain browser. */
export function inShell(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

interface Link {
  base: string;
  code: string;
  stream: AbortController;
  /** The newest event id this tab has seen; a reopened stream asks for what came after. */
  seen: number;
  /** Calls waiting for the stream to reach an id. */
  waiting: Set<() => void>;
}

let link: Link | null = null;
const handlers = new Map<string, Set<(payload: unknown) => void>>();
const pairListeners = new Set<(paired: boolean) => void>();

function storage(): Storage | null {
  try {
    return typeof window !== "undefined" ? window.localStorage : null;
  } catch {
    return null;
  }
}

/** Returns the persisted phone token from localStorage when "Remember this phone" was kept. */
export function loadRememberedToken(): string {
  try {
    return storage()?.getItem(REMEMBERED_TOKEN_KEY)?.trim() ?? "";
  } catch {
    return "";
  }
}

function saveRememberedToken(token: string) {
  try {
    storage()?.setItem(REMEMBERED_TOKEN_KEY, token);
  } catch {
    // Storage unavailable (private browsing / quota).
  }
}

/** Removes any persisted phone token (called on 401 revocation or explicit sign-out). */
export function clearRememberedToken() {
  try {
    storage()?.removeItem(REMEMBERED_TOKEN_KEY);
  } catch {
    // Storage unavailable.
  }
}

export function isRemembered(): boolean {
  return loadRememberedToken().length > 0;
}

export function paired(): boolean {
  return link !== null;
}

/** Called with false when the desktop drops the pairing (or `unpair` runs). */
export function onPairChange(fn: (paired: boolean) => void): () => void {
  pairListeners.add(fn);
  return () => pairListeners.delete(fn);
}

function setLink(next: Link | null) {
  link?.stream.abort();
  link = next;
  for (const fn of pairListeners) fn(next !== null);
}

export function unpair() {
  setLink(null);
}

function auth(code: string): HeadersInit {
  return { Authorization: `Bearer ${code}` };
}

/**
 * Checks `base` is GrokHub and accepts `code`, then opens the event stream.
 * Resolves once the stream is open, so no chat event is missed.
 */
export async function pair(code: string, base: string = window.location.origin): Promise<void> {
  const trimmed = code.trim();
  if (!trimmed) throw new Error(`Enter the pairing code ${PRODUCT_NAME} shows.`);
  const root = base.replace(/\/+$/, "");
  let hello: Response;
  try {
    hello = await fetch(`${root}${REMOTE_PREFIX}/hello`, { credentials: "omit", cache: "no-store" });
  } catch {
    throw new Error(UNREACHABLE);
  }
  const info = (await hello.json().catch(() => null)) as { kind?: string } | null;
  if (!hello.ok || info?.kind !== REMOTE_KIND) throw new Error(NOT_GROKHUB);
  const stream = new AbortController();
  const first = await openStream(root, trimmed, stream.signal);
  if (first?.status === 401) {
    if (trimmed === loadRememberedToken()) clearRememberedToken();
    throw new Error(CODE_REFUSED);
  }
  if (!first?.ok || !first.body) {
    // The desktop says why it turned the stream away ("Too many open tabs.").
    const said = first ? ((await first.json().catch(() => null)) as { error?: unknown } | null) : null;
    stream.abort();
    throw new Error(typeof said?.error === "string" && said.error ? said.error : UNREACHABLE);
  }
  const now: Link = { base: root, code: trimmed, stream, seen: 0, waiting: new Set() };
  setLink(now);
  void keepStream(now, first);
}

/**
 * Exchanges the short-lived pairing session for a revocable persistent phone token
 * stored in localStorage. Returns false silently on unsupported/mock servers.
 */
export async function rememberPhone(name?: string): Promise<boolean> {
  const now = link;
  if (!now) return false;
  let res: Response;
  try {
    res = await fetch(`${now.base}${REMOTE_PREFIX}/remember`, {
      method: "POST",
      headers: { ...auth(now.code), "Content-Type": "application/json" },
      body: JSON.stringify(name ? { name } : {}),
      credentials: "omit",
      cache: "no-store",
    });
  } catch {
    return false;
  }
  if (!res.ok) return false;
  const ctype = res.headers.get("content-type") ?? "";
  if (!ctype.toLowerCase().includes("application/json")) return false;
  const reply = (await res.json().catch(() => null)) as
    | { ok?: unknown; token?: unknown; alreadyRemembered?: unknown }
    | null;
  if (!reply || reply.ok !== true) return false;
  if (typeof reply.token === "string" && reply.token.trim()) {
    const token = reply.token.trim();
    saveRememberedToken(token);
    if (link === now) now.code = token;
    return true;
  }
  return reply.alreadyRemembered === true;
}

function openStream(
  base: string,
  code: string,
  signal: AbortSignal,
  since?: number,
): Promise<Response | null> {
  const headers: Record<string, string> = { Authorization: `Bearer ${code}` };
  if (since !== undefined) headers["Last-Event-ID"] = String(since);
  return fetch(`${base}${REMOTE_PREFIX}/events`, {
    headers,
    credentials: "omit",
    cache: "no-store",
    signal,
  }).catch(() => null);
}

/**
 * Reads the stream; if it drops while still paired, reopens it every second
 * from the last event seen, so the desktop sends what this tab missed.
 */
async function keepStream(now: Link, first: Response) {
  const { base } = now;
  const signal = now.stream.signal;
  let res: Response | null = first;
  while (!signal.aborted) {
    if (res?.ok && res.body) await readFrames(res.body, now);
    if (signal.aborted) return;
    await new Promise((done) => setTimeout(done, 1000));
    if (signal.aborted) return;
    res = await openStream(base, now.code, signal, now.seen);
    if (res?.status === 401) {
      if (now.code === loadRememberedToken()) clearRememberedToken();
      if (link?.stream.signal === signal) setLink(null);
      return;
    }
  }
}

async function readFrames(body: ReadableStream<Uint8Array>, now: Link) {
  const reader = body.getReader();
  const text = new TextDecoder();
  let buffered = "";
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return;
      buffered += text.decode(value, { stream: true }).replace(/\r\n/g, "\n");
      let cut = buffered.indexOf("\n\n");
      while (cut >= 0) {
        const frame = buffered.slice(0, cut);
        saw(now, frame);
        dispatch(frame);
        buffered = buffered.slice(cut + 2);
        cut = buffered.indexOf("\n\n");
      }
    }
  } catch {
    // Aborted or dropped.
  } finally {
    reader.releaseLock();
  }
}

/** Notes a frame's `id:` as seen and wakes the calls waiting for it. */
function saw(now: Link, frame: string) {
  const id = /^id:\s*(\d+)\s*$/m.exec(frame);
  if (!id) return;
  now.seen = Number(id[1]);
  for (const wake of now.waiting) wake();
}

/**
 * Resolves once this tab's stream has passed event `seq`, or after a while.
 * False means the wait ran out while still paired: the events never came.
 */
function caughtUp(now: Link, seq: number): Promise<boolean> {
  if (now.seen >= seq || now.stream.signal.aborted) return Promise.resolve(true);
  return new Promise((done) => {
    const finish = () => {
      clearTimeout(timer);
      now.waiting.delete(check);
      now.stream.signal.removeEventListener("abort", finish);
      done(now.seen >= seq || now.stream.signal.aborted);
    };
    const check = () => {
      if (now.seen >= seq || now.stream.signal.aborted) finish();
    };
    const timer = setTimeout(finish, CATCH_UP_MS);
    now.waiting.add(check);
    now.stream.signal.addEventListener("abort", finish, { once: true });
  });
}

/** One `data:` frame: `{"event": "chat://event", "payload": …}`. */
export function dispatch(frame: string) {
  const data = frame
    .split("\n")
    .filter((line) => line.startsWith("data:"))
    .map((line) => line.slice(5).trimStart())
    .join("\n");
  if (!data) return;
  let parsed: { event?: unknown; payload?: unknown };
  try {
    parsed = JSON.parse(data) as typeof parsed;
  } catch {
    return;
  }
  if (!parsed || typeof parsed.event !== "string") return;
  for (const fn of handlers.get(parsed.event) ?? []) {
    try {
      fn(parsed.payload);
    } catch {
      // A broken subscriber must not interrupt the stream or its siblings.
      // Avoid logging the event payload or an error that might contain it.
      console.error("Remote event subscriber failed");
    }
  }
}

/**
 * Runs a GrokHub command, in the shell or on the paired desktop. Like Tauri's
 * `invoke`, a failure rejects with the plain message string.
 */
export async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (inShell()) return invoke<T>(command, args);
  const now = link;
  if (!now) throw NOT_PAIRED;
  let res: Response;
  try {
    res = await fetch(`${now.base}${REMOTE_PREFIX}/call/${encodeURIComponent(command)}`, {
      method: "POST",
      headers: { ...auth(now.code), "Content-Type": "application/json" },
      body: JSON.stringify(args ?? {}),
      credentials: "omit",
      cache: "no-store",
    });
  } catch {
    throw UNREACHABLE;
  }
  if (res.status === 401) {
    if (now.code === loadRememberedToken()) clearRememberedToken();
    if (link === now) setLink(null);
    throw CODE_REFUSED;
  }
  const reply = (await res.json().catch(() => null)) as
    | { ok: true; value: T; seq?: number }
    | { ok: false; error: string; seq?: number }
    | null;
  if (!reply) throw UNREACHABLE;
  // The events this call caused (a chat's reply) arrive on the stream; wait
  // for them, so a turn's text is shown before the call that ran it returns.
  if (typeof reply.seq === "number" && !(await caughtUp(now, reply.seq)) && command === "send_chat") {
    // Returning now ends the turn without them, so say they were lost. Any
    // other call returning says nothing about a reply that is still running.
    for (const fn of handlers.get(GAP_EVENT) ?? []) fn(null);
  }
  if (!reply.ok) throw reply.error;
  return reply.value;
}

/**
 * Runs a command that answers with a file's raw bytes. Tauri hands them over as
 * an ArrayBuffer, or as a list of numbers when the webview refuses its protocol.
 */
export async function callBytes(command: string, args?: Record<string, unknown>): Promise<ArrayBuffer> {
  const reply = await call<unknown>(command, args);
  if (reply instanceof ArrayBuffer) return reply;
  if (Array.isArray(reply)) return Uint8Array.from(reply as number[]).buffer;
  throw new Error("The app sent that file in a form this page can't read.");
}

/** Runs a shell command whose whole input is a file's raw bytes, with anything
 * else about it in `headers`. */
export async function sendBytes<T>(command: string, bytes: ArrayBuffer, headers: Record<string, string>): Promise<T> {
  if (!inShell()) throw new Error(`Open ${PRODUCT_NAME} on your computer to do that.`);
  return invoke<T>(command, bytes, { headers });
}

/** Listens for a GrokHub event, in the shell or from the paired desktop. */
export function subscribe<T>(event: string, handler: (payload: T) => void): Promise<UnlistenFn> {
  if (inShell()) return listen<T>(event, (e) => handler(e.payload));
  const fn = handler as (payload: unknown) => void;
  const set = handlers.get(event) ?? new Set();
  set.add(fn);
  handlers.set(event, set);
  return Promise.resolve(() => {
    set.delete(fn);
  });
}

/** Streams a spoken reply audio file from the paired desktop over `/remote/v1/tts`. */
export async function fetchRemoteTtsAudio(
  text: string,
  conversationId?: string | null,
): Promise<{ blob: Blob; voice: string }> {
  const now = link;
  if (!now) throw new Error(NOT_PAIRED);
  const res = await fetch(`${now.base}${REMOTE_PREFIX}/tts`, {
    method: "POST",
    credentials: "omit",
    cache: "no-store",
    headers: {
      "Content-Type": "application/json",
      ...auth(now.code),
    },
    body: JSON.stringify({ text, conversationId: conversationId ?? null }),
  });
  if (res.status === 401) {
    if (loadRememberedToken() === now.code) clearRememberedToken();
    if (link === now) setLink(null);
    throw new Error(CODE_REFUSED);
  }
  if (!res.ok) {
    const err = await res.json().catch(() => ({ error: `TTS failed (${res.status})` }));
    throw new Error((err as { error?: string }).error || `TTS failed (${res.status})`);
  }
  const voice = res.headers.get("X-Nyx-Voice") ?? "";
  return { blob: await res.blob(), voice };
}

/** Lazy Tauri webview handle for desktop-only drag/drop events inside the shell. */
export async function currentWebview() {
  const { getCurrentWebview } = await import("@tauri-apps/api/webview");
  return getCurrentWebview();
}

/** Lazy Tauri window handle for desktop-only close/lifecycle hooks inside the shell. */
export async function currentWindow() {
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  return getCurrentWindow();
}
