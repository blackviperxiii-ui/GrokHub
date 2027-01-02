import { pickFolder } from "./api";
import { errorText } from "./errorText";
import { checkFolderPath } from "./folderPath";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import {
  addPcPrinter,
  findPcPrinters,
  getHomeAssistant,
  getPcFiles,
  pcNetCsv,
  pcResumeRows,
  pcSpeedTest,
  pcTidyReview,
  pcTidyTrash,
  removePcPrinter,
  setHomeAssistant,
  setHomeAssistantToken,
  setPcFilesSwitch,
  setPcFolders,
  setPcModelsFolder,
  setPcPrinterOn,
  testHomeAssistant,
  type DiscoveredPrinter,
  type FilesHelpers,
  type FilesKey,
  type FolderKey,
  type HomeAssistant,
  type PrinterRow,
  type ResumeRow,
  type TidyRow,
} from "./pcFilesApi";
import { AddDevice } from "./features/home-matter/AddDevice";
import { HubMode } from "./features/hub-mode/HubMode";
import { Toggle } from "./Toggle";

type PcSection = "tidy" | "models" | "backup" | "resume" | "net" | "printers" | "hub" | "matter";
type SectionUndo =
  | { kind: "printer"; printer: PrinterRow }
  | { kind: "folders"; key: FolderKey; section: "backup" | "resume"; path: string; previous: string[] };

function SectionStatus({
  text,
  undoAction,
}: {
  text?: string | null;
  undoAction?: ReactNode;
}) {
  if (!text && !undoAction) return null;
  return (
    <p className="note" role="status">
      {text}
      {text && undoAction ? " " : null}
      {undoAction}
    </p>
  );
}

export const TIDY_NOTE =
  "Once a week, looks at the file names, sizes and ages directly in Downloads and suggests what could go: installers for apps you already have, big old disk images and archives, archives already unpacked, exact duplicates. Nothing moves until you pick files and approve the list, and then they go to the Trash. Off by default.";
export const MODEL_NOTE =
  "When an .stl, .3mf, .obj, .step or .stp file lands in Downloads, post a card with its size and the next steps. Only names with those extensions are looked at. Off by default.";
export const BACKUP_NOTE =
  "A gentle reminder, at most once a day, when commits aren't pushed, an important folder hasn't been backed up, or a backup tool hasn't run lately. Reads git metadata and file times only. Off by default.";
export const RESUME_NOTE =
  "Repo status for your code folders: reads git metadata (branch, changed files, ahead and behind) when no project-chat session resume is available. Never diffs or file contents. Off by default.";
export const NET_NOTE =
  "About once a minute, checks that the internet answers (a quick connection to two public DNS servers) and logs drops and slow minutes on this computer. Export the log for your internet provider any time. Off by default.";
export const PRINT_NOTE =
  "Check 3D printers on your home network for status only, and get a card when a print finishes, fails, pauses or runs out of filament. Addresses stay on this PC. Off by default.";
export const CAMERA_NOTE =
  "When a printer shares a webcam and an alert fires, attach one snapshot. Off by default.";
export const HOME_ASSISTANT_NOTE =
  "Let chat list, read, and control devices on your Home Assistant. Needs your address and a long-lived access token from your Home Assistant profile. The token stays in this computer's keychain. Off by default; turning it on is your consent.";

