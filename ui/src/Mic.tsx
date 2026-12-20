// Push to talk (LO-17j): hold the mic (or Ctrl+G) to record, let go to turn
// it into words in the draft. A quick tap (or Enter/Space on the button)
// starts it instead, and the next tap stops it. It never sends; the person
// presses Send. The mic stays open for a short while after, shown by a dot on
// the button, so the next one starts at once and keeps the half second before
// the press; letting go keeps a short tail so the last word is not cut off.
// Hiding the window ends a recording and closes the mic.
import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { Mic as MicIcon } from "lucide-react";
import { transcribe } from "./api";
import { PRODUCT_NAME } from "./brand";
import { errorText } from "./errorText";
import { Tooltip } from "./features/floating/Tooltip";
import { Orb } from "./Orb";
import { downsample, encodeWav, toBase64 } from "./wav";

/** The desktop refuses more (src-tauri/src/voice.rs). */
export const MAX_MS = 60_000;
/** Phone companion PTT cap: matches Rust's 20s remote WAV limit. */
export const REMOTE_MAX_MS = 20_000;
export const MIC_DENIED = `${PRODUCT_NAME} isn't allowed to use the microphone. Allow it in your system settings, then try the mic again.`;
export const NO_MIC = "No microphone found.";
export const CANT_RECORD = "This device can't record here.";
export const NOTHING_HEARD = "Didn't catch any words. Tap the mic, speak, then tap it again.";

/** The note when the length cap, not the person, ended the recording. */
export function capNote(maxMs: number): string {
  return `Stopped at the ${Math.round(maxMs / 1000)} second limit. Tap the mic to keep going.`;
}

/** The words go after what's typed, with one space between. */
export function appendDraft(draft: string, words: string): string {
  const said = words.trim();
  if (!said) return draft;
  const typed = draft.trimEnd();
  return typed ? `${typed} ${said}` : said;
}

/** Kept from just before the press, so a word that starts with it isn't clipped. */
export const PRE_ROLL_MS = 500;
/** Kept after letting go, so the last word isn't cut off. */
export const TAIL_MS = 300;
/** How long the mic stays open after a recording, so the next one starts at once. */
export const WARM_MS = 30_000;
/** A press let go sooner than this is a tap: it keeps recording until the next press. */
export const TAP_MS = 300;

type AudioCtor = typeof AudioContext;

/** One open mic, shared by every hold until it has been idle for a while. */
interface Warm {
  stream: MediaStream;
  ctx: AudioContext;
  stop: () => void;
  /** The last moment before a press. */
  ring: Float32Array[];
  /** The hold under way, if any. */
  taking: Float32Array[] | null;
  idle?: ReturnType<typeof setTimeout>;
}

let warm: Promise<Warm> | null = null;

// Whether the mic is open right now, for the dot on the button.
let micOn = false;
const micWatchers = new Set<() => void>();
function setMicOn(on: boolean) {
  if (micOn === on) return;
  micOn = on;
  for (const watcher of micWatchers) watcher();
}
function watchMic(watcher: () => void) {
  micWatchers.add(watcher);
  return () => void micWatchers.delete(watcher);
}
const isMicOn = () => micOn;

function onChunk(w: Warm, chunk: Float32Array) {
  if (w.taking) {
    w.taking.push(chunk);
    return;
  }
  w.ring.push(chunk);
  const keep = (w.ctx.sampleRate * PRE_ROLL_MS) / 1000;
  let total = w.ring.reduce((n, c) => n + c.length, 0);
  while (w.ring.length > 1 && total - w.ring[0].length >= keep) total -= w.ring.shift()!.length;
}

/** Copy the mic's samples off the audio thread when the webview can; the
 * older processor otherwise (and in tests). */
export async function tap(ctx: AudioContext, source: MediaStreamAudioSourceNode, take: (c: Float32Array) => void) {
  if (ctx.audioWorklet) {
    try {
      await ctx.audioWorklet.addModule("/mic-worklet.js");
      const node = new AudioWorkletNode(ctx, "mic-tap", { numberOfOutputs: 0 });
      node.port.onmessage = (e: MessageEvent<Float32Array>) => take(e.data);
      source.connect(node);
      return () => {
        node.port.onmessage = null;
        node.disconnect();
      };
    } catch {
      // Fall through to the processor.
    }
  }
  const node = ctx.createScriptProcessor(4096, 1, 1);
  node.onaudioprocess = (event) => take(new Float32Array(event.inputBuffer.getChannelData(0)));
  source.connect(node);
  node.connect(ctx.destination);
  return () => {
    node.onaudioprocess = null;
    node.disconnect();
  };
}

