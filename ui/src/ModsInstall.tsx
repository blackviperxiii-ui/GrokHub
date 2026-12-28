// Mods 2 of 2, the same as the cabin's Mods page: the open mod's drawer
// with its files and what each offers, the sheet that lists every file an
// install or uninstall writes and waits for a pointer click, the line that
// says where the one job stands, and the Installed tab.
import {
  useEffect,
  useEffectEvent,
  useRef,
  useState,
  type MouseEvent,
  type ReactNode,
} from "react";
import { openUrl, type ModGame, type ModRow } from "./api";
import { copyText } from "./features/clipboard/copyText";
import {
  modsCancel,
  modsConfirm,
  modsDropRequest,
  modsFiles,
  modsInstalled,
  modsPickupDownload,
  modsPlanInstall,
  modsPlanUninstall,
  modsRequested,
  modsWaitForBrowser,
  onModsJob,
  onModsPickup,
  onModsRequested,
  type ModDrawer,
  type ModFileRow,
  type ModInstalled,
  type ModOurs,
  type ModRequested,
  type ModSheet,
} from "./modsInstallApi";
import { PRODUCT_NAME } from "./brand";
import { errorText } from "./errorText";
import { useModalFocus } from "./ui";

export const NO_INSTALLED = `No mods found for this game yet. Mods ${PRODUCT_NAME} installs will list here too.`;
export const ON_SHEET = "Waiting for you on the sheet.";

/** The drawer's line when the source lists no file for the mod. */
export function noFiles(sourceLabel: string): string {
  return `${sourceLabel} lists no files for this mod.`;
}

/** The line when "I downloaded it" can't be offered for a browser download. */
export function pickupFailed(sourceLabel: string, why: string): string {
  return `Couldn't get ready to pick up this download, so use Download on ${sourceLabel} again. ${why}`;
}

/** "by farmer on Nexus Mods", or "on Nexus Mods" when the source names no
 * author. */
export function byline(author: string, sourceLabel: string): string {
  const who = author.trim();
  return who ? `by ${who} on ${sourceLabel}` : `on ${sourceLabel}`;
}

/** Where the one install at a time stands. */
export type Step =
  | { kind: "working"; text: string }
  | { kind: "ready"; sheet: ModSheet }
  | { kind: "done"; text: string }
  | { kind: "failed"; text: string };

/** The page's one job: plan (the sheet), confirm, cancel. `generation`
 * moves whenever what is installed changes. */
export function useInstall() {
  const [step, setStep] = useState<Step | null>(null);
  const [generation, setGeneration] = useState(0);
  const seqRef = useRef(0);
  const working = step?.kind === "working";
  const onLine = useEffectEvent((line: string) => {
    if (working) setStep({ kind: "working", text: line });
  });
  useEffect(() => listenAll([onModsJob((line) => onLine(line))]), []);
  function plan(first: string, asking: Promise<ModSheet>) {
    const seq = ++seqRef.current;
    setStep({ kind: "working", text: first });
    asking.then(
      (sheet) => {
        if (seq === seqRef.current) setStep({ kind: "ready", sheet });
      },
      (err) => {
        if (seq === seqRef.current) setStep({ kind: "failed", text: errorText(err) });
      },
    );
  }
  function confirm(sheet: ModSheet) {
    const seq = ++seqRef.current;
    setStep({ kind: "working", text: "Working…" });
    modsConfirm(sheet.token).then(
      (text) => {
        if (seq !== seqRef.current) return;
        setStep({ kind: "done", text });
        setGeneration((g) => g + 1);
      },
      (err) => {
        if (seq === seqRef.current) setStep({ kind: "failed", text: errorText(err) });
      },
    );
  }
  function cancel(sheet: ModSheet) {
    seqRef.current += 1;
    setStep(null);
    void modsCancel(sheet.token).catch(() => {});
  }
  const busy = step?.kind === "working" || step?.kind === "ready";
  return {
    step,
    busy,
    generation,
    plan,
    confirm,
    cancel,
    dismiss: () => setStep(null),
  };
}

export type Install = ReturnType<typeof useInstall>;

/** One line under the game's name: working, waiting, done or failed. */
export function StepLine({ install }: { install: Install }) {
  const { step } = install;
  if (!step) return null;
  const text = step.kind === "ready" ? ON_SHEET : step.text;
  return (
    <p
      className={step.kind === "failed" ? "note" : "card-status"}
      role="status"
    >
      {text}
      {(step.kind === "done" || step.kind === "failed") && (
        <>
          {" "}
          <button type="button" className="quiet" onClick={install.dismiss}>
            OK
          </button>
        </>
      )}
    </p>
  );
}