/** Settings → Your PC → PC helpers, part two: files, system and printers. */
export function PcFiles() {
  const [page, setPage] = useState<FilesHelpers | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [home, setHome] = useState<HomeAssistant | null>(null);
  const [homeLoadError, setHomeLoadError] = useState<string | null>(null);
  const [notes, setNotes] = useState<Partial<Record<PcSection, string>>>({});
  const [undo, setUndo] = useState<SectionUndo | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [discovering, setDiscovering] = useState(false);
  const [foundPrinters, setFoundPrinters] = useState<DiscoveredPrinter[] | null>(null);
  const [locked, setLocked] = useState<{ endpoint: string; error: string } | null>(null);

  const setSectionNote = useCallback((section: PcSection, text: string | null) => {
    setNotes((prev) => {
      const next = { ...prev };
      if (text) next[section] = text;
      else delete next[section];
      return next;
    });
  }, []);

  const onTidyNote = useCallback((msg: string | null) => setSectionNote("tidy", msg), [setSectionNote]);
  const onResumeNote = useCallback((msg: string | null) => setSectionNote("resume", msg), [setSectionNote]);
  const onNetNote = useCallback((msg: string | null) => setSectionNote("net", msg), [setSectionNote]);
  const onHubNote = useCallback((msg: string) => setSectionNote("hub", msg), [setSectionNote]);
  const onMatterNote = useCallback((msg: string) => setSectionNote("matter", msg), [setSectionNote]);
  const onNetSaved = useCallback(
    () => void getPcFiles().then(setPage, (err) => setSectionNote("net", errorText(err))),
    [setSectionNote],
  );

  const fetchPage = useCallback(() => {
    getPcFiles().then(
      (next) => {
        setPage(next);
        setLoadError(null);
      },
      (err) => setLoadError(errorText(err)),
    );
  }, []);

  const fetchHome = useCallback(() => {
    getHomeAssistant().then(
      (next) => {
        setHome(next);
        setHomeLoadError(null);
      },
      (err) => {
        setHome(null);
        setHomeLoadError(errorText(err));
      },
    );
  }, []);

  useEffect(() => {
    fetchPage();
    fetchHome();
  }, [fetchPage, fetchHome]);

  function retryPage() {
    fetchPage();
  }

  function retryHome() {
    fetchHome();
  }

  const save = useCallback(
    async (
      section: PcSection,
      work: () => Promise<FilesHelpers>,
      onError?: (msg: string) => void,
      undoAfter?: SectionUndo,
    ): Promise<boolean> => {
      if (busyRef.current) return false;
      busyRef.current = true;
      setBusy(true);
      setUndo(null);
      try {
        setPage(await work());
        setSectionNote(
          section,
          undoAfter
            ? undoAfter.kind === "printer"
              ? `Removed ${undoAfter.printer.name}.`
              : `Removed ${undoAfter.path}.`
            : "Saved.",
        );
        if (undoAfter) setUndo(undoAfter);
        return true;
      } catch (err) {
        const msg = errorText(err);
        if (onError) onError(msg);
        else setSectionNote(section, msg);
        return false;
      } finally {
        busyRef.current = false;
        setBusy(false);
      }
    },
    [setSectionNote],
  );

  // A printer that wants an API key moves to the add row, which asks for it.
  const askForKey = (endpoint: string) => (msg: string) => {
    if (wantsKey(msg)) setLocked({ endpoint, error: msg });
    else setSectionNote("printers", msg);
  };

  async function undoRemove() {
    if (!undo || busyRef.current) return;
    if (undo.kind === "printer") {
      const target = undo.printer;
      await save("printers", async () => {
        const next = await addPcPrinter(target.key);
        if (!target.enabled) {
          return setPcPrinterOn(target.key, false);
        }
        return next;
      }, askForKey(target.key));
      return;
    }
    const { section, key, previous } = undo;
    await save(section, () => setPcFolders(key, previous));
  }

  async function scanPrinters() {
    if (discovering || busyRef.current) return;
    setDiscovering(true);
    setSectionNote("printers", null);
    try {
      const list = await findPcPrinters();
      setFoundPrinters(list);
      if (list.length === 0) {
        setSectionNote("printers", "No printers found on your network. You can type an address below.");
      }
    } catch (err) {
      setSectionNote("printers", errorText(err));
    } finally {
      setDiscovering(false);
    }
  }

  if (!page) {
    if (loadError) {
      return (
        <div className="behavior pc-files">
          <p className="note status--error" role="status">
            {loadError}
          </p>
          <button type="button" className="quiet" onClick={retryPage}>
            Try again
          </button>
        </div>
      );
    }
    return <p className="note">Loading…</p>;
  }

  const flip = (section: PcSection, key: FilesKey) => (on: boolean) =>
    void save(section, () => setPcFilesSwitch(key, on));

  return (
    <div className="pc-files settings-cards" role="group" aria-label="Files, system and printers">
      <section className="pc-files-section" aria-label="Downloads cleanup">
        <Toggle checked={page.downloadsTidy} disabled={busy} onChange={flip("tidy", "downloadsTidy")}>
          Suggest a Downloads cleanup
        </Toggle>
        <p className="note">{TIDY_NOTE}</p>
        {page.downloadsTidy && <TidyReview onNote={onTidyNote} />}
        <SectionStatus text={notes.tidy} />
      </section>

      <section className="pc-files-section" aria-label="New 3D models">
        <Toggle checked={page.modelDrop} disabled={busy} onChange={flip("models", "modelDrop")}>
          Offer next steps for new 3D models
        </Toggle>
        <p className="note">{MODEL_NOTE}</p>
        {page.modelDrop && (
          <AddRow
            label="Models folder"
            placeholder="Default: Models in your home folder"
            initial={page.modelsFolder}
            action="Save folder"
            browseTitle="Choose a models folder"
            disabled={busy}
            validate={(raw) => checkFolderPath(raw, { allowEmpty: true })}
            onAdd={(folder, onError) => save("models", () => setPcModelsFolder(folder), onError)}
          />
        )}
        <SectionStatus text={notes.models} />
      </section>

      <section className="pc-files-section" aria-label="Backup reminders">
        <Toggle checked={page.backupNudge} disabled={busy} onChange={flip("backup", "backupNudge")}>
          Remind me to back up and push
        </Toggle>
        <p className="note">{BACKUP_NOTE}</p>
        {page.backupNudge && (
          <FolderList
            label="Important folders"
            folders={page.importantFolders}
            browseTitle="Choose an important folder"
            disabled={busy}
            onAddFolder={(list, onError) => save("backup", () => setPcFolders("importantFolders", list), onError)}
            onRemoveFolder={(path, list) =>
              save("backup", () => setPcFolders("importantFolders", list), undefined, {
                kind: "folders",
                key: "importantFolders",
                section: "backup",
                path,
                previous: page.importantFolders,
              })
            }
          />
        )}
        <SectionStatus
          text={notes.backup}
          undoAction={
            undo?.kind === "folders" && undo.section === "backup" ? (
              <button type="button" className="quiet" disabled={busy} onClick={() => void undoRemove()}>
                Undo
              </button>
            ) : null
          }
        />
      </section>

      <section className="pc-files-section" aria-label="Code reminders">
        <Toggle checked={page.resumeCode} disabled={busy} onChange={flip("resume", "resumeCode")}>
          Show repo status for my code folders
        </Toggle>
        <p className="note">{RESUME_NOTE}</p>
        {page.resumeCode && (
          <>
            <FolderList
              label="Code folders"
              folders={page.codeFolders}
              browseTitle="Choose a code folder"
              disabled={busy}
              onAddFolder={(list, onError) => save("resume", () => setPcFolders("codeFolders", list), onError)}
              onRemoveFolder={(path, list) =>
                save("resume", () => setPcFolders("codeFolders", list), undefined, {
                  kind: "folders",
                  key: "codeFolders",
                  section: "resume",
                  path,
                  previous: page.codeFolders,
                })
              }
            />
            <ResumeList folders={page.codeFolders} onNote={onResumeNote} />
          </>
        )}
        <SectionStatus
          text={notes.resume}
          undoAction={
            undo?.kind === "folders" && undo.section === "resume" ? (
              <button type="button" className="quiet" disabled={busy} onClick={() => void undoRemove()}>
                Undo
              </button>
            ) : null
          }
        />
      </section>

      <section className="pc-files-section" aria-label="Internet log">
        <Toggle checked={page.netLog} disabled={busy} onChange={flip("net", "netLog")}>
          Log internet drops
        </Toggle>
        <p className="note">{NET_NOTE}</p>
        {page.netLog && (
          <NetLog
            page={page}
            onNote={onNetNote}
            onSaved={onNetSaved}
          />
        )}
        <SectionStatus text={notes.net} />
      </section>

      <section className="pc-files-section" aria-label="3D printers">
        <Toggle checked={page.printAlerts} disabled={busy} onChange={flip("printers", "printAlerts")}>
          Watch 3D printers on my network
        </Toggle>
        <p className="note">{PRINT_NOTE}</p>
        {page.printAlerts && (
          <>
            <Toggle checked={page.printCamera} disabled={busy} onChange={flip("printers", "printCamera")}>
              Include a camera snapshot
            </Toggle>
            <p className="note">{CAMERA_NOTE}</p>
          </>
        )}
        {(page.printAlerts || page.printers.length > 0) && (
          <>
            <ul className="list" aria-label="Saved printers">
              {page.printers.map((p) => (
                <li key={p.key}>
                  <span>
                    {p.name} ({p.kind})
                  </span>{" "}
                  <button
                    type="button"
                    aria-pressed={p.enabled}
                    aria-label={`Watch ${p.name}`}
                    disabled={busy}
                    onClick={() => void save("printers", () => setPcPrinterOn(p.key, !p.enabled))}
                  >
                    {p.enabled ? "Watching" : "Paused"}
                  </button>{" "}
                  <button
                    type="button"
                    aria-label={`Remove ${p.name}`}
                    disabled={busy}
                    onClick={() =>
                      void save("printers", () => removePcPrinter(p.key), undefined, {
                        kind: "printer",
                        printer: p,
                      })
                    }
                  >
                    Remove
                  </button>
                </li>
              ))}
            </ul>
            <div className="card-buttons">
              <button type="button" className="quiet" disabled={discovering || busy} onClick={() => void scanPrinters()}>
                {discovering ? "Finding printers…" : "Find printers on my network"}
              </button>
            </div>
            {foundPrinters && foundPrinters.length > 0 && (
              <ul className="list" aria-label="Printers found on your network">
                {foundPrinters.map((d) => {
                  const already = page.printers.some((p) => p.key === d.endpoint.toLowerCase());
                  return (
                    <li key={d.endpoint}>
                      <span>
                        {d.name} ({d.kind} · {d.endpoint})
                      </span>{" "}
                      <button
                        type="button"
                        disabled={busy || already}
                        aria-label={`Add ${d.name}`}
                        onClick={() => void save("printers", () => addPcPrinter(d.endpoint), askForKey(d.endpoint))}
                      >
                        {already ? "Added" : "Add"}
                      </button>
                    </li>
                  );
                })}
              </ul>
            )}
            <AddPrinterRow
              key={locked?.endpoint ?? ""}
              locked={locked}
              disabled={busy}
              onAdd={async (endpoint, apiKey, onError) => {
                const ok = await save(
                  "printers",
                  () => (apiKey ? addPcPrinter(endpoint, apiKey) : addPcPrinter(endpoint)),
                  onError,
                );
                if (ok) setLocked(null);
                return ok;
              }}
            />
          </>
        )}
        <SectionStatus
          text={notes.printers}
          undoAction={
            undo?.kind === "printer" ? (
              <button type="button" className="quiet" disabled={busy} onClick={() => void undoRemove()}>
                Undo
              </button>
            ) : null
          }
        />
      </section>

      {home ? (
        <HomeAssistantPanel home={home} onChange={setHome} />
      ) : homeLoadError ? (
        <section className="home-assistant" aria-label="Home Assistant">
          <h3>Home Assistant</h3>
          <p className="note">{HOME_ASSISTANT_NOTE}</p>
          <p className="note status--error" role="status">
            {homeLoadError}
          </p>
          <button type="button" className="quiet" onClick={retryHome}>
            Try again
          </button>
        </section>
      ) : null}

      <section className="pc-files-section" aria-label="Hub mode">
        <HubMode onNote={onHubNote} />
        <SectionStatus text={notes.hub} />
      </section>

      <section className="pc-files-section" aria-label="Smart home devices">
        <AddDevice onNote={onMatterNote} />
        <SectionStatus text={notes.matter} />
      </section>
    </div>
  );
}

