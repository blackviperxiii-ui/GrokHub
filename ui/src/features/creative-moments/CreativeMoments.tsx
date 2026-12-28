import { useId } from "react";
import { PRODUCT_NAME } from "../../brand";
import { Toggle } from "../../Toggle";
import { useCreativeMoments } from "./api";
import "./creative-moments.css";

/** The one-time question. Yes or No saves the choice and clears it for good;
 * Settings → Behavior changes it later. */
export function CreativeMomentsPrompt({ suppressed = false }: { suppressed?: boolean }) {
  const { view, busy, error, act } = useCreativeMoments();
  if (!view || view.answered || suppressed) return null;
  return (
    <aside className="creative-prompt" aria-label="Creative Moments" aria-live="polite">
      <p>
        Want {PRODUCT_NAME} to surprise you with a picture now and then, inspired by your chats, games and interests?
      </p>
      <p className="note">Change it any time with Creative Moments in Settings, under Behavior.</p>
      {error && (
        <p className="note warn" role="alert">
          {error}
        </p>
      )}
      <div className="creative-prompt-actions">
        <button type="button" disabled={busy} onClick={() => void act("enable")}>
          Yes
        </button>
        <button type="button" disabled={busy} onClick={() => void act("mute")}>
          No
        </button>
      </div>
    </aside>
  );
}

export function CreativeMomentsSetting() {
  const id = useId();
  const { view, busy, error, act } = useCreativeMoments();
  if (!view) return null;
  return (
    <>
      <Toggle
        checked={view.enabled}
        disabled={busy}
        describedBy={`${id}-note`}
        onChange={(on) => void act(on ? "enable" : "mute")}
      >
        Creative Moments
      </Toggle>
      <p className="note" id={`${id}-note`}>
        Surprise pictures in Chat, inspired by your chats, games and interests. Made while your computer is idle and
        plugged in.
      </p>
      {view.enabled && (
        <>
          <Toggle
            checked={view.cloud}
            disabled={busy}
            describedBy={`${id}-cloud`}
            onChange={(on) => void act(on ? "cloud_on" : "cloud_off")}
          >
            Use cloud pictures
          </Toggle>
          <p className="note" id={`${id}-cloud`}>
            When this computer can&apos;t make one. Each costs about ${(view.cloudImageCents / 100).toFixed(2)}. Off
            keeps pictures local.
          </p>
        </>
      )}
      {error && (
        <p className="note warn" role="alert">
          {error}
        </p>
      )}
    </>
  );
}
