import { errorText } from "./errorText";
import { useEffect, useRef, useState } from "react";
import {
  cancelModelDownloads,
  changeFilesFolder,
  downloadModels,
  getModelLibrary,
  getPrivacy,
  onModelLibraryEvent,
  openDataFolder,
  openFilesFolder,
  setOfflineOnly,
  type LibraryStatus,
  type PrivacyPage,
} from "./api";
import { PRODUCT_NAME } from "./brand";
import {
  OFFLINE_CANCELLED_MESSAGE,
  OFFLINE_NO_LINEUP,
  OFFLINE_STILL_NOT_READY,
  OfflineOffer,
  statusErrorFor,
  type OfflineOfferPhase,
} from "./features/privacy/OfflineOffer";
import { Storage } from "./Storage";
import { Toggle } from "./Toggle";

export const OFFLINE_NOTE = `${PRODUCT_NAME} stays off the internet. Chat uses Local AI if it's set up; web search, cloud models and online connectors pause.`;
export const FILES_NOTE =
  "Chats you export, diagnostics bundles, screen recordings and PC reports go here, with any images brought over from before.";
export const DIAGNOSTICS_PRIVACY_NOTE =
  "A diagnostics bundle (Settings → Labs) hides keys, tokens, emails and your home folder name, holds chat text only for a chat you pick, is saved here and is never uploaded. Settings → Error reports never includes chat, prompts, or file contents.";
export const OFFLINE_NOT_READY =
  "Offline only is on, but no local model is ready, and nothing can be downloaded while it's on.";

/** Settings → Privacy & data: Offline only (the same offline.toml the cabin
 * reads), what left this computer this week, where your files go (shared
 * with the cabin), the data folder and whether memory is sealed (a status
 * line; the keyring decides it, so there is nothing to switch). It reads again whenever the window gets focus, so a flip
 * in the cabin shows here. `readOnly` is the web app's view. */