/** A click from the pointer: keys and typed text never confirm a write. */
function pointer(e: MouseEvent) {
  return e.detail > 0;
}

/** The sheet: every file it adds, replaces, deletes or puts back. */
export function InstallSheet({ install }: { install: Install }) {
  const box = useRef<HTMLDivElement | null>(null);
  const [hintToken, setHintToken] = useState<number | null>(null);
  const sheet = install.step?.kind === "ready" ? install.step.sheet : null;
  const keyHint = sheet !== null && hintToken === sheet.token;
  useModalFocus(box, sheet !== null);
  if (!sheet) return null;
  return (
    <div className="first-run-backdrop">
      <div
        ref={box}
        className="card first-run"
        role="dialog"
        aria-modal="true"
        aria-labelledby="mods-sheet-title"
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            setHintToken(null);
            install.cancel(sheet);
          }
        }}
      >
        <h2 id="mods-sheet-title">{sheet.title}</h2>
        {sheet.into && <p className="card-status">{sheet.into}</p>}
        {sheet.lists.map((l) => (
          <section key={l.title} aria-label={l.title}>
            <p className="card-status">
              <strong>{l.title}</strong>
            </p>
            {l.rows.length > 0 && (
              <ul className="first-run-list">
                {l.rows.map((r) => (
                  <li key={r}>
                    <code>{r}</code>
                  </li>
                ))}
              </ul>
            )}
          </section>
        ))}
        {sheet.notes.map((n) => (
          <p key={n} className="note">
            {n}
          </p>
        ))}
        {keyHint && (
          <p className="note" role="status">
            Click or tap this button to confirm. Keys can't approve changes to game files.
          </p>
        )}
        <div className="first-run-foot">
          <button
            type="button"
            onClick={(e) => {
              if (pointer(e)) {
                setHintToken(null);
                void install.confirm(sheet);
              } else {
                setHintToken(sheet.token);
              }
            }}
          >
            {sheet.primary}
          </button>
          <button
            type="button"
            className="quiet"
            onClick={() => {
              setHintToken(null);
              void install.cancel(sheet);
            }}
          >
            Cancel
          </button>
        </div>
      </div>
    </div>
  );
}

export interface OpenUrlState {
  failed: boolean;
  copy: { ok: boolean } | null;
  open: () => Promise<void>;
  copyLink: () => Promise<void>;
}

/** Manages opening `url` in the system browser; on failure, marks `failed` so
 * the caller can render `OpenUrlFallback` with `copyText` and skips `onOpened`. */
export function useOpenUrl(url: string, onOpened?: () => void): OpenUrlState {
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  const [copyState, setCopyState] = useState<{
    url: string;
    ok: boolean;
  } | null>(null);

  const failed = failedUrl === url;
  const copy = copyState?.url === url ? { ok: copyState.ok } : null;

  async function open() {
    setFailedUrl(null);
    setCopyState(null);
    try {
      await openUrl(url);
      onOpened?.();
    } catch {
      setFailedUrl(url);
    }
  }

  async function copyLink() {
    const ok = await copyText(url);
    setCopyState({ url, ok });
  }

  return { failed, copy, open, copyLink };
}

/** Fallback link + Copy button shown when `openUrl` fails. */
export function OpenUrlFallback({
  url,
  state,
  className,
}: {
  url: string;
  state: OpenUrlState;
  className?: string;
}) {
  if (!state.failed) return null;
  return (
    <div
      className={className ? `mods-open-fallback ${className}` : "mods-open-fallback"}
      role="status"
    >
      <span className="card-status">Couldn&apos;t open browser.</span>
      {url && (
        <>
          <code className="mods-open-url">{url}</code>
          <button
            type="button"
            className="quiet"
            onClick={() => void state.copyLink()}
          >
            Copy
          </button>
        </>
      )}
      {state.copy && (
        <span className={state.copy.ok ? "card-status" : "note"}>
          {state.copy.ok ? "Copied." : "Couldn't copy."}
        </span>
      )}
    </div>
  );
}

/** Button that opens `url` in the system browser; on failure, shows the link
 * with a Copy button (`copyText`) and skips `onOpened`. */
export function OpenUrlButton({
  url,
  className,
  onOpened,
  children,
}: {
  url: string;
  className?: string;
  onOpened?: () => void;
  children: ReactNode;
}) {
  const state = useOpenUrl(url, onOpened);
  return (
    <>
      <button type="button" className={className} onClick={() => void state.open()}>
        {children}
      </button>
      <OpenUrlFallback url={url} state={state} />
    </>
  );
}

