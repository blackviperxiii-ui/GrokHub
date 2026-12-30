import { useEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
import { call } from "../../transport";
import { copyImage } from "../clipboard/copyImage";
import { startPoll } from "../poll/startPoll";
import { setPrintLabPrinter } from "./contextView";
import "./CameraFeed.css";

const CAMERA_TIMEOUT_MS = 15_000;
const ICE_WAIT_MS = 2_000;
const FRAME_CHECK_MS = 100;
const COPIED_RESET_MS = 2_000;
const JPEG_DATA_URL_PREFIX = "data:image/jpeg;base64,";
const CAMERA_RECONNECT_DELAYS_MS = [5_000, 10_000, 20_000, 30_000] as const;
const MAX_CAMERA_RECONNECTS = 5;
const CAMERA_CLEANUP_MS = 3_000;
const CAMERA_JITTER_RATIO = 0.2;
const CAMERA_GAVE_UP = "Camera unavailable. If it stays down, restart the printer.";

function cameraReconnectDelayMs(retries: number): number {
  const base = CAMERA_RECONNECT_DELAYS_MS[Math.min(retries, CAMERA_RECONNECT_DELAYS_MS.length - 1)];
  const jitter = Math.round(base * CAMERA_JITTER_RATIO * Math.random());
  return Math.max(CAMERA_CLEANUP_MS, base + jitter);
}

function cameraOfferHttpStatus(reason: string): number | null {
  const match = /HTTP (\d{3})\b/.exec(reason);
  return match ? Number(match[1]) : null;
}

function cameraFailureStopsRetry(reason: string): boolean {
  if (reason.includes("doesn't support WebRTC")) return true;
  const status = cameraOfferHttpStatus(reason);
  return status !== null && status >= 400 && status < 500;
}

export interface CameraSnapshot {
  dataUrl: string;
  width: number;
  height: number;
}

interface SavedSnapshot {
  token: string;
  name: string;
  folder: string;
  path: string;
  line: string;
  revealLabel: string;
}

interface CameraHandlers {
  onFrame: () => void;
  onError: (error: Error) => void;
}

function localClock(now: Date = new Date()) {
  return {
    weekday: now.getDay(),
    hour: now.getHours(),
    minute: now.getMinutes(),
  };
}

function asError(error: unknown): Error {
  return error instanceof Error ? error : new Error(errorText(error));
}

/** Open a receive-only connection. The returned function closes it once. */
function openCamera(printer: string, video: HTMLVideoElement, handlers: CameraHandlers): () => void {
  const previous = cameraPeers.get(printer);
  cameraPeers.delete(printer);
  previous?.();
  let closed = false;
  let peer: RTCPeerConnection | null = null;
  let stream: MediaStream | null = null;
  let stopFrameChecks: (() => void) | undefined;
  let timeout: ReturnType<typeof setTimeout> | undefined;
  let finishIce: (() => void) | undefined;
  const events = ["loadeddata", "playing", "timeupdate"];

  function close() {
    if (closed) return;
    closed = true;
    clearTimeout(timeout);
    stopFrameChecks?.();
    finishIce?.();
    for (const event of events) video.removeEventListener(event, checkFrame);
    if (peer) {
      peer.ontrack = null;
      peer.onconnectionstatechange = null;
      peer.oniceconnectionstatechange = null;
      for (const transceiver of peer.getTransceivers?.() ?? []) {
        transceiver.receiver.track?.stop();
      }
      peer.close();
    }
    stream?.getTracks().forEach((track) => track.stop());
    video.pause();
    video.srcObject = null;
    if (cameraPeers.get(printer) === close) cameraPeers.delete(printer);
  }

  function fail(error: unknown) {
    if (closed) return;
    close();
    handlers.onError(asError(error));
  }

  let receivedFrame = false;
  function checkFrame() {
    if (closed || receivedFrame || !stream) return;
    if (video.readyState < 2 || video.videoWidth <= 0 || video.videoHeight <= 0) return;
    receivedFrame = true;
    clearTimeout(timeout);
    stopFrameChecks?.();
    for (const event of events) video.removeEventListener(event, checkFrame);
    handlers.onFrame();
  }

  async function connect() {
    if (typeof RTCPeerConnection !== "function") {
      throw new Error("This window doesn't support WebRTC camera video.");
    }
    const pc = new RTCPeerConnection({ iceServers: [] });
    peer = pc;
    timeout = setTimeout(() => {
      // Frame checks pause while the window is hidden, but the failure guard
      // still takes snapshots then: look once more before giving up.
      checkFrame();
      if (!receivedFrame) fail(new Error("The chamber camera didn't send a video frame."));
    }, CAMERA_TIMEOUT_MS);
    pc.ontrack = (event) => {
      if (closed) {
        event.track.stop();
        return;
      }
      if (event.track.kind !== "video") return;
      stream = event.streams[0] ?? new MediaStream([event.track]);
      event.track.addEventListener("ended", () => fail(new Error("The chamber camera stopped sending video.")));
      video.srcObject = stream;
      video.muted = true;
      void video.play()?.catch((error: unknown) => {
        // A later media event can still deliver the frame.
        if (error instanceof Error && error.name === "NotSupportedError") fail(error);
      });
    };
    const checkConnection = () => {
      if (pc.connectionState === "failed" || pc.connectionState === "closed") {
        fail(new Error("The chamber camera connection was lost."));
      } else if (pc.iceConnectionState === "failed" || pc.iceConnectionState === "closed") {
        fail(new Error("The chamber camera connection was lost."));
      }
    };
    pc.onconnectionstatechange = checkConnection;
    pc.oniceconnectionstatechange = checkConnection;

    for (const event of events) video.addEventListener(event, checkFrame);
    stopFrameChecks = startPoll(checkFrame, { intervalMs: FRAME_CHECK_MS });

    const transceiver = pc.addTransceiver("video", { direction: "recvonly" });
    preferH264(transceiver);
    const offer = await pc.createOffer();
    if (closed) return;
    await pc.setLocalDescription(offer);
    if (closed) return;
    await new Promise<void>((resolve) => {
      if (pc.iceGatheringState === "complete") {
        resolve();
        return;
      }
      const timer = setTimeout(() => finish(), ICE_WAIT_MS);
      function finish() {
        clearTimeout(timer);
        pc.removeEventListener("icegatheringstatechange", changed);
        finishIce = undefined;
        resolve();
      }
      function changed() {
        if (pc.iceGatheringState === "complete") finish();
      }
      finishIce = finish;
      pc.addEventListener("icegatheringstatechange", changed);
    });
    if (closed) return;
    const sdp = pc.localDescription?.sdp;
    if (!sdp) throw new Error("Couldn't create a camera offer.");
    const answer = await call<string>("print_lab_camera_offer", { name: printer, offer: sdp });
    if (closed) return;
    await pc.setRemoteDescription({ type: "answer", sdp: answer });
  }

  // Start after the caller has stored the close function.
  cameraPeers.set(printer, close);
  void Promise.resolve()
    .then(() => {
      if (!closed) return connect();
    })
    .catch(fail);
  return close;
}

/** The K2 Plus camera sends H.264. Keep the browser's other codecs after it. */
function preferH264(transceiver: RTCRtpTransceiver) {
  if (typeof RTCRtpReceiver === "undefined" || typeof transceiver.setCodecPreferences !== "function") return;
  const codecs = RTCRtpReceiver.getCapabilities?.("video")?.codecs;
  if (!codecs) return;
  const h264 = codecs.filter((codec) => codec.mimeType.toLowerCase() === "video/h264");
  if (h264.length === 0) return;
  try {
    transceiver.setCodecPreferences([
      ...h264,
      ...codecs.filter((codec) => codec.mimeType.toLowerCase() !== "video/h264"),
    ]);
  } catch {
    // Older webviews keep their default codec order.
  }
}

function encodeFrame(video: HTMLVideoElement): CameraSnapshot {
  const width = video.videoWidth;
  const height = video.videoHeight;
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext("2d");
  if (!context) throw new Error("Couldn't capture the camera snapshot.");
  context.drawImage(video, 0, 0, width, height);
  const dataUrl = canvas.toDataURL("image/jpeg", 0.85);
  if (!dataUrl.startsWith("data:image/jpeg;base64,")) {
    throw new Error("Couldn't encode the camera snapshot as JPEG.");
  }
  return { dataUrl, width, height };
}

interface SharedCamera {
  live: () => HTMLVideoElement | null;
  manualBusy: () => boolean;
  suspend: () => void;
  resume: () => void;
}

const sharedCameras = new Map<string, SharedCamera>();
const sharedCaptures = new Map<string, Promise<CameraSnapshot>>();
const suspendedCameras = new Set<string>();
const cameraPeers = new Map<string, () => void>();

/** Reuse the live WebRTC view, or briefly release it to capture a separate frame. */
export async function captureVisionSnapshot(printer: string, signal: AbortSignal): Promise<CameraSnapshot> {
  const previous = sharedCaptures.get(printer);
  if (previous) await previous.catch(() => undefined);
  if (signal.aborted) throw new Error("The camera snapshot was cancelled.");
  const capture = (async () => {
    const shared = sharedCameras.get(printer);
    if (shared?.manualBusy()) {
      throw new Error("The camera is taking another snapshot.");
    }
    const live = shared?.live();
    if (live && live.readyState >= 2 && live.videoWidth > 0 && live.videoHeight > 0) {
      return encodeFrame(live);
    }
    suspendedCameras.add(printer);
    shared?.suspend();
    try {
      return await captureCameraSnapshot(printer, signal);
    } finally {
      suspendedCameras.delete(printer);
      // The live view may have remounted while this snapshot was captured.
      const current = sharedCameras.get(printer);
      current?.resume();
      if (shared && shared !== current) shared.resume();
    }
  })();
  sharedCaptures.set(printer, capture);
  try {
    return await capture;
  } finally {
    if (sharedCaptures.get(printer) === capture) sharedCaptures.delete(printer);
  }
}

/** Capture the first decoded frame as a JPEG and close the camera connection. */
export function captureCameraSnapshot(printer: string, signal?: AbortSignal): Promise<CameraSnapshot> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(new Error("The camera snapshot was cancelled."));
      return;
    }
    const video = document.createElement("video");
    video.muted = true;
    video.playsInline = true;
    video.autoplay = true;
    video.className = "print-lab-camera-capture";
    video.setAttribute("aria-hidden", "true");
    document.body.appendChild(video);

    let close: (() => void) | undefined;
    let finished = false;
    function cleanup() {
      finished = true;
      signal?.removeEventListener("abort", abort);
      close?.();
      video.remove();
    }
    function abort() {
      if (finished) return;
      cleanup();
      reject(new Error("The camera snapshot was cancelled."));
    }
    signal?.addEventListener("abort", abort, { once: true });

    close = openCamera(printer, video, {
      onFrame: () => {
        if (finished) return;
        try {
          const captured = encodeFrame(video);
          cleanup();
          resolve(captured);
        } catch (error) {
          cleanup();
          reject(asError(error));
        }
      },
      onError: (error) => {
        if (finished) return;
        cleanup();
        reject(error);
      },
    });
    if (finished) close();
  });
}