export function Privacy({
  readOnly = false,
  onOpenLocalAi,
}: {
  readOnly?: boolean;
  onOpenLocalAi?: () => void;
}) {
  const [page, setPage] = useState<PrivacyPage | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [offer, setOffer] = useState<OfflineOfferPhase>({ kind: "idle" });
  const runIdRef = useRef(0);
  const unlistenRef = useRef<(() => void) | null>(null);
  const cancelRequestedRef = useRef(false);
  const noteRef = useRef<HTMLParagraphElement>(null);
  const focusNotePendingRef = useRef(false);

  useEffect(() => {
    const load = () =>
      getPrivacy().then(
        (next) => {
          setPage(next);
          setOffer((cur) => (cur.kind === "asking" && next.offlineOnly ? { kind: "idle" } : cur));
        },
        (err) => setNote(errorText(err)),
      );
    void load();
    window.addEventListener("focus", load);
    return () => window.removeEventListener("focus", load);
  }, []);

  useEffect(() => {
    return () => {
      runIdRef.current += 1;
      unlistenRef.current?.();
      unlistenRef.current = null;
    };
  }, []);

  useEffect(() => {
    if (note && focusNotePendingRef.current) {
      focusNotePendingRef.current = false;
      noteRef.current?.focus();
    }
  }, [note]);

  if (!page) return <p className="note">{note ?? "Loading…"}</p>;

  function stopListening() {
    const fn = unlistenRef.current;
    unlistenRef.current = null;
    fn?.();
  }

  async function applyOffline(on: boolean, moveFocus = false) {
    try {
      const next = await setOfflineOnly(on);
      setPage(next);
      setOffer({ kind: "idle" });
      if (moveFocus) focusNotePendingRef.current = true;
      setNote(on ? (next.localReady ? "Offline only is on." : OFFLINE_NOT_READY) : "Offline only is off.");
    } catch (err) {
      if (moveFocus) focusNotePendingRef.current = true;
      setNote(errorText(err));
    }
  }

  async function finalizeAfterDownload(runId: number, noLineup: boolean) {
    try {
      const fresh = await getPrivacy();
      if (runId !== runIdRef.current) return;
      setPage(fresh);
      if (fresh.localReady) {
        const next = await setOfflineOnly(true);
        if (runId !== runIdRef.current) return;
        setPage(next);
        setOffer({ kind: "idle" });
        focusNotePendingRef.current = true;
        setNote(next.localReady ? "Offline only is on." : OFFLINE_NOT_READY);
      } else {
        setOffer({
          kind: "notReady",
          reason: noLineup ? OFFLINE_NO_LINEUP : OFFLINE_STILL_NOT_READY,
        });
      }
    } catch (err) {
      if (runId !== runIdRef.current) return;
      setOffer({ kind: "error", message: errorText(err) });
    }
  }

  // With no local model ready, turning Offline only on asks inline before
  // changing offline.toml so the user isn't stranded without a model.
  async function offline(on: boolean) {
    if (!on) {
      stopListening();
      runIdRef.current += 1;
      await applyOffline(false);
      return;
    }
    if (page?.localReady) {
      await applyOffline(true);
      return;
    }
    setNote(null);
    setOffer({ kind: "asking" });
  }

  function declineOffer() {
    void applyOffline(true, true);
  }

  async function acceptOffer() {
    const runId = ++runIdRef.current;
    stopListening();
    cancelRequestedRef.current = false;
    setNote(null);
    setOffer({ kind: "checking" });
    try {
      const lib = await getModelLibrary();
      if (runId !== runIdRef.current) return;
      const blocked = lib.lineup?.blocked || (!lib.lineup ? lib.everything?.blocked : null);
      if (blocked) {
        setOffer({ kind: "error", message: blocked });
        return;
      }
      const ids = lib.lineup?.ids ?? [];
      if (ids.length === 0) {
        await finalizeAfterDownload(runId, !lib.lineup);
        return;
      }

      setOffer({
        kind: "downloading",
        pct: lib.status.job?.pct ?? 0,
        line: lib.status.job?.line ?? "Downloading recommended local model…",
        queued: lib.status.queued,
        canceling: false,
      });

      let settled = false;
      let invokeDone = false;
      let bufferedEnd: LibraryStatus | null = null;

      const settleFromStatus = (status: LibraryStatus) => {
        if (settled || runId !== runIdRef.current) return;
        settled = true;
        stopListening();
        if (cancelRequestedRef.current) {
          setOffer({ kind: "error", message: status.message || OFFLINE_CANCELLED_MESSAGE });
          return;
        }
        const failed = statusErrorFor(ids, status);
        if (failed) {
          setOffer({ kind: "error", message: failed });
          return;
        }
        void finalizeAfterDownload(runId, false);
      };

      const onStatus = (status: LibraryStatus) => {
        if (settled || runId !== runIdRef.current) return;
        if (status.running) {
          setOffer((cur) =>
            cur.kind === "downloading"
              ? {
                  ...cur,
                  pct: status.job?.pct ?? cur.pct,
                  line: status.job?.line ?? cur.line,
                  queued: status.queued,
                }
              : cur,
          );
          return;
        }
        if (!status.job) {
          if (!invokeDone) {
            bufferedEnd = status;
            return;
          }
          settleFromStatus(status);
          return;
        }
        if (statusErrorFor(ids, status)) {
          settleFromStatus(status);
        }
      };

      const unlisten = await onModelLibraryEvent(onStatus);
      if (runId !== runIdRef.current) {
        unlisten();
        return;
      }
      unlistenRef.current = unlisten;

      const started = await downloadModels(ids);
      invokeDone = true;
      if (runId !== runIdRef.current) {
        stopListening();
        return;
      }
      if (bufferedEnd) {
        settleFromStatus(bufferedEnd);
        return;
      }
      if (started.status.running || started.status.job) {
        setOffer((cur) =>
          cur.kind === "downloading"
            ? {
                ...cur,
                pct: started.status.job?.pct ?? cur.pct,
                line: started.status.job?.line ?? cur.line,
                queued: started.status.queued,
              }
            : cur,
        );
      } else {
        settleFromStatus(started.status);
      }
    } catch (err) {
      stopListening();
      if (runId !== runIdRef.current) return;
      setOffer({ kind: "error", message: errorText(err) });
    }
  }

  async function cancelOfferDownload() {
    cancelRequestedRef.current = true;
    setOffer((cur) => (cur.kind === "downloading" ? { ...cur, canceling: true } : cur));
    const activeRun = runIdRef.current;
    try {
      await cancelModelDownloads();
    } catch (err) {
      stopListening();
      if (runIdRef.current === activeRun) {
        runIdRef.current += 1;
        setOffer({ kind: "error", message: errorText(err) });
      }
      return;
    }
    if (runIdRef.current === activeRun) {
      stopListening();
      runIdRef.current += 1;
      setOffer((cur) =>
        cur.kind === "downloading" ? { kind: "error", message: OFFLINE_CANCELLED_MESSAGE } : cur,
      );
    }
  }

  async function openFolder(open: () => Promise<void> = openDataFolder) {
    try {
      await open();
    } catch (err) {
      setNote(errorText(err));
    }
  }

  async function changeFiles() {
    const before = page?.filesFolder;
    try {
      const next = await changeFilesFolder();
      setPage(next);
      if (next.filesFolder !== before) setNote("Your files go to the new folder from now on.");
    } catch (err) {
      setNote(errorText(err));
    }
  }

  const week = (
    <>
      <h2>Off-device this week</h2>
      <p>{page.sent}</p>
      {page.hosts.length > 0 && (
        <ul className="privacy-hosts" aria-label="Hosts this week">
          {page.hosts.map((h) => (
            <li key={h.host}>
              <code>{h.host}</code> · {h.calls === 1 ? "1 call" : `${h.calls} calls`}
            </li>
          ))}
        </ul>
      )}
    </>
  );

  if (readOnly) {
    return (
      <div className="privacy" aria-label="Privacy & data">
        <dl>
          <dt>Offline only</dt>
          <dd>{page.offlineOnly ? "On" : "Off"}</dd>
          <dt>Encrypted memory</dt>
          <dd>{page.encryptedNote}</dd>
        </dl>
        {week}
      </div>
    );
  }

  return (
    <div className="privacy" role="group" aria-label="Privacy & data">
      <div className="settings-cards">
        <div className="settings-group">
          <h2>Online access</h2>
          <Toggle
            checked={page.offlineOnly}
            disabled={offer.kind === "checking" || offer.kind === "downloading"}
            onChange={(on) => void offline(on)}
          >
            Offline only
          </Toggle>
          <OfflineOffer
            phase={offer}
            onAccept={() => void acceptOffer()}
            onDecline={() => void declineOffer()}
            onCancelDownload={() => void cancelOfferDownload()}
            onOpenLocalAi={onOpenLocalAi}
          />
          <p className="note">{OFFLINE_NOTE}</p>
          <p className="note">Encrypted memory: {page.encryptedNote}</p>
        </div>
        <div className="settings-group">
          <h2>Your files</h2>
          <p className="note">
            <code>{page.filesFolder}</code>
          </p>
          <p className="note">{FILES_NOTE}</p>
          <p className="note">{DIAGNOSTICS_PRIVACY_NOTE}</p>
          {page.canOpenFolder && (
            <div className="card-buttons">
              <button type="button" className="quiet" onClick={() => void openFolder(openFilesFolder)}>
                Open
              </button>
              <button type="button" className="quiet" onClick={() => void changeFiles()}>
                Change…
              </button>
            </div>
          )}
        </div>
        {page.canOpenFolder && <Storage key={page.filesFolder} />}
        <div className="settings-group">
          <h2>Your data</h2>
          <p className="note">
            Your data lives in <code>{page.dataFolder}</code>.
          </p>
          {page.canOpenFolder && (
            <button type="button" className="quiet" onClick={() => void openFolder()}>
              Open data folder
            </button>
          )}
        </div>
        <div className="settings-group">{week}</div>
      </div>
      {note && (
        <p ref={noteRef} tabIndex={-1} className="note offline-offer-line" role="status">
          {note}
          {note === OFFLINE_NOT_READY && onOpenLocalAi && (
            <>
              {" "}
              <button type="button" className="link offline-offer-link" onClick={onOpenLocalAi}>
                Set up Local AI
              </button>
            </>
          )}
        </p>
      )}
    </div>
  );
}