async function openWarm(): Promise<Warm> {
  const Ctx: AudioCtor | undefined =
    window.AudioContext ?? (window as unknown as { webkitAudioContext?: AudioCtor }).webkitAudioContext;
  if (!navigator.mediaDevices?.getUserMedia || !Ctx) throw new Error(CANT_RECORD);
  const stream = await navigator.mediaDevices.getUserMedia({
    audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
  });
  const ctx = new Ctx();
  let source: MediaStreamAudioSourceNode | null = null;
  try {
    source = ctx.createMediaStreamSource(stream);
    const w: Warm = { stream, ctx, stop: () => {}, ring: [], taking: null };
    const untap = await tap(ctx, source, (c) => onChunk(w, c));
    const activeSource = source;
    w.stop = () => {
      untap();
      activeSource.disconnect();
    };
    return w;
  } catch (err) {
    source?.disconnect();
    for (const track of stream.getTracks()) track.stop();
    void ctx.close();
    throw err;
  }
}

let warmGen = 0;

/** Close the mic now (idle long enough, or the chat went away). */
export async function closeMic() {
  warmGen += 1;
  const open = warm;
  warm = null;
  setMicOn(false);
  if (!open) return;
  const w = await open.catch(() => null);
  if (!w) return;
  clearTimeout(w.idle);
  w.stop();
  for (const track of w.stream.getTracks()) track.stop();
  await w.ctx.close();
}

interface Recording {
  /** Stops taking (after the tail) and hands back the WAV. */
  stop: () => Promise<Uint8Array>;
}

async function record(): Promise<Recording> {
  if (!warm) {
    const gen = ++warmGen;
    const opened = openWarm();
    warm = opened;
    opened.catch(() => {
      if (warm === opened) warm = null;
      void gen;
    });
  }
  const myWarm = warm;
  const myGen = warmGen;
  const w = await myWarm;
  if (myGen !== warmGen || warm !== myWarm) {
    throw new DOMException("Mic closed", "AbortError");
  }
  setMicOn(true);
  clearTimeout(w.idle);
  w.taking = w.ring;
  w.ring = [];
  return {
    stop: async () => {
      await new Promise((done) => setTimeout(done, TAIL_MS));
      const chunks = w.taking ?? [];
      w.taking = null;
      if (warm === myWarm) {
        w.idle = setTimeout(() => {
          if (warm === myWarm) void closeMic();
        }, document.hidden ? 0 : WARM_MS);
      }
      const all = new Float32Array(chunks.reduce((n, c) => n + c.length, 0));
      let at = 0;
      for (const c of chunks) {
        all.set(c, at);
        at += c.length;
      }
      return encodeWav(downsample(all, w.ctx.sampleRate));
    },
  };
}

function micNote(err: unknown): string {
  const name = err instanceof Error || err instanceof DOMException ? err.name : "";
  if (name === "NotAllowedError" || name === "SecurityError") return MIC_DENIED;
  if (name === "NotFoundError" || name === "OverconstrainedError") return NO_MIC;
  if (err instanceof Error && err.message === CANT_RECORD) return CANT_RECORD;
  return errorText(err);
}

/** held: let go to stop. tapped: the next press stops it. */
type State = "idle" | "held" | "tapped" | "transcribing";

