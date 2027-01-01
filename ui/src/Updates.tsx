import { errorText } from "./errorText";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  checkShellUpdate,
  getShellUpdatePhase,
  getUpdateStatus,
  goBackShellUpdate,
  installShellUpdate,
  onShellUpdateProgress,
  onUpdateAvailable,
  restartShellUpdate,
  setUpdateChannel,
  type ShellUpdatePhase,
  type UpdateChannel,
  type UpdateView,
} from "./api";
import { INSTALL_NOW, RESTART } from "./features/shell-update/phase";

export const CHANNEL_NOTE =
  "Beta gets every new build first. Stable gets only full releases.";
export const VERIFY_NOTE =
  "Updates come from GitHub and install only after their signature checks out.";
export const UP_TO_DATE = "You're up to date.";
export const GO_BACK = "Go back to previous version";
export const checkFailedNote = (why: string) =>
  `The last update check didn't work: ${why.replace(/\.$/, "")}.`;

/** Settings → About → Updates: the channel, Check now, Download, Restart. */
export function Updates() {
  const [view, setView] = useState<UpdateView | null>(null);
  const [loading, setLoading] = useState(true);
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState<"check" | "download" | "restart" | "goBack" | null>(null);
  const [phase, setPhase] = useState<ShellUpdatePhase>({ kind: "idle" });
  const loadSeq = useRef(0);

  const loadStatus = useCallback(() => {
    const seq = ++loadSeq.current;
    setLoading(true);
    setNote(null);
    getUpdateStatus().then(
      (next) => {
        if (seq !== loadSeq.current) return;
        setView(next);
        setLoading(false);
      },
      (err) => {
        if (seq !== loadSeq.current) return;
        setNote(errorText(err));
        setLoading(false);
      },
    );
  }, []);

  useEffect(() => {
    let live = true;
    const seq = ++loadSeq.current;
    getUpdateStatus().then(
      (next) => {
        if (seq !== loadSeq.current) return;
        setView(next);
        setLoading(false);
      },
      (err) => {
        if (seq !== loadSeq.current) return;
        setNote(errorText(err));
        setLoading(false);
      },
    );
    getShellUpdatePhase().then(
      (next) => {
        if (live) setPhase(next);
      },
      () => {},
    );
    const offAvailable = onUpdateAvailable((found) => {
      if (live) setView(found);
    });
    const offProgress = onShellUpdateProgress((next) => {
      if (live) setPhase(next);
    });
    return () => {
      live = false;
      loadSeq.current += 1;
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
      if (!found.available && !found.checkFailed) setNote(UP_TO_DATE);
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

  async function goBack() {
    setBusy("goBack");
    setNote(null);
    try {
      await goBackShellUpdate();
    } catch (err) {
      setNote(errorText(err));
      setBusy(null);
    }
  }

  if (!view) {
    return (
      <div className="updates" role="group" aria-label="Updates">
        <h3>Updates</h3>
        {loading ? (
          <p className="note" role="status">
            Checking updates…
          </p>
        ) : (
          <>
            <p className="note" role="status">
              {note ?? "Couldn't check update status."}
            </p>
            <button type="button" onClick={() => loadStatus()}>
              Try again
            </button>
          </>
        )}
      </div>
    );
  }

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
            <>
              {phase.kind === "ready" && phase.note && (
                <p className="note" role="status">
                  {phase.note}
                </p>
              )}
              <button type="button" onClick={() => void restart()} disabled={busy !== null}>
                {busy === "restart"
                  ? "Restarting…"
                  : phase.kind === "ready" && phase.note
                    ? INSTALL_NOW
                    : RESTART}
              </button>
            </>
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
          {view.previousVersion && (
            <div className="previous-version" role="group" aria-label="Previous version">
              <p className="note">Previous version: {view.previousVersion}</p>
              <button type="button" onClick={() => void goBack()} disabled={busy !== null}>
                {busy === "goBack" ? "Going back…" : GO_BACK}
              </button>
            </div>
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
