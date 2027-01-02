import { useCallback, useEffect, useEffectEvent, useRef, useState } from "react";
import { documentIsVisible } from "../poll/startPoll";
import { usePoll } from "../poll/usePoll";
import { createQrDecoder, decodeQrImage } from "./qrDecode";
import {
  confirmSharePair,
  confirmVerifiedJoin,
  getSharePendingPair,
  getShareQr,
  parsePairQr,
  pollVerifiedJoin,
  type PairQrPayload,
  type PairSessionState,
  type PendingPairView,
  type ShareQrView,
  type VerificationSas,
  type VerifiedJoinView,
} from "./syncApi";
import "./Sync.css";
import "./QrPairSection.css";

const POLL_MS = 1500;
const SCAN_MS = 400;

type Decision = "confirm" | "mismatch" | "cancel";

const DECISION_ERRORS: Record<Decision, string> = {
  confirm: "Couldn't confirm pairing. Try again.",
  mismatch: "Couldn't reject pairing. Try again.",
  cancel: "Couldn't cancel pairing. Try again.",
};

const INVALID_QR = "That isn't a valid pairing QR code. Use the code shown on the other device.";
const CAMERA_FALLBACK = "Import a QR image or enter the code manually.";
const SCAN_FAILED = `Camera scanning stopped. ${CAMERA_FALLBACK}`;

function isTerminal(state: PairSessionState): boolean {
  switch (state) {
    case "offered":
    case "connected":
    case "verifying":
      return false;
    case "paired":
    case "expired":
    case "cancelled":
    case "mismatch":
    case "too_many_attempts":
      return true;
    default: {
      const unhandled: never = state;
      return Boolean(unhandled);
    }
  }
}

function stateLabel(state: PairSessionState): string {
  switch (state) {
    case "offered":
      return "Offered";
    case "connected":
      return "Connected";
    case "verifying":
      return "Verify codes match on both devices";
    case "paired":
      return "Paired";
    case "expired":
      return "Pairing expired";
    case "cancelled":
      return "Pairing cancelled";
    case "mismatch":
      return "Codes did not match — pairing aborted";
    case "too_many_attempts":
      return "Too many attempts — start over";
  }
}