type FeedState =
  | { kind: "connecting" }
  | { kind: "live" }
  | { kind: "paused" }
  | { kind: "reconnecting" }
  | { kind: "unavailable"; reason: string };

function documentHidden(): boolean {
  return document.hidden || document.visibilityState === "hidden";
}

export function CameraFeed({
  printer,
  thumbnail,
  enabled = true,
  online,
}: {
  printer: string;
  thumbnail: string | null;
  enabled?: boolean;
  online?: boolean;
}) {
  const videoRef = useRef<HTMLVideoElement>(null);
  const liveCloseRef = useRef<(() => void) | null>(null);
  const snapshotRef = useRef<AbortController | null>(null);
  const sharedCaptureRef = useRef(false);
  const liveReadyRef = useRef(false);
  const copiedTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const reconnectTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const retriesRef = useRef(0);
  const wasOnlineRef = useRef(online);
  const snapshotVersionRef = useRef(0);
  const mountedRef = useRef(true);
  const [feed, setFeed] = useState<FeedState>(() =>
    documentHidden() ? { kind: "paused" } : { kind: "connecting" },
  );
  const [attempt, setAttempt] = useState(0);
  const [capturing, setCapturing] = useState(false);
  const [snapshot, setSnapshot] = useState<CameraSnapshot | null>(null);
  const [snapshotError, setSnapshotError] = useState<string | null>(null);
  const [savedFile, setSavedFile] = useState<SavedSnapshot | null>(null);
  const [saving, setSaving] = useState(false);
  const [copying, setCopying] = useState(false);
  const [copied, setCopied] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [brokenThumbnail, setBrokenThumbnail] = useState<string | null>(null);
  const [connection, setConnection] = useState({ printer, enabled, attempt });
  if (connection.printer !== printer || connection.enabled !== enabled || connection.attempt !== attempt) {
    setConnection({ printer, enabled, attempt });
    setFeed(documentHidden() ? { kind: "paused" } : { kind: "connecting" });
  }

  useEffect(() => {
    const video = videoRef.current;
    if (!video || !enabled) return;
    let active = true;

    function clearReconnectTimer() {
      if (reconnectTimerRef.current) {
        clearTimeout(reconnectTimerRef.current);
        reconnectTimerRef.current = null;
      }
    }

    function start() {
      if (
        !active ||
        !video ||
        liveCloseRef.current ||
        snapshotRef.current ||
        sharedCaptureRef.current ||
        documentHidden()
      )
        return;
      liveCloseRef.current = openCamera(printer, video, {
        onFrame: () => {
          liveReadyRef.current = true;
          retriesRef.current = 0;
          clearReconnectTimer();
          if (active) setFeed({ kind: "live" });
        },
        onError: (error) => {
          liveCloseRef.current = null;
          liveReadyRef.current = false;
          if (!active) return;
          const reason = errorText(error);
          if (documentHidden()) {
            setFeed({ kind: "unavailable", reason });
            return;
          }
          if (cameraFailureStopsRetry(reason)) {
            setFeed({ kind: "unavailable", reason });
            return;
          }
          if (retriesRef.current >= MAX_CAMERA_RECONNECTS) {
            setFeed({ kind: "unavailable", reason: CAMERA_GAVE_UP });
            return;
          }
          setFeed({ kind: "reconnecting" });
          clearReconnectTimer();
          reconnectTimerRef.current = setTimeout(() => {
            reconnectTimerRef.current = null;
            retriesRef.current += 1;
            if (active && !documentHidden()) setAttempt((n) => n + 1);
          }, cameraReconnectDelayMs(retriesRef.current));
        },
      });
    }

    function stop() {
      clearReconnectTimer();
      liveCloseRef.current?.();
      liveCloseRef.current = null;
      liveReadyRef.current = false;
    }

    function visibility() {
      if (documentHidden()) {
        stop();
        snapshotRef.current?.abort();
        setFeed({ kind: "paused" });
      } else if (!liveCloseRef.current && !snapshotRef.current) {
        setFeed({ kind: "connecting" });
        start();
      }
    }

    const shared: SharedCamera = {
      live: () => (liveCloseRef.current && liveReadyRef.current ? video : null),
      manualBusy: () => snapshotRef.current !== null,
      suspend: () => {
        sharedCaptureRef.current = true;
        liveReadyRef.current = false;
        stop();
        if (active) setFeed(documentHidden() ? { kind: "paused" } : { kind: "connecting" });
      },
      resume: () => {
        sharedCaptureRef.current = false;
        if (active) {
          setFeed(documentHidden() ? { kind: "paused" } : { kind: "connecting" });
          start();
        }
      },
    };
    sharedCaptureRef.current = suspendedCameras.has(printer);
    sharedCameras.set(printer, shared);

    start();
    document.addEventListener("visibilitychange", visibility);
    return () => {
      active = false;
      document.removeEventListener("visibilitychange", visibility);
      if (sharedCameras.get(printer) === shared) sharedCameras.delete(printer);
      stop();
    };
  }, [printer, enabled, attempt]);

  useEffect(() => {
    if (online === true && wasOnlineRef.current === false) {
      retriesRef.current = 0;
      setAttempt((n) => n + 1);
    }
    wasOnlineRef.current = online;
  }, [online]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      snapshotRef.current?.abort();
      if (copiedTimerRef.current) clearTimeout(copiedTimerRef.current);
    };
  }, []);

  useEffect(() => {
    if (!enabled) snapshotRef.current?.abort();
  }, [enabled]);

  function isCurrentSnapshot(version: number): boolean {
    return mountedRef.current && snapshotVersionRef.current === version;
  }

  function clearCopiedTimer() {
    if (copiedTimerRef.current) {
      clearTimeout(copiedTimerRef.current);
      copiedTimerRef.current = null;
    }
  }

  function reconnect() {
    retriesRef.current = 0;
    if (reconnectTimerRef.current) {
      clearTimeout(reconnectTimerRef.current);
      reconnectTimerRef.current = null;
    }
    setFeed({ kind: "connecting" });
    setAttempt((n) => n + 1);
  }

  async function takeSnapshot() {
    if (snapshotRef.current || !enabled) return;
    const controller = new AbortController();
    snapshotRef.current = controller;
    setCapturing(true);
    setSnapshotError(null);
    setActionError(null);
    const live = videoRef.current;
    const fromLive = Boolean(
      liveCloseRef.current &&
        liveReadyRef.current &&
        live &&
        live.readyState >= 2 &&
        live.videoWidth > 0 &&
        live.videoHeight > 0,
    );
    if (!fromLive) {
      // The live view has no picture yet, so a short capture session is allowed.
      liveCloseRef.current?.();
      liveCloseRef.current = null;
      liveReadyRef.current = false;
      setFeed({ kind: "connecting" });
    }
    try {
      const pending = suspendedCameras.has(printer) ? sharedCaptures.get(printer) : undefined;
      if (pending) await pending.catch(() => undefined);
      if (controller.signal.aborted) return;
      const captured = fromLive && live
        ? encodeFrame(live)
        : await captureCameraSnapshot(printer, controller.signal);
      if (controller.signal.aborted) return;
      const jpeg = captured.dataUrl.slice(JPEG_DATA_URL_PREFIX.length);
      await call("print_lab_camera_snapshot", { name: printer, jpeg });
      setPrintLabPrinter(printer);
      if (!controller.signal.aborted) {
        snapshotVersionRef.current += 1;
        clearCopiedTimer();
        setSavedFile(null);
        setSaving(false);
        setCopying(false);
        setCopied(false);
        setActionError(null);
        setSnapshot(captured);
      }
    } catch (error) {
      if (!controller.signal.aborted) setSnapshotError(errorText(error));
    } finally {
      snapshotRef.current = null;
      setCapturing(false);
      if (!fromLive) {
        setFeed(documentHidden() ? { kind: "paused" } : { kind: "connecting" });
        setAttempt((n) => n + 1);
      }
    }
  }

  async function saveSnapshot() {
    if (!snapshot || saving) return;
    const version = snapshotVersionRef.current;
    const jpeg = snapshot.dataUrl.startsWith(JPEG_DATA_URL_PREFIX)
      ? snapshot.dataUrl.slice(JPEG_DATA_URL_PREFIX.length)
      : snapshot.dataUrl;
    setSaving(true);
    setActionError(null);
    try {
      const saved = await call<SavedSnapshot>("print_lab_camera_save_snapshot", {
        name: printer,
        jpeg,
        clock: localClock(),
      });
      if (!isCurrentSnapshot(version)) return;
      setSavedFile(saved);
    } catch (error) {
      if (!isCurrentSnapshot(version)) return;
      setActionError(errorText(error));
    } finally {
      if (isCurrentSnapshot(version)) setSaving(false);
    }
  }

  async function showSavedFolder() {
    if (!savedFile) return;
    const version = snapshotVersionRef.current;
    setActionError(null);
    try {
      await call<void>("reveal_saved", { token: savedFile.token });
    } catch (error) {
      if (!isCurrentSnapshot(version)) return;
      setActionError(errorText(error));
    }
  }

  async function copySnapshot() {
    if (!snapshot || copying) return;
    const version = snapshotVersionRef.current;
    setCopying(true);
    setActionError(null);
    clearCopiedTimer();
    setCopied(false);
    try {
      const ok = await copyImage(snapshot.dataUrl);
      if (!isCurrentSnapshot(version)) return;
      if (ok) {
        setCopied(true);
        copiedTimerRef.current = setTimeout(() => {
          setCopied(false);
          copiedTimerRef.current = null;
        }, COPIED_RESET_MS);
      } else {
        setActionError("Couldn't copy the picture.");
      }
    } catch (error) {
      if (!isCurrentSnapshot(version)) return;
      setActionError(errorText(error));
    } finally {
      if (isCurrentSnapshot(version)) setCopying(false);
    }
  }

  const shown: FeedState = enabled ? feed : { kind: "unavailable", reason: "The printer is offline." };
  let status: string;
  switch (shown.kind) {
    case "connecting":
      status = capturing ? "Capturing snapshot…" : "Connecting to chamber camera…";
      break;
    case "live":
      status = "Live";
      break;
    case "paused":
      status = "Camera paused while the window is hidden";
      break;
    case "reconnecting":
      status = "Chamber camera reconnecting…";
      break;
    case "unavailable":
      status = shown.reason === CAMERA_GAVE_UP
        ? CAMERA_GAVE_UP
        : `Chamber camera unavailable. ${shown.reason}`;
      break;
    default: {
      const exhaustive: never = shown;
      return exhaustive;
    }
  }
  const live = shown.kind === "live";
  const fallback = thumbnail && brokenThumbnail !== thumbnail ? thumbnail : null;

  return (
    <section className="print-lab-camera" aria-label={`${printer} chamber camera`}>
      <div className="print-lab-camera-head">
        <h4>Chamber camera</h4>
        <span role="status">{status}</span>
      </div>
      <div className="print-lab-camera-view">
        <video
          ref={videoRef}
          className={live ? "print-lab-camera-video" : "print-lab-camera-video print-lab-camera-waiting"}
          aria-label={`${printer} live chamber camera`}
          autoPlay
          muted
          playsInline
        />
        {!live &&
          (fallback ? (
            <img
              className="print-lab-camera-fallback"
              src={fallback}
              alt={`${printer} print preview`}
              onError={() => setBrokenThumbnail(fallback)}
            />
          ) : (
            (shown.kind === "unavailable" || shown.kind === "reconnecting") && <p>No print preview available.</p>
          ))}
      </div>
      <div className="print-lab-camera-actions">
        <button
          type="button"
          onClick={() => void takeSnapshot()}
          disabled={!enabled || capturing || shown.kind === "paused"}
          aria-label={`Take snapshot from ${printer}`}
        >
          {capturing ? "Capturing…" : "Take snapshot"}
        </button>
        {enabled && (shown.kind === "unavailable" || shown.kind === "reconnecting") && (
          <button type="button" className="quiet" onClick={reconnect} aria-label={`Reconnect ${printer} camera`}>
            Reconnect camera
          </button>
        )}
      </div>
      {snapshotError && (
        <p className="print-lab-fault" role="alert">
          Couldn't take a snapshot: {snapshotError}
        </p>
      )}
      {snapshot && (
        <figure className="print-lab-camera-snapshot">
          <img src={snapshot.dataUrl} alt={`${printer} chamber camera snapshot`} />
          <figcaption>
            Snapshot {snapshot.width} × {snapshot.height}. Its details are included in Print Lab chat context.
          </figcaption>
          <div className="print-lab-camera-snapshot-actions">
            <button type="button" onClick={() => void saveSnapshot()} disabled={saving}>
              {saving ? "Saving…" : "Save"}
            </button>
            {savedFile && (
              <button type="button" className="quiet" onClick={() => void showSavedFolder()}>
                {savedFile.revealLabel || "Show in folder"}
              </button>
            )}
            <button type="button" className="quiet" onClick={() => void copySnapshot()} disabled={copying}>
              {copying ? "Copying…" : copied ? "Copied" : "Copy picture"}
            </button>
          </div>
          {savedFile && (
            <p className="print-lab-camera-saved-note" role="status" title={savedFile.path}>
              {savedFile.line}
            </p>
          )}
          {actionError && (
            <p className="print-lab-fault" role="alert">
              {actionError}
            </p>
          )}
        </figure>
      )}
    </section>
  );
}
