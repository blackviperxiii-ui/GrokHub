// Always-on wake word listening privacy indicator in the desktop top bar.
// Shows whenever the local wake-word mic gate is active (armed or in-turn),
// and offers a one-click Off switch so mic access stays transparent.
import { useEffect, useRef, useState } from "react";
import { Mic, MicOff } from "lucide-react";
import { getWakeWord, wakeWordAct, type WakeWordPage } from "./api";

export const WAKE_POLL_MS = 1500;
export const WAKE_UPDATED_EVENT = "nyx:wake-updated";
export const WAKE_PRIVACY_TITLE =
  "Always-on wake listening stays on this computer. Zero audio leaves this PC prior to wake.";

export function wakeIndicatorLabel(page: WakeWordPage): string {
  if (page.phase === "in_turn") return "Mic: in turn (local)";
  if (page.voiceBusy) return "Mic: paused (voice)";
  if (page.gameMuted) return "Mic: paused (game)";
  if (page.listeningActive) return "Mic listening locally";
  return "Mic armed (local)";
}

export function MicPrivacyIndicator({
  onOpenSettings,
  poll = getWakeWord,
  disarm = () => wakeWordAct({ kind: "disarm" }),
  everyMs = WAKE_POLL_MS,
}: {
  onOpenSettings?: () => void;
  poll?: () => Promise<WakeWordPage>;
  disarm?: () => Promise<WakeWordPage>;
  everyMs?: number;
}) {
  const [page, setPage] = useState<WakeWordPage | null>(null);
  const [stopping, setStopping] = useState(false);
  const seqRef = useRef(0);

  useEffect(() => {
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = async () => {
      const seq = seqRef.current;
      try {
        const next = await poll();
        if (!live || seq !== seqRef.current) return;
        setPage(next);
        if (next.phase === "off") setStopping(false);
      } catch {
        // Shell closing or command absent in non-desktop builds.
      }
      if (live) {
        clearTimeout(timer);
        timer = setTimeout(tick, everyMs);
      }
    };
    const refreshNow = (event: Event) => {
      const detail = (event as CustomEvent<WakeWordPage | undefined>).detail;
      if (detail) {
        seqRef.current += 1;
        setPage(detail);
        if (detail.phase === "off") setStopping(false);
        return;
      }
      void tick();
    };
    window.addEventListener(WAKE_UPDATED_EVENT, refreshNow);
    void tick();
    return () => {
      live = false;
      clearTimeout(timer);
      window.removeEventListener(WAKE_UPDATED_EVENT, refreshNow);
    };
  }, [poll, everyMs]);

  if (!page || !page.available || !page.micConsent || !page.enabled || page.phase === "off") {
    return null;
  }

  const label = wakeIndicatorLabel(page);
  const paused = page.voiceBusy || page.gameMuted || !page.listeningActive;

  return (
    <div
      className="mic-privacy-indicator"
      role="status"
      aria-live="polite"
      data-phase={page.phase}
      data-listening={page.listeningActive ? "true" : "false"}
    >
      <button
        type="button"
        className="mic-privacy-badge"
        title={WAKE_PRIVACY_TITLE}
        aria-label={`${label}. Open wake word settings`}
        onClick={onOpenSettings}
      >
        <span
          className={
            paused ? "mic-privacy-dot is-paused" : "mic-privacy-dot is-live"
          }
          aria-hidden="true"
        />
        {paused ? <MicOff size={13} aria-hidden="true" /> : <Mic size={13} aria-hidden="true" />}
        <span>{label}</span>
      </button>
      <button
        type="button"
        className="mic-privacy-stop"
        title="Pause always-on mic listening"
        disabled={stopping}
        onClick={() => {
          seqRef.current += 1;
          setStopping(true);
          void disarm()
            .then((next) => {
              seqRef.current += 1;
              setPage(next);
              setStopping(false);
              window.dispatchEvent(
                new CustomEvent<WakeWordPage>(WAKE_UPDATED_EVENT, { detail: next }),
              );
            })
            .catch(() => setStopping(false));
        }}
      >
        {stopping ? "Stopping…" : "Off"}
      </button>
    </div>
  );
}
