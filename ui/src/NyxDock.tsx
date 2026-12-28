import { memo, useRef, useState } from "react";
import { COMPANION_NAME } from "./brand";
import { desktopNyxDock, desktopNyxSetOutfit, desktopNyxUndock, type DesktopNyxState } from "./desktopNyxApi";
import { errorText } from "./errorText";
import { NyxCard } from "./NyxCard";
import { MOOD_LABEL, type Mood } from "./nyx";
import { inShell } from "./transport";
import { useDesktopNyx } from "./useDesktopNyx";
import { useMinWidth } from "./features/rail/useMinWidth";
import { useRailSlot } from "./features/rail/RailContext";

/** Narrower windows keep the whole width for the chat. Keep in step with the
 * `.chat-side` rule in styles.css. */
export const DOCK_MIN_WIDTH = 900;

/** From this width the column also holds Chat's side cards (ChatSide.tsx).
 * Keep in step with the wider `.chat-side` rule in styles.css. */
export const SIDE_MIN_WIDTH = 1280;

/** True while the window is at least DOCK_MIN_WIDTH wide. */
export function useWide(): boolean {
  return useMinWidth(DOCK_MIN_WIDTH);
}

/** Labs → Desktop companion's controls: Put her on the desktop / Bring her
 * back and the wardrobe. Nothing while that Lab is off or off the shell.
 * `framed` gives them their own card, for a column without the dock; it
 * reads again each time `active` turns true, so a Lab turned on while it was
 * hidden shows on the way back. */
export function NyxDeskControls({ framed = false, active = true }: { framed?: boolean; active?: boolean }) {
  // Off the shell it stays null. Every change, from here, the desk or the
  // tray, arrives as an event.
  const [desk, setDesk] = useDesktopNyx(inShell() && active);
  // One call at a time: the ref stops a second click before the re-render
  // that disables the controls.
  const inFlight = useRef(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const run = (call: () => Promise<DesktopNyxState>) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setBusy(true);
    void call()
      .then(
        (next) => {
          setDesk(next);
          setError(null);
        },
        (err: unknown) => setError(errorText(err)),
      )
      .finally(() => {
        inFlight.current = false;
        setBusy(false);
      });
  };

  if (desk?.enabled !== true) return null;
  const controls = (
    <div className="nyx-dock-desktop">
      {desk.undocked ? (
        <button type="button" className="ghost" disabled={busy} onClick={() => run(desktopNyxDock)}>
          Bring her back
        </button>
      ) : (
        <button type="button" className="ghost" disabled={busy} onClick={() => run(desktopNyxUndock)}>
          Put her on the desktop
        </button>
      )}
      <label className="nyx-dock-outfit">
        Outfit
        <select
          value={desk.outfit ?? ""}
          disabled={busy}
          onChange={(e) => {
            const id = e.target.value;
            run(() => desktopNyxSetOutfit(id === "" ? null : id));
          }}
        >
          <option value="">Pick for me</option>
          {desk.outfits.map((o) => (
            <option key={o.id} value={o.id}>
              {o.label}
            </option>
          ))}
        </select>
      </label>
      {error ? (
        <p className="note status--error" role="status">
          {error}
        </p>
      ) : null}
    </div>
  );
  if (!framed) return controls;
  return (
    <section className="card side-glance" aria-label={COMPANION_NAME}>
      <div className="side-head">
        <h3>{COMPANION_NAME}</h3>
      </div>
      {controls}
    </section>
  );
}

/** Nyx docked at the chat's right, in the pose for what the chat is doing.
 * A new pose fades in (instantly with reduced motion), with the desktop
 * companion's controls under her. */
export const NyxDock = memo(function NyxDock({
  url,
  path,
  mood,
}: {
  url: string;
  path?: string;
  mood: Mood;
}) {
  const wide = useWide();
  const slot = useRailSlot({
    id: "nyx",
    priority: 1,
    displayPriority: -3,
    value: "core",
    hasContent: wide,
    minHeight: 280,
    maxHeight: 340,
    compactHeight: 280,
    narrowMinHeight: 175,
  });
  if (!wide || !slot.visible) return null;
  const doing = MOOD_LABEL[mood] ?? MOOD_LABEL["hanging-out"];

  return (
    <aside className="card nyx-dock rail-slot" aria-label={COMPANION_NAME} {...slot.slotProps}>
      <NyxCard key={url} url={url} path={path} alt={`${COMPANION_NAME}: ${doing}`} draggable={false} />
      <p className="note">{doing}</p>
      <NyxDeskControls />
    </aside>
  );
});