function HomeAssistantPanel({
  home,
  onChange,
}: {
  home: HomeAssistant;
  onChange: (next: HomeAssistant) => void;
}) {
  const [url, setUrl] = useState(home.baseUrl);
  const [token, setToken] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);

  // A saved address replaces the field's text (adjusted while rendering).
  const [savedUrl, setSavedUrl] = useState(home.baseUrl);
  if (savedUrl !== home.baseUrl) {
    setSavedUrl(home.baseUrl);
    setUrl(home.baseUrl);
  }

  async function saveHome(work: () => Promise<HomeAssistant>) {
    if (busyRef.current) return false;
    busyRef.current = true;
    setBusy(true);
    try {
      onChange(await work());
      setNote("Saved.");
      return true;
    } catch (err) {
      setNote(errorText(err));
      return false;
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  return (
    <div className="home-assistant" role="group" aria-label="Home Assistant">
      <Toggle
        checked={home.enabled}
        disabled={busy}
        onChange={(on) => void saveHome(() => setHomeAssistant(on, url.trim() || null))}
      >
        Let chat control Home Assistant devices
      </Toggle>
      <p className="note">{HOME_ASSISTANT_NOTE}</p>
      {home.enabled && (
        <>
          <AddRow
            label="Home Assistant address"
            placeholder={home.urlHint}
            initial={url}
            action="Save address"
            disabled={busy}
            onAdd={(next) => {
              setUrl(next);
              return saveHome(() => setHomeAssistant(true, next));
            }}
          />
          <AddRow
            label={home.hasToken ? "Replace access token" : "Long-lived access token"}
            placeholder={home.hasToken ? "Token saved in keychain" : "Paste token"}
            initial={token}
            action="Save token"
            clearOnAdd
            disabled={busy}
            onAdd={(next) => {
              setToken("");
              return saveHome(() => setHomeAssistantToken(next));
            }}
          />
          <p className="note">
            {home.hasToken ? "A token is saved on this computer." : "No token saved yet."}
          </p>
          <button
            type="button"
            disabled={busy || !home.baseUrl.trim() || !home.hasToken}
            onClick={() => {
              if (busyRef.current) return;
              busyRef.current = true;
              setBusy(true);
              testHomeAssistant()
                .then((msg) => setNote(msg))
                .catch((err) => setNote(errorText(err)))
                .finally(() => {
                  busyRef.current = false;
                  setBusy(false);
                });
            }}
          >
            Test connection
          </button>
        </>
      )}
      <SectionStatus text={note} />
    </div>
  );
}

/** `identify_printer` in pc_files_run.rs names the API key when a printer refuses access. */
function wantsKey(error: string): boolean {
  return error.includes("API key");
}

/** The printer address box, plus an API key box once the printer asks for one. */
function AddPrinterRow({
  locked,
  disabled,
  onAdd,
}: {
  locked: { endpoint: string; error: string } | null;
  disabled: boolean;
  onAdd: (endpoint: string, apiKey: string, onError: (msg: string) => void) => Promise<boolean>;
}) {
  const [text, setText] = useState(locked?.endpoint ?? "");
  const [apiKey, setApiKey] = useState("");
  const [needsKey, setNeedsKey] = useState(locked !== null);
  const [rowError, setRowError] = useState<string | null>(locked?.error ?? null);

  async function submit() {
    setRowError(null);
    const ok = await onAdd(text, needsKey ? apiKey.trim() : "", (msg) => {
      setRowError(msg);
      if (wantsKey(msg)) setNeedsKey(true);
    });
    if (ok) {
      setText("");
      setApiKey("");
      setNeedsKey(false);
    }
  }

  return (
    <>
      <div className="card-buttons">
        <input
          aria-label="Printer address"
          placeholder="192.168.1.50:7125"
          value={text}
          aria-invalid={rowError && !needsKey ? true : undefined}
          onChange={(e) => {
            setText(e.target.value);
            setApiKey("");
            setNeedsKey(false);
            setRowError(null);
          }}
        />
        {needsKey && (
          <input
            type="password"
            autoComplete="off"
            aria-label="Printer API key"
            placeholder="API key"
            value={apiKey}
            aria-invalid={rowError ? true : undefined}
            onChange={(e) => {
              setApiKey(e.target.value);
              setRowError(null);
            }}
          />
        )}
        <button
          type="button"
          disabled={disabled || !text.trim() || (needsKey && !apiKey.trim())}
          onClick={() => void submit()}
        >
          Add printer
        </button>
      </div>
      {rowError && (
        <p className="note warn" role="alert">
          {rowError}
        </p>
      )}
    </>
  );
}

/** One text box and a button; the box clears after a good add when asked. */
function AddRow({
  label,
  placeholder,
  initial,
  action,
  clearOnAdd = false,
  browseTitle,
  disabled = false,
  validate,
  onAdd,
}: {
  label: string;
  placeholder: string;
  initial: string;
  action: string;
  clearOnAdd?: boolean;
  browseTitle?: string;
  disabled?: boolean;
  validate?: (raw: string) => string;
  onAdd: (text: string, onError: (msg: string) => void) => Promise<boolean>;
}) {
  const [text, setText] = useState(initial);
  const [seenInitial, setSeenInitial] = useState(initial);
  const [rowError, setRowError] = useState<string | null>(null);
  const [picking, setPicking] = useState(false);

  if (initial !== seenInitial) {
    setSeenInitial(initial);
    if (text === seenInitial) setText(initial);
  }

  async function submit(raw: string, fromBrowse = false) {
    let clean = raw;
    if (validate) {
      try {
        clean = validate(raw);
      } catch (err) {
        setRowError(errorText(err));
        return;
      }
    }
    setRowError(null);
    const ok = await onAdd(clean, setRowError);
    if (ok && clearOnAdd) {
      setText("");
    } else if (ok && fromBrowse) {
      setText(clean);
    }
  }

  async function browse() {
    if (!browseTitle || picking || disabled) return;
    setPicking(true);
    try {
      const picked = await pickFolder(browseTitle);
      if (!picked) return;
      const valid = validate ? validate(picked) : picked.trim();
      setRowError(null);
      setText(valid);
      await submit(valid, true);
    } catch (err) {
      setRowError(errorText(err));
    } finally {
      setPicking(false);
    }
  }

  return (
    <>
      <div className={browseTitle ? "card-buttons folder-row" : "card-buttons"}>
        <input
          aria-label={label}
          placeholder={placeholder}
          value={text}
          aria-invalid={rowError ? true : undefined}
          onChange={(e) => {
            setText(e.target.value);
            if (rowError) setRowError(null);
          }}
        />
        {browseTitle && (
          <button type="button" onClick={() => void browse()} disabled={picking || disabled}>
            {picking ? "Choosing…" : "Browse"}
          </button>
        )}
        <button
          type="button"
          disabled={disabled || (!text.trim() && clearOnAdd)}
          onClick={() => void submit(text)}
        >
          {action}
        </button>
      </div>
      {rowError && (
        <p className="note warn" role="alert">
          {rowError}
        </p>
      )}
    </>
  );
}

function FolderList({
  label,
  folders,
  browseTitle,
  disabled = false,
  onAddFolder,
  onRemoveFolder,
}: {
  label: string;
  folders: string[];
  browseTitle: string;
  disabled?: boolean;
  onAddFolder: (list: string[], onError: (msg: string) => void) => Promise<boolean>;
  onRemoveFolder: (removedPath: string, nextList: string[]) => Promise<boolean>;
}) {
  return (
    <>
      {folders.length === 0 ? (
        <p className="note">No {label.toLowerCase()} yet.</p>
      ) : (
        <ul className="list" aria-label={label}>
          {folders.map((f) => (
            <li key={f}>
              <span>{f}</span>{" "}
              <button
                type="button"
                disabled={disabled}
                aria-label={`Remove ${f}`}
                onClick={() => void onRemoveFolder(f, folders.filter((x) => x !== f))}
              >
                Remove
              </button>
            </li>
          ))}
        </ul>
      )}
      <AddRow
        label={`Add to ${label.toLowerCase()}`}
        placeholder="Full folder path"
        initial=""
        action="Add folder"
        clearOnAdd
        browseTitle={browseTitle}
        disabled={disabled}
        validate={(raw) => checkFolderPath(raw, { allowEmpty: false })}
        onAdd={(path, onError) => onAddFolder([...folders, path], onError)}
      />
    </>
  );
}

/** The cleanup review: pick files, then approve the exact list. */
function TidyReview({ onNote }: { onNote: (note: string | null) => void }) {
  const [rows, setRows] = useState<TidyRow[] | null>(null);
  const [picked, setPicked] = useState<string[]>([]);
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);

  async function review() {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const found = await pcTidyReview();
      setRows(found);
      setPicked([]);
      setAsking(false);
      onNote(found.length === 0 ? "Nothing in Downloads looks ready to go." : null);
    } catch (err) {
      onNote(errorText(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function approve() {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const done = await pcTidyTrash(picked);
      onNote(done.note);
      setRows(null);
      setAsking(false);
    } catch (err) {
      onNote(errorText(err));
      setAsking(false);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  const toggle = (name: string) =>
    setPicked((p) => (p.includes(name) ? p.filter((n) => n !== name) : [...p, name]));
  const bytes = (rows ?? []).filter((r) => picked.includes(r.name));

  return (
    <>
      <button type="button" disabled={busy} onClick={() => void review()}>
        Review Downloads cleanup
      </button>
      {rows && rows.length > 0 && (
        <>
          <ul className="list" aria-label="Cleanup suggestions">
            {rows.map((r) => (
              <li key={r.name}>
                <button
                  type="button"
                  className="chip"
                  aria-pressed={picked.includes(r.name)}
                  disabled={busy}
                  onClick={() => {
                    setAsking(false);
                    toggle(r.name);
                  }}
                >
                  {r.name} · {r.size}
                </button>{" "}
                <span className="note">
                  {r.kind}: {r.why}
                </span>
              </li>
            ))}
          </ul>
          {!asking ? (
            <button type="button" disabled={busy || picked.length === 0} onClick={() => setAsking(true)}>
              Move picked files to the Trash…
            </button>
          ) : (
            <div role="alertdialog" aria-label="Approve the list" className="card-buttons">
              <p className="note">
                Move {bytes.length} {bytes.length === 1 ? "file" : "files"} to the Trash: {bytes.map((r) => r.name).join(", ")}.
                Nothing is deleted for good.
              </p>
              <button type="button" disabled={busy} onClick={() => void approve()}>
                Move to Trash
              </button>
              <button type="button" disabled={busy} onClick={() => setAsking(false)}>
                Cancel
              </button>
            </div>
          )}
        </>
      )}
    </>
  );
}

function ResumeList({ folders, onNote }: { folders: string[]; onNote: (note: string | null) => void }) {
  const [rows, setRows] = useState<ResumeRow[] | null>(null);
  return (
    <>
      <button
        type="button"
        disabled={folders.length === 0}
        onClick={() =>
          void pcResumeRows().then(
            (r) => {
              setRows(r);
              onNote(r.length === 0 ? "Nothing waiting in those folders." : null);
            },
            (err) => onNote(errorText(err)),
          )
        }
      >
        Look at my repos now
      </button>
      {rows && rows.length > 0 && (
        <ul className="list" aria-label="Repo status">
          {rows.map((r) => (
            <li key={r.name}>
              <strong>{r.name}</strong> <span className="note">{r.line}</span>
              {r.staleBranches > 0 && (
                <span className="note">
                  {" "}
                  · {r.staleBranches} merged {r.staleBranches === 1 ? "branch" : "branches"} to tidy
                </span>
              )}
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

function NetLog({
  page,
  onNote,
  onSaved,
}: {
  page: FilesHelpers;
  onNote: (note: string | null) => void;
  onSaved: () => void;
}) {
  const [testing, setTesting] = useState(false);
  const worst = Math.max(...page.netByHour, 0);
  return (
    <>
      {page.netDown && <p className="note">The internet is down right now.</p>}
      <p className="note">
        {page.netDrops === 0 ? "No drops logged yet." : `${page.netDrops} drops in the last 30 days.`}
        {page.netLastSpeedMbps !== null && ` Last speed test: ${page.netLastSpeedMbps} Mbit/s.`}
      </p>
      {worst > 0 && (
        <p className="note">
          Most drops: {page.netByHour.map((n, h) => ({ n, h })).filter((x) => x.n === worst).map((x) => `${x.h}:00`).join(", ")}
        </p>
      )}
      <div className="card-buttons">
        <button
          type="button"
          disabled={testing}
          onClick={() => {
            setTesting(true);
            onNote("Testing download speed…");
            void pcSpeedTest().then(
              (mbps) => {
                setTesting(false);
                onNote(`Download speed: ${mbps} Mbit/s.`);
                onSaved();
              },
              (err) => {
                setTesting(false);
                onNote(errorText(err));
              },
            );
          }}
        >
          Test speed now
        </button>
        <button
          type="button"
          onClick={() =>
            void pcNetCsv().then(
              (path) => onNote(`Saved the log to ${path}.`),
              (err) => onNote(errorText(err)),
            )
          }
        >
          Export CSV
        </button>
      </div>
    </>
  );
}
