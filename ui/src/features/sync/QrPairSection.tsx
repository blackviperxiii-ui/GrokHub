import { useEffect, useRef, useState } from "react";
import {
  confirmSharePair,
  confirmVerifiedJoin,
  getSharePendingPair,
  getShareQr,
  parsePairQr,
  pollVerifiedJoin,
  type PairSessionState,
  type PendingPairView,
  type ShareQrView,
  type VerificationSas,
  type VerifiedJoinView,
} from "./syncApi";
import "./Sync.css";

interface BarcodeDetectorLike {
  detect(source: ImageBitmapSource): Promise<{ rawValue?: string }[]>;
}

interface BarcodeDetectorCtor {
  new (options?: { formats?: string[] }): BarcodeDetectorLike;
}

function getBarcodeDetector(): BarcodeDetectorCtor | null {
  const win = window as unknown as { BarcodeDetector?: BarcodeDetectorCtor };
  return typeof win.BarcodeDetector === "function" ? win.BarcodeDetector : null;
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
  onMatch: () => void;
  onMismatch: () => void;
  onCancel: () => void;
}) {
  const [mode, setMode] = useState<"emoji" | "numeric">("emoji");
  const isTerminal =
    state === "paired" ||
    state === "expired" ||
    state === "cancelled" ||
    state === "mismatch" ||
    state === "too_many_attempts";

  return (
    <div className="sync-verify-card" role="region" aria-label={title}>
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
      {!isTerminal && (
        <div className="sync-peer-meta">
          This device: {localConfirmed ? "Confirmed" : "Waiting"} · Other device:{" "}
          {remoteConfirmed ? "Confirmed" : "Waiting"}
        </div>
      )}
      {!isTerminal && (
        <div className="card-buttons">
          <button
            type="button"
            className="primary"
            disabled={busy || localConfirmed}
            onClick={onMatch}
          >
            {localConfirmed ? "Waiting for other device…" : "Codes match"}
          </button>
          <button type="button" className="danger" disabled={busy} onClick={onMismatch}>
            Do not match
          </button>
          <button type="button" className="quiet" disabled={busy} onClick={onCancel}>
            Cancel
          </button>
        </div>
      )}
    </div>
  );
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
  const [busy, setBusy] = useState(false);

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

  useEffect(() => {
    if (!shown || !shareOn) return;
    let live = true;
    const poll = () => {
      Promise.resolve()
        .then(() => getSharePendingPair())
        .then(
          (next) => {
            if (!live) return;
            setPending(next);
            if (next?.state === "paired") onPaired?.();
          },
          () => {},
        );
    };
    poll();
    const timer = window.setInterval(poll, 1500);
    return () => {
      live = false;
      window.clearInterval(timer);
    };
  }, [shown, shareOn, onPaired]);

  async function decide(sessionId: string, accept: boolean) {
    setBusy(true);
    try {
      const next = await confirmSharePair(sessionId, accept);
      setPending(next);
      if (next?.state === "paired") onPaired?.();
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      {activeQr && (
        <div className="sync-qr-block" aria-label="Local pairing QR code">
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
          busy={busy}
          onMatch={() => void decide(pending.sessionId, true)}
          onMismatch={() => void decide(pending.sessionId, false)}
          onCancel={() => void decide(pending.sessionId, false)}
        />
      )}
    </>
  );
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
  const [scanning, setScanning] = useState(false);
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const fileRef = useRef<HTMLInputElement | null>(null);

  function stopCamera() {
    if (streamRef.current) {
      for (const track of streamRef.current.getTracks()) track.stop();
      streamRef.current = null;
    }
    setScanning(false);
  }

  useEffect(() => () => stopCamera(), []);

  async function handleDecodedText(raw: string) {
    try {
      const payload = await parsePairQr(raw);
      stopCamera();
      onDecoded(payload.address, payload.code, payload.certFp ?? null);
    } catch (err) {
      onError(err instanceof Error ? err.message : String(err));
    }
  }

  async function importImage(file: File | undefined) {
    if (!file) return;
    const Detector = getBarcodeDetector();
    if (!Detector) {
      onError("QR image scanning is unavailable on this browser. Enter the address and code manually.");
      return;
    }
    try {
      const bitmap = await createImageBitmap(file);
      const detector = new Detector({ formats: ["qr_code"] });
      const results = await detector.detect(bitmap);
      const raw = results.find((r) => r.rawValue)?.rawValue;
      if (!raw) {
        onError("No QR code found in that image.");
        return;
      }
      await handleDecodedText(raw);
    } catch {
      onError("Couldn't read that QR image.");
    }
  }

  async function startCamera() {
    const Detector = getBarcodeDetector();
    if (!Detector || !navigator.mediaDevices?.getUserMedia) {
      onError("Camera QR scanning is unavailable here. Import a QR image or enter the code manually.");
      return;
    }
    try {
      const stream = await navigator.mediaDevices.getUserMedia({
        video: { facingMode: "environment" },
      });
      streamRef.current = stream;
      setScanning(true);
      const detector = new Detector({ formats: ["qr_code"] });
      const tick = async () => {
        if (!streamRef.current || !videoRef.current) return;
        try {
          const hits = await detector.detect(videoRef.current);
          const raw = hits.find((h) => h.rawValue)?.rawValue;
          if (raw) {
            await handleDecodedText(raw);
            return;
          }
        } catch {
          // continue scanning
        }
        window.setTimeout(() => void tick(), 400);
      };
      window.setTimeout(() => void tick(), 400);
    } catch {
      onError("Couldn't open the camera.");
    }
  }

  useEffect(() => {
    if (scanning && videoRef.current && streamRef.current) {
      videoRef.current.srcObject = streamRef.current;
      void videoRef.current.play().catch(() => {});
    }
  }, [scanning]);

  return (
    <div className="sync-activity-actions">
      <button
        type="button"
        className="quiet"
        disabled={disabled}
        onClick={() => (scanning ? stopCamera() : void startCamera())}
      >
        {scanning ? "Stop camera" : "Scan QR"}
      </button>
      <button
        type="button"
        className="quiet"
        disabled={disabled}
        onClick={() => fileRef.current?.click()}
      >
        Import QR image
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
      {scanning && <video ref={videoRef} className="sync-qr-video" muted playsInline />}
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
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (session.state !== "verifying") return;
    let live = true;
    const timer = window.setInterval(() => {
      Promise.resolve()
        .then(() => pollVerifiedJoin(session.sessionId))
        .then(
          (next) => {
            if (!live) return;
            onUpdated(next);
            if (next.state === "paired") onDone();
          },
          () => {},
        );
    }, 1500);
    return () => {
      live = false;
      window.clearInterval(timer);
    };
  }, [session.sessionId, session.state, onUpdated, onDone]);

  async function act(action: "confirm" | "mismatch" | "cancel") {
    setBusy(true);
    try {
      const next = await confirmVerifiedJoin(session.sessionId, action);
      onUpdated(next);
      if (next.state === "paired") onDone();
    } finally {
      setBusy(false);
    }
  }

  if (!session.verification) return null;

  return (
    <VerificationSasDisplay
      sas={session.verification}
      title={`Verify pairing with ${session.hubName || session.address}`}
      state={session.state}
      localConfirmed={session.localConfirmed}
      remoteConfirmed={session.remoteConfirmed}
      busy={busy}
      onMatch={() => void act("confirm")}
      onMismatch={() => void act("mismatch")}
      onCancel={() => void act("cancel")}
    />
  );
}