/** Displays 7 emoji or numeric verification code with an instant switch. */
export function VerificationSasDisplay({
  sas,
  title,
  state,
  localConfirmed,
  remoteConfirmed,
  busy = false,
  error = null,
  onMatch,
  onMismatch,
  onCancel,
}: {
  sas: VerificationSas;
  title: string;
  state: PairSessionState;
  localConfirmed: boolean;
  remoteConfirmed: boolean;
  busy?: boolean;
  error?: string | null;
  onMatch: () => void;
  onMismatch: () => void;
  onCancel: () => void;
}) {
  const [mode, setMode] = useState<"emoji" | "numeric">("emoji");
  const actionsRef = useRef<HTMLDivElement | null>(null);
  const pressedRef = useRef<HTMLButtonElement | null>(null);
  const terminal = isTerminal(state);

  // Disabling the pressed button drops keyboard focus; give it back after a failure.
  useEffect(() => {
    if (busy) return;
    const pressed = pressedRef.current;
    pressedRef.current = null;
    if (!error || !pressed || !actionsRef.current?.contains(pressed)) return;
    const active = document.activeElement;
    if (!active || active === document.body) pressed.focus();
  }, [busy, error]);

  function press(button: HTMLButtonElement, run: () => void) {
    pressedRef.current = button;
    run();
  }

  return (
    <div className="sync-verify-card qr-pair-card" role="region" aria-label={title}>
      <div className="fleet-card-head">
        <div className="card-title">{title}</div>
        <button
          type="button"
          className="quiet"
          onClick={() => setMode((m) => (m === "emoji" ? "numeric" : "emoji"))}
        >
          {mode === "emoji" ? "Show numeric code" : "Show emoji"}
        </button>
      </div>
      <div className="sync-peer-meta">
        {stateLabel(state)}. No user data is exchanged until both devices confirm.
      </div>
      {mode === "emoji" ? (
        <div className="sync-verify-emojis" aria-label="Verification emoji">
          {sas.emojis.map((glyph, idx) => (
            <div key={`${idx}-${glyph}`} className="sync-verify-emoji-item">
              <span className="sync-verify-emoji-glyph" aria-hidden="true">
                {glyph}
              </span>
              <span className="sync-verify-emoji-label">
                {sas.emojiLabels[idx] ?? ""}
              </span>
            </div>
          ))}
        </div>
      ) : (
        <div className="sync-verify-code" aria-label="Verification numeric code">
          {sas.numericCode}
        </div>
      )}
      {!terminal && (
        <div className="sync-peer-meta">
          This device: {localConfirmed ? "Confirmed" : "Waiting"} · Other device:{" "}
          {remoteConfirmed ? "Confirmed" : "Waiting"}
        </div>
      )}
      {!terminal && (
        <div ref={actionsRef} className="card-buttons qr-pair-actions">
          <button
            type="button"
            className="primary"
            disabled={busy || localConfirmed}
            onClick={(e) => press(e.currentTarget, onMatch)}
          >
            {localConfirmed ? "Waiting for other device…" : "Codes match"}
          </button>
          <button type="button" className="danger" disabled={busy} onClick={(e) => press(e.currentTarget, onMismatch)}>
            Do not match
          </button>
          <button type="button" className="quiet" disabled={busy} onClick={(e) => press(e.currentTarget, onCancel)}>
            Cancel
          </button>
        </div>
      )}
      {!terminal && error && (
        <p className="qr-pair-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}
/** Returns a function that runs `notify` at most once per pairing session. */
function useOncePerSession(notify: (() => void) | undefined): (sessionId: string) => void {
  const notified = useRef(new Set<string>());
  return (sessionId) => {
    if (notified.current.has(sessionId)) return;
    notified.current.add(sessionId);
    notify?.();
  };
}

interface PollRun {
  live: boolean;
  inFlight: boolean;
  /** Bumped when a decision lands, so an older poll answer can't undo it. */
  epoch: number;
}

/**
 * Polls one pairing panel through usePoll with at most one request in flight.
 * Answers that arrive after unmount, disabling, or a `runKey` change are dropped.
 * Returns a function that discards the answer of the request in flight.
 */
function usePairPoll<T>({
  runKey,
  immediate,
  request,
  apply,
}: {
  runKey: string | null;
  immediate: boolean;
  request: () => Promise<T>;
  apply: (next: T) => void;
}): () => void {
  const runRef = useRef<PollRun | null>(null);

  function tick() {
    const run = runRef.current;
    if (!run || run.inFlight) return;
    run.inFlight = true;
    const epoch = run.epoch;
    void (async () => {
      try {
        await Promise.resolve();
        if (!run.live) return;
        const next = await request();
        if (run.live && run.epoch === epoch) apply(next);
      } catch {
        // The next tick tries again.
      } finally {
        run.inFlight = false;
      }
    })();
  }
  const firstTick = useEffectEvent(tick);

  useEffect(() => {
    if (runKey === null) return;
    const run: PollRun = { live: true, inFlight: false, epoch: 0 };
    runRef.current = run;
    if (immediate && documentIsVisible()) firstTick();
    return () => {
      run.live = false;
      runRef.current = null;
    };
  }, [runKey, immediate]);

  usePoll(tick, { intervalMs: POLL_MS, enabled: runKey !== null });

  return () => {
    if (runRef.current) runRef.current.epoch += 1;
  };
}

/** Runs one verification decision at a time and keeps a plain error when it fails. */
function useDecision(sessionId: string | null) {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<{ sessionId: string; message: string } | null>(null);
  const inFlight = useRef(false);

  async function run<T>(
    id: string,
    decision: Decision,
    send: () => Promise<T>,
    apply: (next: T) => void,
  ) {
    if (inFlight.current) return;
    inFlight.current = true;
    setBusy(true);
    setFailure(null);
    let next: T;
    try {
      next = await send();
    } catch {
      setFailure({ sessionId: id, message: DECISION_ERRORS[decision] });
      return;
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
    apply(next);
  }

  return { busy, error: failure && failure.sessionId === sessionId ? failure.message : null, run };
}

interface LatestSession {
  session: PendingPairView;
  /** A poll found no session. The hub removes one as soon as pairing is finalized. */
  cleared: boolean;
}

/** Locally rendered QR code + incoming mutual verification card on Share side. */
export function ShareQrPanel({
  shareOn,
  shareCode,
  shown = true,
  onPaired,
}: {
  shareOn: boolean;
  shareCode: string;
  shown?: boolean;
  onPaired?: () => void;
}) {
  const [qr, setQr] = useState<ShareQrView | null>(null);
  const [pending, setPending] = useState<PendingPairView | null>(null);
  const latestRef = useRef<LatestSession | null>(null);
  const mountedRef = useRef(false);
  const notifyPaired = useOncePerSession(onPaired);
  const decision = useDecision(pending?.sessionId ?? null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!shown || !shareOn || !shareCode) return;
    let live = true;
    Promise.resolve()
      .then(() => getShareQr())
      .then(
        (next) => {
          if (live && next?.svg) setQr(next);
        },
        () => {
          if (live) setQr(null);
        },
      );
    return () => {
      live = false;
    };
  }, [shown, shareOn, shareCode]);

  const activeQr = shown && shareOn && shareCode && qr?.code === shareCode ? qr : null;

  function show(next: PendingPairView | null) {
    if (next) latestRef.current = { session: next, cleared: false };
    else if (latestRef.current) latestRef.current.cleared = true;
    setPending(next);
    if (next?.state === "paired") notifyPaired(next.sessionId);
  }

  const dropStalePoll = usePairPoll({
    runKey: shown && shareOn ? "share" : null,
    immediate: true,
    request: () => getSharePendingPair(),
    apply: show,
  });

  function decide(sessionId: string, choice: Decision) {
    void decision.run(
      sessionId,
      choice,
      () => confirmSharePair(sessionId, choice === "confirm"),
      (next) => {
        const latest = latestRef.current;
        if (!mountedRef.current || latest?.session.sessionId !== sessionId) return;
        if (isTerminal(latest.session.state)) return;
        if (latest.cleared) {
          // Keep the card closed and leave any newer poll alone.
          if (next?.state === "paired") notifyPaired(sessionId);
          return;
        }
        dropStalePoll();
        show(next);
      },
    );
  }

  return (
    <>
      {activeQr && (
        <div className="sync-qr-block qr-pair-block" aria-label="Local pairing QR code">
          <div className="sync-qr-svg">
            <img
              src={`data:image/svg+xml;utf8,${encodeURIComponent(activeQr.svg)}`}
              alt="Scan this QR code from another device to pair"
              width={152}
              height={152}
            />
          </div>
          <div className="sync-peer-meta">
            Generated locally on this device. Scan or import the QR image, or enter the
            6-character code.
          </div>
        </div>
      )}
      {pending?.verification && (
        <VerificationSasDisplay
          sas={pending.verification}
          title={`Confirm pairing with ${pending.peerName}`}
          state={pending.state}
          localConfirmed={pending.localConfirmed}
          remoteConfirmed={pending.remoteConfirmed}
          busy={decision.busy}
          error={decision.error}
          onMatch={() => decide(pending.sessionId, "confirm")}
          onMismatch={() => decide(pending.sessionId, "mismatch")}
          onCancel={() => decide(pending.sessionId, "cancel")}
        />
      )}
    </>
  );
}

/** Whether a camera seems present. Never prompts; assumes one when listing fails. */
function useCameraAvailable(): boolean {
  const [available, setAvailable] = useState(false);

  useEffect(() => {
    const media = navigator.mediaDevices;
    if (typeof media?.getUserMedia !== "function") return;
    let latest = 0;
    const check = async () => {
      const id = ++latest;
      let found = true;
      try {
        const devices = await media.enumerateDevices();
        found = devices.some((device) => device.kind === "videoinput");
      } catch {
        // Unknown: keep the button and report a failure when opening.
      }
      if (id === latest) setAvailable(found);
    };
    const onChange = () => void check();
    onChange();
    media.addEventListener?.("devicechange", onChange);
    return () => {
      latest += 1;
      media.removeEventListener?.("devicechange", onChange);
    };
  }, []);

  return available;
}

interface Scan {
  stream: MediaStream | null;
  timer: number | undefined;
}

function stopTracks(stream: MediaStream) {
  for (const track of stream.getTracks()) track.stop();
}

function cameraError(err: unknown): string {
  const name = err instanceof Error || err instanceof DOMException ? err.name : "";
  if (name === "NotAllowedError" || name === "SecurityError") {
    return `Camera access was denied. ${CAMERA_FALLBACK}`;
  }
  return `Couldn't open the camera. ${CAMERA_FALLBACK}`;
}

async function parseQr(raw: string): Promise<PairQrPayload | null> {
  try {
    return (await parsePairQr(raw)) ?? null;
  } catch {
    return null;
  }
}

/** QR image import + optional camera scan buttons for Join form. */
export function JoinQrTools({
  disabled = false,
  onDecoded,
  onError,
}: {
  disabled?: boolean;
  onDecoded: (address: string, code: string, certFp?: string | null) => void;
  onError: (msg: string) => void;
}) {
  const hasCamera = useCameraAvailable();
  const [phase, setPhase] = useState<"idle" | "opening" | "scanning">("idle");
  const [importing, setImporting] = useState(false);
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const scanRef = useRef<Scan | null>(null);
  const importRef = useRef<object | null>(null);
  const fileRef = useRef<HTMLInputElement | null>(null);

  const stopCamera = useCallback(() => {
    const scan = scanRef.current;
    if (!scan) return;
    scanRef.current = null;
    window.clearTimeout(scan.timer);
    if (scan.stream) stopTracks(scan.stream);
    if (videoRef.current) videoRef.current.srcObject = null;
    setPhase("idle");
  }, []);

  // Also runs when the page is hidden, which keeps this component's state.
  useEffect(
    () => () => {
      stopCamera();
      importRef.current = null;
      setImporting(false);
    },
    [stopCamera],
  );

  useEffect(() => {
    if (disabled) stopCamera();
  }, [disabled, stopCamera]);

  function deliver(payload: PairQrPayload | null) {
    if (payload) onDecoded(payload.address, payload.code, payload.certFp ?? null);
    else onError(INVALID_QR);
  }

  async function importImage(file: File | undefined) {
    if (!file || importRef.current) return;
    stopCamera();
    const job = {};
    importRef.current = job;
    setImporting(true);
    try {
      let raw: string | null;
      try {
        raw = await decodeQrImage(file);
      } catch {
        if (importRef.current === job) onError("Couldn't read that QR image.");
        return;
      }
      if (importRef.current !== job) return;
      if (!raw) {
        onError("No QR code found in that image.");
        return;
      }
      const payload = await parseQr(raw);
      if (importRef.current === job) deliver(payload);
    } finally {
      if (importRef.current === job) {
        importRef.current = null;
        setImporting(false);
      }
    }
  }

  async function startCamera() {
    if (scanRef.current || disabled) return;
    const scan: Scan = { stream: null, timer: undefined };
    scanRef.current = scan;
    setPhase("opening");
    const isCurrent = () => scanRef.current === scan;
    const fail = (message: string) => {
      if (!isCurrent()) return;
      stopCamera();
      onError(message);
    };

    let stream: MediaStream;
    try {
      stream = await navigator.mediaDevices.getUserMedia({
        video: { facingMode: "environment" },
      });
    } catch (err) {
      fail(cameraError(err));
      return;
    }
    if (!isCurrent()) {
      stopTracks(stream);
      return;
    }
    scan.stream = stream;
    setPhase("scanning");
    for (const track of stream.getTracks()) {
      track.addEventListener?.("ended", () => fail(SCAN_FAILED));
    }

    const decode = createQrDecoder("frame");
    const tick = async () => {
      if (!isCurrent()) return;
      let raw: string | null;
      try {
        const video = videoRef.current;
        if (!video) throw new Error("No video element");
        raw = await decode(video);
      } catch {
        fail(SCAN_FAILED);
        return;
      }
      if (!isCurrent()) return;
      if (!raw) {
        scan.timer = window.setTimeout(() => void tick(), SCAN_MS);
        return;
      }
      const payload = await parseQr(raw);
      if (!isCurrent()) return;
      stopCamera();
      deliver(payload);
    };
    scan.timer = window.setTimeout(() => void tick(), SCAN_MS);
  }

  const onPlayFailed = useEffectEvent(() => {
    stopCamera();
    onError(SCAN_FAILED);
  });

  useEffect(() => {
    const video = videoRef.current;
    const scan = scanRef.current;
    if (phase !== "scanning" || !video || !scan?.stream) return;
    video.srcObject = scan.stream;
    Promise.resolve(video.play()).catch((err: unknown) => {
      const interrupted = err instanceof DOMException && err.name === "AbortError";
      if (!interrupted && scanRef.current === scan) onPlayFailed();
    });
  }, [phase]);

  const active = phase !== "idle";

  return (
    <div className="sync-activity-actions qr-pair-tools">
      {(hasCamera || active) && (
        <button
          type="button"
          className="quiet"
          disabled={disabled || importing}
          onClick={() => (active ? stopCamera() : void startCamera())}
        >
          {active ? "Stop camera" : "Scan QR"}
        </button>
      )}
      <button
        type="button"
        className="quiet"
        disabled={disabled}
        aria-disabled={importing || undefined}
        aria-busy={importing || undefined}
        onClick={() => {
          if (!importing) fileRef.current?.click();
        }}
      >
        {importing ? "Reading QR image…" : "Import QR image"}
      </button>
      <input
        ref={fileRef}
        type="file"
        accept="image/*"
        hidden
        aria-label="Import QR code image"
        onChange={(e) => {
          void importImage(e.target.files?.[0]);
          e.target.value = "";
        }}
      />
      {phase === "scanning" && (
        <video
          ref={videoRef}
          className="sync-qr-video qr-pair-video"
          aria-label="Camera preview for QR scanning"
          autoPlay
          muted
          playsInline
        />
      )}
    </div>
  );
}

/** Active verified-join handshake state on the joining device. */
export function JoinVerifyPanel({
  session,
  onUpdated,
  onDone,
}: {
  session: VerifiedJoinView;
  onUpdated: (next: VerifiedJoinView | null) => void;
  onDone: () => void;
}) {
  const { sessionId } = session;
  const notifyDone = useOncePerSession(onDone);
  const decision = useDecision(sessionId);
  const latestRef = useRef(session);

  useEffect(() => {
    latestRef.current = session;
  }, [session]);

  function show(next: VerifiedJoinView) {
    latestRef.current = next;
    onUpdated(next);
    if (next.state === "paired") notifyDone(next.sessionId);
  }

  const dropStalePoll = usePairPoll({
    runKey: session.state === "verifying" ? sessionId : null,
    immediate: false,
    request: () => pollVerifiedJoin(sessionId),
    apply: (next) => {
      if (next.sessionId === sessionId) show(next);
    },
  });

  function act(action: Decision) {
    void decision.run(
      sessionId,
      action,
      () => confirmVerifiedJoin(sessionId, action),
      (next) => {
        const current = latestRef.current;
        if (current.sessionId !== sessionId || isTerminal(current.state)) return;
        dropStalePoll();
        show(next);
      },
    );
  }

  if (!session.verification) return null;

  return (
    <VerificationSasDisplay
      sas={session.verification}
      title={`Verify pairing with ${session.hubName || session.address}`}
      state={session.state}
      localConfirmed={session.localConfirmed}
      remoteConfirmed={session.remoteConfirmed}
      busy={decision.busy}
      error={decision.error}
      onMatch={() => act("confirm")}
      onMismatch={() => act("mismatch")}
      onCancel={() => act("cancel")}
    />
  );
}