function FileActions({
  game,
  source,
  mod,
  file,
  install,
  sourceLabel,
  reload,
}: {
  game: string;
  source: string;
  mod: ModRow;
  file: ModFileRow;
  install: Install;
  sourceLabel: string;
  reload: () => void;
}) {
  const o = file.offer;
  const [waitFailed, setWaitFailed] = useState<{ url: string; why: string } | null>(null);
  const start = () =>
    install.plan(
      `Getting ${mod.name} ready…`,
      modsPlanInstall(game, source, mod.id, mod.name, file.id),
    );
  switch (o.kind) {
    case "install":
      return install.busy ? null : (
        <button type="button" onClick={start}>
          Install
        </button>
      );
    case "update":
      return (
        <>
          {!install.busy && (
            <button type="button" onClick={start}>
              Update
            </button>
          )}
          <span className="card-status">{o.was} installed</span>
        </>
      );
    case "installed":
      return <span className="card-status">Installed</span>;
    case "steam":
      return (
        <OpenUrlButton url={o.url} className="quiet">
          Subscribe in Steam
        </OpenUrlButton>
      );
    case "browser":
      return (
        <>
          <OpenUrlButton
            url={o.url}
            className="quiet"
            onOpened={() => {
              setWaitFailed(null);
              void modsWaitForBrowser(game, source, mod.id, file.id).then(
                reload,
                (err) => setWaitFailed({ url: o.url, why: errorText(err) }),
              );
            }}
          >
            Download on {sourceLabel}
          </OpenUrlButton>
          {file.waiting && !install.busy && (
            <button
              type="button"
              onClick={() =>
                install.plan(
                  `Getting ${mod.name} ready…`,
                  modsPickupDownload(game, source, mod.id, mod.name, file.id),
                )
              }
            >
              I downloaded it
            </button>
          )}
          {!file.waiting && waitFailed?.url === o.url && (
            <p className="note" role="status">
              {pickupFailed(sourceLabel, waitFailed.why)}
            </p>
          )}
        </>
      );
    case "blocked":
      return null;
  }
}

/** Subscribe to each event; the returned cleanup unsubscribes them all,
 * including any that only finish subscribing after it runs. */
function listenAll(subs: Promise<() => void>[]): () => void {
  let live = true;
  const offs: (() => void)[] = [];
  for (const sub of subs) {
    void sub.then(
      (off) => (live ? offs.push(off) : off()),
      () => {},
    );
  }
  return () => {
    live = false;
    offs.forEach((off) => off());
  };
}

/** The mod the chat asked to set up: one card, the same one way to get the
 * file as in the drawer, and Dismiss. Nothing has been fetched yet. It reads
 * the ask again when the chat makes a new one and whenever the install job
 * moves, since starting this mod's install answers it. */
export function RequestedCard({
  install,
  offline,
}: {
  install: Install;
  offline: boolean;
}) {
  const [got, setGot] = useState<ModRequested | null>(null);
  const [ask, setAsk] = useState(0);
  // A read already on its way when Dismiss is clicked can't bring it back.
  const dismissed = useRef(0);
  const moved = `${install.generation}|${install.step?.kind ?? ""}|${ask}`;
  useEffect(() => {
    const again = () => setAsk((n) => n + 1);
    return listenAll([onModsRequested(again), onModsPickup(again)]);
  }, []);
  useEffect(() => {
    let live = true;
    modsRequested().then(
      (r) => live && setGot(r && r.ask !== dismissed.current ? r : null),
      () => live && setGot(null),
    );
    return () => {
      live = false;
    };
  }, [moved]);
  if (!got) return null;
  const r = got;
  return (
    <section className="card mods-requested" aria-label="Asked for in chat">
      <h3>{r.title}</h3>
      <p className="card-status">{r.line}</p>
      <p className="note">{r.risk}</p>
      {r.blocked && <p className="note">{r.blocked}</p>}
      {offline && <p className="card-status">Offline only is on.</p>}
      <div className="mods-row-actions">
        {!offline && (
          <FileActions
            game={r.game}
            source={r.source}
            mod={r.mod}
            file={r.file}
            install={install}
            sourceLabel={r.sourceLabel}
            reload={() => setAsk((n) => n + 1)}
          />
        )}
        <button
          type="button"
          className="quiet"
          onClick={() => {
            dismissed.current = r.ask;
            setGot(null);
            void modsDropRequest(r.ask).catch(() => {});
          }}
        >
          Dismiss
        </button>
      </div>
    </section>
  );
}

/** The open mod's drawer: who made it, its page, its files with the one way
 * to get each, what it needs, and its description. */
