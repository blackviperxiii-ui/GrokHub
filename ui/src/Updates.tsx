import { errorText } from "./errorText";
import { useEffect, useState } from "react";
import {
  checkShellUpdate,
  getShellUpdatePhase,
  getUpdateStatus,
  installShellUpdate,
  onShellUpdateProgress,
  onUpdateAvailable,
  restartShellUpdate,
  setUpdateChannel,
  type ShellUpdatePhase,
  type UpdateChannel,
  type UpdateView,
} from "./api";
import { RESTART } from "./features/shell-update/phase";

export const CHANNEL_NOTE =
  "Beta gets every new build first. Stable gets only full releases.";
export const VERIFY_NOTE =
  "Updates come from GitHub and install only after their signature checks out.";
export const UP_TO_DATE = "You're up to date.";
export const checkFailedNote = (why: string) =>
  `The last update check didn't work: ${why.replace(/\.$/, "")}.`;

/** Settings → About → Updates: the channel, Check now, Download, Restart. */
export function Updates() {
  const [view, setView] = useState<UpdateView | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState<"check" | "download" | "restart" | null>(null);
  const [phase, setPhase] = useState<ShellUpdatePhase>({ kind: "idle" });

  useEffect(() => {
    getUpdateStatus().then(setView, (err) => setNote(errorText(err)));
    getShellUpdatePhase().then(setPhase, () => {});
    const offAvailable = onUpdateAvailable((found) => setView(found));
    const offProgress = onShellUpdateProgress(setPhase);
    return () => {
      void offAvailable.then((stop) => stop());
      void offProgress.then((stop) => stop());
    };
  }, []);

  async function pick(channel: UpdateChannel) {
    setNote(null);
    try {
      setView(await setUpdateChannel(channel));
    } catch (err) {
      setNote(errorText(err));
    }
  }

  async function check() {
    setBusy("check");
    setNote(null);
    try {
      const found = await checkShellUpdate();
      setView(found);
      if (!found.available) setNote(UP_TO_DATE);
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(null);
    }
  }

  async function download() {
    setBusy("download");
    setNote(null);
    try {
      await installShellUpdate();
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(null);
    }
  }

  async function restart() {
    setBusy("restart");
    setNote(null);
    try {
      await restartShellUpdate();
    } catch (err) {
      setNote(errorText(err));
      setBusy(null);
    }
  }

  if (!view) return note ? <p className="note">{note}</p> : null;

  const ready = phase.kind === "ready";
  const downloading = phase.kind === "downloading" || busy === "download";
  const failed = phase.kind === "failed";

  return (
    <div className="updates" role="group" aria-label="Updates">
      <h3>Updates</h3>
      <fieldset className="channel">
        <legend>Channel</legend>
        {(["stable", "beta"] as const).map((channel) => (
          <label key={channel}>
            <input
              type="radio"
              name="update-channel"
              checked={view.channel === channel}
              onChange={() => void pick(channel)}
            />
            {channel === "stable" ? "Stable" : "Beta"}
          </label>
        ))}
      </fieldset>
      <p className="note">{CHANNEL_NOTE}</p>
      {view.rolledBack && (
        <p className="note" role="status">
          {view.rolledBack}
        </p>
      )}
      {view.updatable ? (
        <>
          <p className="note">{VERIFY_NOTE}</p>
          {view.checkFailed && !view.available && (
            <p className="note" role="status">
              {checkFailedNote(view.checkFailed)}
            </p>
          )}
          {ready ? (
            <button type="button" onClick={() => void restart()} disabled={busy !== null}>
              {busy === "restart" ? "Restarting…" : RESTART}
            </button>
          ) : view.available ? (
            <button type="button" onClick={() => void download()} disabled={busy !== null || downloading}>
              {downloading
                ? "Downloading…"
                : failed
                  ? `Retry download ${view.available}`
                  : `Download ${view.available}`}
            </button>
          ) : (
            <button type="button" onClick={() => void check()} disabled={busy !== null}>
              {busy === "check" ? "Checking…" : "Check now"}
            </button>
          )}
        </>
      ) : (
        view.note && <p className="note">{view.note}</p>
      )}
      {phase.kind === "failed" && (
        <p className="note" role="status">
          {phase.note}
        </p>
      )}
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
    </div>
  );
}
