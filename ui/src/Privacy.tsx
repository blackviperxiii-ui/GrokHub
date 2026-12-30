import { errorText } from "./errorText";
import { useEffect, useState } from "react";
import {
  changeFilesFolder,
  getPrivacy,
  openDataFolder,
  openFilesFolder,
  setOfflineOnly,
  type PrivacyPage,
} from "./api";
import { PRODUCT_NAME } from "./brand";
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
export function Privacy({ readOnly = false }: { readOnly?: boolean }) {
  const [page, setPage] = useState<PrivacyPage | null>(null);
  const [note, setNote] = useState<string | null>(null);

  useEffect(() => {
    const load = () => getPrivacy().then(setPage, (err) => setNote(errorText(err)));
    void load();
    window.addEventListener("focus", load);
    return () => window.removeEventListener("focus", load);
  }, []);

  if (!page) return <p className="note">{note ?? "Loading…"}</p>;

  // Offline only turns on at once; with no local model ready it says so
  // instead of asking first.
  async function offline(on: boolean) {
    try {
      const next = await setOfflineOnly(on);
      setPage(next);
      setNote(on ? (next.localReady ? "Offline only is on." : OFFLINE_NOT_READY) : "Offline only is off.");
    } catch (err) {
      setNote(errorText(err));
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
          <Toggle checked={page.offlineOnly} onChange={(on) => void offline(on)}>
            Offline only
          </Toggle>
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
        <p className="note" role="status">
          {note}
        </p>
      )}
    </div>
  );
}