export function ModDrawerPanel({
  game,
  source,
  sourceLabel,
  mod,
  offline,
  install,
  onClose,
}: {
  game: ModGame;
  source: string;
  sourceLabel: string;
  mod: ModRow;
  offline: boolean;
  install: Install;
  onClose: () => void;
}) {
  const [got, setGot] = useState<{ key: string; drawer: ModDrawer } | null>(
    null,
  );
  const [ask, setAsk] = useState(0);
  // The chat's Install card can start the same browser download.
  useEffect(() => listenAll([onModsPickup(() => setAsk((n) => n + 1))]), []);
  const key = `${game.id}|${source}|${mod.id}|${install.generation}|${ask}`;
  useEffect(() => {
    let live = true;
    modsFiles(game.id, source, mod.id, mod.summary).then(
      (drawer) => live && setGot({ key, drawer }),
      (err) =>
        live &&
        setGot({
          key,
          drawer: {
            files: [],
            blocked: null,
            needs: [],
            about: mod.summary,
            note: errorText(err),
          },
        }),
    );
    return () => {
      live = false;
    };
  }, [game.id, source, mod.id, mod.summary, key]);
  const drawer = got?.key === key ? got.drawer : null;
  const author = mod.author.trim() ? mod.author : (drawer?.author ?? "");
  const pageUrl = mod.pageUrl || drawer?.pageUrl || "";
  const headingRef = useRef<HTMLHeadingElement | null>(null);
  useEffect(() => {
    headingRef.current?.focus();
  }, [mod.id]);
  return (
    <aside className="card mods-drawer" aria-label={`${mod.name} details`}>
      <div className="mods-head mods-drawer-head">
        <h3 ref={headingRef} tabIndex={-1}>
          {mod.name}
        </h3>
        <button type="button" className="quiet" onClick={onClose}>
          Close
        </button>
      </div>
      <div className="mods-drawer-meta">
        <p className="card-status">{byline(author, sourceLabel)}</p>
        {pageUrl && (
          <OpenUrlButton url={pageUrl} className="quiet">
            Open on {sourceLabel}
          </OpenUrlButton>
        )}
      </div>
      {offline ? (
        <p className="card-status">Offline only is on.</p>
      ) : (
        <>
          {drawer === null && <p className="empty">Looking…</p>}
          {drawer?.note && (
            <p className="card-status">
              {drawer.note}{" "}
              <button
                type="button"
                className="quiet"
                onClick={() => setAsk((n) => n + 1)}
              >
                Retry
              </button>
            </p>
          )}
          {drawer?.blocked && <p className="note">{drawer.blocked}</p>}
          {drawer && drawer.files.length === 0 && !drawer.note && (
            <p className="empty">{noFiles(sourceLabel)}</p>
          )}
          {drawer && drawer.files.length > 0 && (
            <section className="mods-drawer-section" aria-label="Files">
              <p className="mods-section-label">
                <strong>FILES</strong>
              </p>
              <ul className="mods-list">
                {drawer.files.map((f) => (
                  <li key={f.id} className="mods-file-item">
                    <strong>{f.name}</strong>
                    <p className="card-status">{f.line}</p>
                    <div className="mods-row-actions">
                      <FileActions
                        game={game.id}
                        source={source}
                        mod={mod}
                        file={f}
                        install={install}
                        sourceLabel={sourceLabel}
                        reload={() => setAsk((n) => n + 1)}
                      />
                    </div>
                  </li>
                ))}
              </ul>
            </section>
          )}
          {drawer && drawer.needs.length > 0 && (
            <section className="mods-drawer-section" aria-label="Needs">
              <p className="mods-section-label">
                <strong>NEEDS</strong>
              </p>
              <p className="mods-drawer-text">{drawer.needs.join(", ")}</p>
            </section>
          )}
          {drawer?.about && (
            <section className="mods-drawer-section" aria-label="About">
              <p className="mods-section-label">
                <strong>ABOUT</strong>
              </p>
              <p className="mods-summary">{drawer.about}</p>
            </section>
          )}
        </>
      )}
    </aside>
  );
}

/** The Installed tab: what the app put in, with View and Uninstall, then what
 * else the game has (Workshop items, addons), read only. */