/** The hold-to-talk button. `active`: the Chat tab shows, so Ctrl+G is for it. */
export function Mic({
  onText,
  onError,
  onHint,
  conversationId,
  active,
  maxMs = MAX_MS,
}: {
  onText: (words: string) => void;
  /** A note for the chat's error line (no mic, permission, the desktop's refusal). */
  onError: (note: string) => void;
  /** Which engine heard the words and why, or "" as a new hold starts. Only
   * set when it was heard on this computer, or by xAI in a chat that runs
   * here; it is a hint, never the error line. */
  onHint?: (line: string) => void;
  /** The chat the words are for: it picks the engine. */
  conversationId?: string | null;
  active: boolean;
  maxMs?: number;
}) {
  const [state, setState] = useState<State>("idle");
  const warmOn = useSyncExternalStore(watchMic, isMicOn);
  const setNote = (note: string) => onError(note);
  const pending = useRef<Promise<Recording | null> | null>(null);
  const finishing = useRef(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  // True once the mic is open; until then a permission prompt may hold the focus.
  const opened = useRef(false);
  // The chat on screen now, and the one the hold began in: a line heard for
  // one never shows under the other.
  const chatNow = useRef(conversationId);
  useLayoutEffect(() => {
    chatNow.current = conversationId;
  }, [conversationId]);
  const heldIn = useRef(conversationId);
  // How the recording under way stops: "hold" on letting go, "tap" on the next press.
  const mode = useRef<"hold" | "tap" | null>(null);
  const pressedAt = useRef(0);

  function start(how: "hold" | "tap") {
    if (pending.current || finishing.current || state === "transcribing") return;
    onHint?.("");
    heldIn.current = conversationId;
    mode.current = how;
    pressedAt.current = Date.now();
    setState(how === "hold" ? "held" : "tapped");
    opened.current = false;
    const taking: Promise<Recording | null> = record().then(
      (rec) => {
        opened.current = true;
        return rec;
      },
      (err: unknown) => {
        setNote(micNote(err));
        // A tap waits for no let go: end it here.
        if (pending.current === taking) void finish();
        return null;
      },
    );
    pending.current = taking;
    timer.current = setTimeout(() => {
      setNote(capNote(maxMs));
      void finish();
    }, maxMs);
  }

  /** The button or Ctrl+G goes down: start a hold, or stop a tapped recording. */
  function press() {
    if (mode.current === "tap") void finish();
    else start("hold");
  }

  /** Let go: a hold ends; a press that short was a tap and keeps recording. */
  function release() {
    if (!pending.current || mode.current !== "hold") return;
    if (Date.now() - pressedAt.current < TAP_MS) {
      mode.current = "tap";
      setState("tapped");
      return;
    }
    void finish();
  }

  /** Enter, Space or an assistive click: start, or stop what's recording. */
  function toggle() {
    if (pending.current) void finish();
    else start("tap");
  }

  async function finish() {
    const started = pending.current;
    if (!started || finishing.current) return;
    finishing.current = true;
    pending.current = null;
    mode.current = null;
    clearTimeout(timer.current);
    try {
      const rec = await started;
      if (!rec) return;
      setState("transcribing");
      const wav = await rec.stop();
      if (wav.length <= 44) {
        setNote(NOTHING_HEARD);
        return;
      }
      const chat = heldIn.current;
      const heard = await transcribe(toBase64(wav), chat);
      if (!heard.words.trim()) {
        setNote(NOTHING_HEARD);
        return;
      }
      onText(heard.words);
      if (heard.line && chatNow.current === chat) onHint?.(heard.line);
    } catch (err) {
      setNote(errorText(err));
    } finally {
      finishing.current = false;
      setState("idle");
    }
  }

  // Ctrl+G holds (or taps) to talk while the chat shows, as in the cabin.
  const live = useRef({ press, release, finish, active });
  live.current = { press, release, finish, active };
  useEffect(() => {
    const down = (e: KeyboardEvent) => {
      if (!live.current.active || !e.ctrlKey || e.key.toLowerCase() !== "g") return;
      e.preventDefault();
      if (!e.repeat) live.current.press();
    };
    const up = (e: KeyboardEvent) => {
      if (e.key.toLowerCase() === "g" || e.key === "Control") live.current.release();
    };
    // A window that loses focus never gets the keyup: end a hold as letting
    // go does. Not while the mic is still opening: its permission prompt takes
    // the focus too, and the keys are still held when it closes. A tapped
    // recording waits for its tap.
    const blur = () => {
      if (opened.current && mode.current === "hold") void live.current.finish();
    };
    // A hidden window never keeps the mic: end what's recording (its words
    // still reach the draft) and close it.
    const leave = () => {
      if (pending.current) void live.current.finish();
      else void closeMic();
    };
    const visibility = () => {
      if (document.hidden) leave();
    };
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    window.addEventListener("blur", blur);
    window.addEventListener("pagehide", leave);
    document.addEventListener("visibilitychange", visibility);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
      window.removeEventListener("blur", blur);
      window.removeEventListener("pagehide", leave);
      document.removeEventListener("visibilitychange", visibility);
    };
  }, []);

  useEffect(
    () => () => {
      clearTimeout(timer.current);
      void closeMic();
    },
    [],
  );

  const recording = state === "held" || state === "tapped";
  const label =
    state === "held"
      ? "Listening… let go to stop"
      : state === "tapped"
        ? "Listening… tap to stop"
        : state === "transcribing"
          ? "Turning speech into text"
          : warmOn
            ? "Tap or hold to talk (Ctrl+G). The mic is still on so the next one starts at once"
            : "Tap or hold to talk (Ctrl+G)";
  return (
    <Tooltip label={label} touchHold={false}>
      <button
        type="button"
        className={recording ? "quiet mic recording" : warmOn ? "quiet mic warm" : "quiet mic"}
        aria-label={label}
        aria-pressed={recording}
        disabled={state === "transcribing"}
        onPointerDown={(e) => {
          e.preventDefault();
          // A finger that slides off the button while talking keeps the hold.
          e.currentTarget.setPointerCapture?.(e.pointerId);
          press();
        }}
        onPointerUp={release}
        onPointerCancel={release}
        onLostPointerCapture={release}
        // Pointers press and let go above; a click with no pointer behind it
        // is Enter, Space or an assistive tool.
        onClick={(e) => {
          if (e.detail === 0) toggle();
        }}
      >
        {state === "transcribing" ? (
          <Orb state="composing" />
        ) : recording ? (
          <Orb state="listening" />
        ) : (
          <MicIcon size={18} strokeWidth={1.8} aria-hidden />
        )}
        {warmOn && !recording && <span className="mic-on-dot" aria-hidden />}
      </button>
    </Tooltip>
  );
}