export function InstalledTab({
  game,
  install,
  offline = false,
}: {
  game: ModGame;
  install: Install;
  offline?: boolean;
}) {
  // A failed read belongs to the game and moment it was for, so another
  // game, a finished install or Retry reads again. A loaded view stays put
  // during in-place reloads for the same game so the list and drawer don't flash.
  const [got, setGot] = useState<
    | { key: string; gameId: string; view: ModInstalled }
    | { key: string; gameId: string; note: string }
    | null
  >(null);
  const [ask, setAsk] = useState(0);
  const [opened, setOpened] = useState<{ gameId: string; item: ModOurs } | null>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  const key = `${game.id}|${install.generation}|${ask}`;
  useEffect(() => {
    let live = true;
    modsInstalled(game.id).then(
      (view) => live && setGot({ key, gameId: game.id, view }),
      (err) => live && setGot({ key, gameId: game.id, note: errorText(err) }),
    );
    return () => {
      live = false;
    };
  }, [game.id, key]);
  const now = got?.key === key ? got : null;
  if (now && "note" in now)
    return (
      <p className="note" role="status">
        {now.note}{" "}
        <button
          type="button"
          className="quiet"
          onClick={() => setAsk((n) => n + 1)}
        >
          Retry
        </button>
      </p>
    );
  const view =
    got && got.gameId === game.id && "view" in got ? got.view : null;
  if (!view) return <p className="empty">Looking…</p>;
  const active =
    opened &&
    opened.gameId === game.id &&
    opened.item.source &&
    opened.item.modId &&
    view.ours.some((m) => m.key === opened.item.key)
      ? opened.item
      : null;

  function openMod(m: ModOurs, opener: HTMLElement) {
    openerRef.current = opener;
    setOpened({ gameId: game.id, item: m });
  }

  function closeMod() {
    setOpened(null);
    const opener = openerRef.current;
    openerRef.current = null;
    if (opener?.isConnected) {
      queueMicrotask(() => opener.focus({ preventScroll: true }));
    }
  }

  const count = view.ours.length + view.others.length;
  return (
    <section aria-label="Installed">
      {view.recovered && <p className="card-status">{view.recovered}</p>}
      <div className="mods-head">
        <p className="card-status">{count} on this PC</p>
        <button
          type="button"
          className="quiet"
          onClick={() => setAsk((n) => n + 1)}
        >
          Refresh
        </button>
      </div>
      {count === 0 && <p className="empty">{NO_INSTALLED}</p>}
      <div
        className={active ? "mods-browse has-drawer" : "mods-browse"}
        onKeyDown={(e) => {
          if (e.key === "Escape" && active) closeMod();
        }}
      >
        <div>
          <ul className="mods-list" aria-label="Installed mods">
            {view.ours.map((m) => {
              const canView = Boolean(m.source && m.modId);
              const isOpen = active?.key === m.key;
              return (
                <li
                  key={m.key}
                  className="card mods-head mods-installed-row"
                  aria-current={isOpen || undefined}
                >
                  <div className="mods-row-body">
                    <h3>{m.name}</h3>
                    <p className="card-status">
                      {m.version}, installed by {PRODUCT_NAME}
                    </p>
                    {m.offlineOnly && <p className="note">{m.offlineOnly}</p>}
                  </div>
                  <div className="mods-row-actions">
                    {canView && (
                      <button
                        type="button"
                        className="quiet"
                        aria-expanded={isOpen}
                        onClick={(e) => openMod(m, e.currentTarget)}
                      >
                        View
                      </button>
                    )}
                    {!install.busy && (
                      <button
                        type="button"
                        onClick={() =>
                          install.plan(
                            `Checking ${m.name}…`,
                            modsPlanUninstall(game.id, m.key),
                          )
                        }
                      >
                        Uninstall
                      </button>
                    )}
                  </div>
                </li>
              );
            })}
            {view.others.map((r, i) => (
              <li
                key={`${r.name}\0${r.detail}\0${r.link ?? ""}\0${i}`}
                className="card mods-head mods-installed-row"
              >
                <div className="mods-row-body">
                  <h3>{r.name}</h3>
                  <p className="card-status">{r.detail}</p>
                </div>
                {r.link && (
                  <div className="mods-row-actions">
                    <OpenUrlButton url={r.link} className="quiet">
                      Open
                    </OpenUrlButton>
                  </div>
                )}
              </li>
            ))}
          </ul>
        </div>
        {active && active.source && active.modId && (
          <ModDrawerPanel
            game={game}
            source={active.source}
            sourceLabel={active.sourceLabel ?? active.source}
            mod={{
              id: active.modId,
              name: active.name,
              author: "",
              summary: "",
              downloads: 0,
              likes: 0,
              updated: 0,
              pageUrl: "",
              iconUrl: null,
              categories: [],
            }}
            offline={offline}
            install={install}
            onClose={closeMod}
          />
        )}
      </div>
    </section>
  );
}
