import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { ArrowLeft } from "lucide-react";
import "./features/settings/Settings.css";
import { searchSettings, type SettingsSearchEntry } from "./features/settings/settingsSearchIndex";
import {
  clearApiKey,
  getAutostart,
  getBattlenet,
  getHaltKeys,
  getLibrary,
  getSettings,
  onSyncApplied,
  saveSettings,
  setApiKey,
  setAutostart,
  setDockPanels,
  setGrokCliProxy,
  setNotifications,
  setPrintCriticalAlerts,
  setAlertChime,
  setDnd,
  setNotifyImportant,
  setNotifyReplies,
  setNotifyPrintLab,
  setNotifyAutomations,
  setNotifyUpdates,
  setNotifyProactive,
  setRetryRefusedLocally,
  setSummonHotkey,
  type Capabilities,
  type Profile,
  type Settings as Shape,
} from "./api";
import { inShell } from "./transport";
import { Appearance } from "./Appearance";
import { AutoSetupPage } from "./AutoSetup";
import { Background } from "./Background";
import { Behavior } from "./Behavior";
import { BotDesktop } from "./BotDesktop";
import { BrowserAttach } from "./BrowserAttach";
import { isDesktopApp } from "./features/views/viewRegistry";
import { CodeSettings } from "./CodeSettings";
import { Defaults } from "./Defaults";
import { GrokSignIn } from "./GrokSignIn";
import { PriorityServiceTier } from "./PriorityServiceTier";
import { Labs } from "./Labs";
import { onArrowFocus, usePeek } from "./peek";
import { Interests } from "./Interests";
import { KnowMe } from "./KnowMe";
import { PcHealth } from "./PcHealth";
import { ProfileSettings } from "./Profile";
import { PulseAuto } from "./PulseAuto";
import { PulseWeather } from "./features/pulse-weather/PulseWeather";
import { AiModels } from "./AiModels";
import { LocalAi } from "./LocalAi";
import { Permissions } from "./Permissions";
import { GameCompanionSetting } from "./GameCompanionSetting";
import { GameWatch } from "./GameWatch";
import { LivingWall } from "./LivingWall";
import { PcHelpers } from "./PcHelpers";
import { ScreenshotExplain } from "./ScreenshotExplain";
import { SteamPulseSources } from "./SteamPulseSources";
import { LocalModelsSource } from "./LocalModelsSource";
import { Personality } from "./Personality";
import { Playbooks } from "./Playbooks";
import { Workflows } from "./Workflows";
import { Learned } from "./Learned";
import { Privacy } from "./Privacy";
import { ErrorReports } from "./features/error-reports/ErrorReports";
import { SlicerEngines } from "./features/slicer-engines/SlicerEngines";
import { LowFilamentSettings } from "./features/print-lab/LowFilamentSettings";
import { PlateQueueSettings } from "./features/print-lab/PlateQueueSettings";
import {
  CATEGORY_LABELS,
  SECTION_LABELS,
  categories,
  categoryOf,
  categorySections,
  sections,
  type Section,
} from "./sections";
import { Toggle } from "./Toggle";
import { Updates } from "./Updates";
import { WebAccess } from "./WebAccess";
import { BackupsPanel } from "./features/backups/BackupsPanel";
import { KeepThingsTidy } from "./features/settings/KeepThingsTidy";
import { type SettingToast } from "./features/settings/useSettingSave";
import { ToastStack } from "./features/toasts/ToastStack";
import { NO_NOTICES, pushToastOnly, type Notices } from "./notices";
import { LOGO_MARK_URL, PRODUCT_NAME, TAGLINE } from "./brand";
import { useDeveloperSettings } from "./features/fleet/useDeveloperSettings";
import { PageShell } from "./LayoutPrimitives";
import { StatusLine, useNote } from "./ui";
import { PageBoundary } from "./features/page-boundary/PageBoundary";
import { isMac, keyLabel } from "./features/rail/keyLabel";

export const DESKTOP_NOTE =
  `${PRODUCT_NAME} can see your screen, click and type. Steps it can undo are backed up first. Nothing waits for your OK.`;

export const GENERAL_EMPTY =
  "Nothing here on this device. The work folder and approvals are in Defaults.";

export const DEVELOPER_SETTINGS_NOTE =
  "Show Code settings and Workflows before you open a Code project.";

/** Halt global-shortcut note using the current platform's Super/Cmd key name while keeping Control for Ctrl+Alt+H. */
export function haltKeysNote(): string {
  return `Halt stops desktop control and every reply: the Halt button, ${keyLabel("Ctrl+Alt+H", { literal: true })} in this window, the tray's Halt, or ${keyLabel("Super+Shift+Esc")} from any app.`;
}

export function haltKeysLocal(): string {
  return `${keyLabel("Super+Shift+Esc")} isn't available here (another app holds it, or this desktop has no system-wide keys). ${keyLabel("Ctrl+Alt+H", { literal: true })}, the button and the tray still halt.`;
}

/** The summon hotkey (os_extras::SUMMON_HOTKEY), as this keyboard spells it. */
export function summonKeys(): string {
  return isMac() ? "⌘+Shift+Space" : "Ctrl+Shift+Space";
}

/** `goTo`: a section the command palette picked. A new `n` opens it. */
export function Settings({
  caps,
  shown = true,
  goTo,
  onClose,
  backTo,
  onProfile,
  onToast,
  onOpenStore,
  onOpenSoul,
  onOpenGrowth,
  onOpenPersonal,
}: {
  caps: Capabilities;
  shown?: boolean;
  goTo?: { section: Section; n: number; model?: string; targetText?: string };
  /** Leaves Settings for the screen that was open before it. */
  onClose?: () => void;
  /** The name of that screen, for the Back button ("Back to Chat"). */
  backTo?: string;
  /** The profile after a change in Account, so the rail shows it at once. */
  onProfile?: (p: Profile) => void;
  onToast?: SettingToast;
  /** Opens the unified Skills & Knowledge Packs Store page. */
  onOpenStore?: () => void;
  onOpenSoul?: () => void;
  onOpenGrowth?: () => void;
  onOpenPersonal?: () => void;
}) {
  const [settings, setSettings] = useState<Shape | null>(null);
  const [localNotices, setLocalNotices] = useState<Notices>(NO_NOTICES);
  const emitToast: SettingToast = (kind, text, action, from) => {
    if (onToast) onToast(kind, text, action, from);
    else setLocalNotices((now) => pushToastOnly(now, kind, text, Date.now(), { action, from }));
  };
  /** Super+Shift+Esc registered system-wide; null until read. */
  const [globalHalt, setGlobalHalt] = useState<boolean | null>(null);
  /** As the OS has it; null until read. */
  const [autostart, setAutostartShown] = useState<boolean | null>(null);
  const [key, setKey] = useState("");
  const keyRef = useRef(key);
  const loadSeq = useRef(0);
  useEffect(() => {
    keyRef.current = key;
  }, [key]);
  const [searchQuery, setSearchQuery] = useState("");
  const [searchPick, setSearchPick] = useState(0);
  const { note, ok, fail, clear } = useNote();
  const dev = useDeveloperSettings(!caps.remote && Boolean(caps.code), shown);
  const devOpts = { showDeveloper: dev.visible };
  const available = sections(caps, devOpts);
  const pickSection = (wanted?: Section): Section => (wanted && available.includes(wanted) ? wanted : "general");
  const [section, setSection] = useState<Section>(() => pickSection(goTo?.section));
  const tabs = useRef<HTMLElement>(null);
  const page = useRef<HTMLDivElement>(null);
  const pane = useRef<HTMLDivElement>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  // On a phone the categories are one row that scrolls; the next one peeks in.
  usePeek(tabs, "x", settings !== null && categories(caps, devOpts).length);

  // A new palette pick opens its section. Settings stays mounted between visits,
  // so showing it again keeps the section that was open.
  const [goToN, setGoToN] = useState(goTo?.n);
  // A Pulse card's model, shown once: picking a section here drops it, so
  // coming back to Local AI later doesn't jump to it again.
  const [modelFocus, setModelFocus] = useState(goTo?.model);
  const [jumpTarget, setJumpTarget] = useState<{ text: string; n: number } | undefined>(() =>
    goTo?.targetText ? { text: goTo.targetText, n: goTo.n } : undefined,
  );
  if (goTo && goTo.n !== goToN) {
    setGoToN(goTo.n);
    setSection(pickSection(goTo.section));
    setModelFocus(goTo.model);
    setJumpTarget(goTo.targetText ? { text: goTo.targetText, n: goTo.n } : undefined);
    setSearchQuery("");
    setSearchPick(0);
    clear();
  }

  // Runs each time Settings shows, and when a link lands here while it is open.
  const landed = goTo?.n;
  useEffect(() => {
    if (!shown) return;
    const seq = ++loadSeq.current;
    getSettings().then(
      (next) => {
        if (seq === loadSeq.current) setSettings(next);
      },
      (err) => {
        if (seq === loadSeq.current) fail(err);
      },
    );
    let stop: (() => void) | undefined;
    let dropped = false;
    void onSyncApplied((applied) => {
      if (!applied.prefs) return;
      const nextSeq = ++loadSeq.current;
      getSettings().then(
        (next) => {
          if (nextSeq === loadSeq.current) setSettings(next);
        },
        () => {},
      );
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, [fail, shown, landed]);

  function retryLoad() {
    clear();
    const seq = ++loadSeq.current;
    getSettings().then(
      (next) => {
        if (seq === loadSeq.current) setSettings(next);
      },
      (err) => {
        if (seq === loadSeq.current) fail(err);
      },
    );
  }

  // Auto setup saves settings (approvals among them) on its own, so after a
  // visit there the copy here is read again before anything writes it back.
  const autoSetupSeen = useRef(false);
  useEffect(() => {
    if (section === "autoSetup") {
      autoSetupSeen.current = true;
      return;
    }
    if (!autoSetupSeen.current) return;
    const seq = ++loadSeq.current;
    getSettings().then(
      (next) => {
        if (seq !== loadSeq.current) return;
        autoSetupSeen.current = false;
        setSettings(next);
      },
      (err) => {
        if (seq === loadSeq.current) fail(err);
      },
    );
  }, [section, fail]);

  useEffect(() => {
    if (!caps.desktopControl || caps.remote) return;
    getHaltKeys().then(
      (keys) => setGlobalHalt(keys.global),
      () => setGlobalHalt(false),
    );
  }, [caps.desktopControl, caps.remote]);

  useEffect(() => {
    if (!caps.autostart || caps.remote) return;
    getAutostart().then(setAutostartShown, fail);
  }, [caps.autostart, caps.remote, fail]);

  // Each section is its own page: it opens at the top, however far the last one was read.
  useEffect(() => {
    if (pane.current) pane.current.scrollTop = 0;
    if (page.current) page.current.scrollTop = 0;
  }, [section, goTo]);

  // Jump to and highlight the setting row picked from Settings search or Command palette.
  const settingsLoaded = settings !== null;
  useEffect(() => {
    if (!settingsLoaded || !jumpTarget || caps.remote) return;
    const container = pane.current?.querySelector<HTMLElement>("section.settings");
    if (!container) return;

    const clearHighlights = () => {
      for (const prev of container.querySelectorAll<HTMLElement>(".setting-search-hit")) {
        prev.classList.remove("setting-search-hit");
        prev.removeAttribute("data-search-hit");
      }
    };

    let clearTimer: number | undefined;
    let observer: MutationObserver | undefined;
    let stopTimer: number | undefined;

    const tryHighlight = (): boolean => {
      const target = findSettingRow(container, jumpTarget.text);
      if (!target) return false;
      clearHighlights();
      // A hit inside a closed Advanced disclosure opens it, so the row can show and take focus.
      for (let d = target.highlight.closest("details"); d; d = d.parentElement?.closest("details") ?? null) d.open = true;
      target.highlight.classList.add("setting-search-hit");
      target.highlight.setAttribute("data-search-hit", "true");
      const reduced = typeof window.matchMedia === "function" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      target.highlight.scrollIntoView?.({ block: "center", behavior: reduced ? "auto" : "smooth" });
      target.focusTarget.focus?.({ preventScroll: true });
      clearTimer = window.setTimeout(() => {
        target.highlight.classList.remove("setting-search-hit");
        target.highlight.removeAttribute("data-search-hit");
      }, 3600);
      return true;
    };

    if (!tryHighlight()) {
      observer = new MutationObserver(() => {
        if (tryHighlight()) {
          observer?.disconnect();
          observer = undefined;
        }
      });
      observer.observe(container, { childList: true, subtree: true });
      stopTimer = window.setTimeout(() => {
        observer?.disconnect();
        observer = undefined;
      }, 5000);
    }

    return () => {
      observer?.disconnect();
      if (clearTimer !== undefined) window.clearTimeout(clearTimer);
      if (stopTimer !== undefined) window.clearTimeout(stopTimer);
      clearHighlights();
    };
  }, [jumpTarget, section, settingsLoaded, caps.remote]);

  const [gamesDetected, setGamesDetected] = useState(false);

  useEffect(() => {
    if (section !== "behavior" || !caps.library || caps.remote) return;
    let live = true;
    Promise.allSettled([getLibrary(), getBattlenet()]).then(([lib, bnet]) => {
      if (!live) return;
      const steamHits = lib.status === "fulfilled" && lib.value.games.length > 0;
      const bnetHits = bnet.status === "fulfilled" && bnet.value.games.length > 0;
      setGamesDetected(steamHits || bnetHits);
    });
    return () => {
      live = false;
    };
  }, [section, caps.library, caps.remote]);

  const category = categoryOf(section);
  const catSections = categorySections(caps, category, devOpts);
  const singleSection = catSections.length <= 1;

  useEffect(() => {
    if (!settings || caps.remote) return;
    const active = tabs.current?.querySelector<HTMLElement>('[aria-pressed="true"]');
    active?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }, [category, settings, caps.remote]);

  useEffect(() => {
    if (!shown || !onClose) return;
    function onKey(event: KeyboardEvent) {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      // Esc belongs to a field or list that is using it, such as the palette.
      const target = event.target as HTMLElement | null;
      if (target?.closest("[role='dialog'], [role='listbox'], select")) return;
      onClose?.();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, shown]);

  // Every switch applies at once.
  async function flipAutostart(on: boolean) {
    try {
      setAutostartShown(await setAutostart(on));
      clear();
      emitToast("success", "Start at login saved", undefined, "Settings");
    } catch (err) {
      fail(err);
    }
  }

  async function flip(change: () => Promise<Shape>, toastLabel?: string) {
    const seq = ++loadSeq.current;
    try {
      const next = await change();
      if (seq !== loadSeq.current) return;
      setSettings(next);
      clear();
      if (toastLabel) emitToast("success", toastLabel, undefined, "Settings");
    } catch (err) {
      if (seq === loadSeq.current) fail(err);
    }
  }

  // Defaults and Behavior save the tray, folder and approvals themselves; this
  // sends them back as they stand, read again first if Auto setup may have
  // changed them.
  function flipDesktopControl(on: boolean) {
    if (!settings) return;
    const shown = settings;
    void flip(async () => {
      const { closeToTray, workspace, approvals } = autoSetupSeen.current ? await getSettings() : shown;
      return saveSettings(closeToTray, workspace, approvals, on);
    });
  }

  async function saveKey() {
    const sent = key.trim();
    if (!sent) return;
    const seq = ++loadSeq.current;
    try {
      const next = await setApiKey(sent);
      if (seq === loadSeq.current) setSettings(next);
      if (keyRef.current.trim() === sent) setKey("");
      ok("API key saved in your system keychain.");
    } catch (err) {
      fail(err);
    }
  }

  async function removeKey() {
    const seq = ++loadSeq.current;
    try {
      const next = await clearApiKey();
      if (seq === loadSeq.current) setSettings(next);
      ok("API key removed.");
    } catch (err) {
      fail(err);
    }
  }

  if (!settings) {
    return (
      <PageShell className="settings-page settings">
        {onClose && (
          <header className="settings-top">
            <button type="button" className="settings-back" onClick={onClose}>
              <ArrowLeft size={16} strokeWidth={1.8} aria-hidden />{" "}
              {backTo ? `Back to ${backTo}` : "Back"}
            </button>
            <span className="settings-title">Settings</span>
          </header>
        )}
        {note ? (
          <div className="settings-empty-state">
            <StatusLine note={note} className="note" />
            <button type="button" onClick={retryLoad}>
              Try again
            </button>
          </div>
        ) : (
          <p className="note settings-loading" role="status">
            Loading settings…
          </p>
        )}
      </PageShell>
    );
  }

  if (caps.remote) return <RemoteSettings settings={settings} onClose={onClose} backTo={backTo} />;

  const loaded = settings;

  function open(next: Section) {
    setSection(next);
    setModelFocus(undefined);
    setJumpTarget(undefined);
    clear();
  }

  const trimmedSearch = searchQuery.trim();
  const searchResults = trimmedSearch ? searchSettings(caps, trimmedSearch, devOpts) : [];
  const searchIndex = searchResults.length > 0 ? Math.min(searchPick, searchResults.length - 1) : -1;

  function jumpToSearchHit(entry: SettingsSearchEntry) {
    setSection(pickSection(entry.section));
    setModelFocus(undefined);
    setJumpTarget((now) => ({ text: entry.targetText, n: (now?.n ?? 0) + 1 }));
    setSearchQuery("");
    setSearchPick(0);
    clear();
  }

  function onSearchKeyDown(event: ReactKeyboardEvent<HTMLInputElement>) {
    if (event.key === "Escape") {
      if (!trimmedSearch) return;
      event.preventDefault();
      event.stopPropagation();
      setSearchQuery("");
      setSearchPick(0);
      return;
    }
    if (searchResults.length === 0) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setSearchPick((searchIndex + 1) % searchResults.length);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setSearchPick((searchIndex - 1 + searchResults.length) % searchResults.length);
    } else if (event.key === "Enter") {
      event.preventDefault();
      jumpToSearchHit(searchResults[Math.max(0, searchIndex)]);
    }
  }

  return (
    <div className="page-shell settings-page" data-layout-shell="true" ref={page}>
      <header className="settings-top">
        {onClose && (
          <button type="button" className="settings-back" onClick={onClose}>
            <ArrowLeft size={16} strokeWidth={1.8} aria-hidden />{" "}
            {backTo ? `Back to ${backTo}` : "Back"}
          </button>
        )}
        <span className="settings-title">Settings</span>
        <div className="settings-search">
          <input
            ref={searchInput}
            type="search"
            className="settings-search-input"
            aria-label="Search settings"
            placeholder="Search settings…"
            value={searchQuery}
            role="combobox"
            aria-expanded={trimmedSearch.length > 0}
            aria-controls="settings-search-results"
            aria-activedescendant={searchIndex >= 0 ? `settings-search-hit-${searchIndex}` : undefined}
            onChange={(e) => {
              setSearchQuery(e.target.value);
              setSearchPick(0);
            }}
            onKeyDown={onSearchKeyDown}
          />
          {trimmedSearch.length > 0 && (
            <ul
              id="settings-search-results"
              className="settings-search-results"
              role="listbox"
              aria-label="Matching settings"
            >
              {searchResults.length === 0 ? (
                <li className="settings-search-empty">
                  <span>No settings match “{trimmedSearch}”.</span>
                  <button
                    type="button"
                    className="quiet"
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={() => {
                      setSearchQuery("");
                      setSearchPick(0);
                    }}
                  >
                    Clear search
                  </button>
                </li>
              ) : (
                searchResults.map((entry, i) => (
                  <li
                    key={entry.id}
                    id={`settings-search-hit-${i}`}
                    role="option"
                    aria-selected={i === searchIndex}
                    className="settings-search-item"
                    onMouseEnter={() => setSearchPick(i)}
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={() => jumpToSearchHit(entry)}
                  >
                    <div className="settings-search-item-head">
                      <span className="settings-search-item-label">{entry.label}</span>
                      <span className="settings-search-item-section">{entry.sectionLabel}</span>
                    </div>
                    {entry.help && <span className="settings-search-item-help">{entry.help}</span>}
                  </li>
                ))
              )}
            </ul>
          )}
        </div>
      </header>
      <nav
        ref={tabs}
        className="settings-tabs"
        aria-label="Settings categories"
        onKeyDown={(e) => onArrowFocus(e)}
      >
        {categories(caps, devOpts).map((cat) => (
          <button
            key={cat}
            type="button"
            aria-pressed={category === cat}
            onClick={() => open(categorySections(caps, cat, devOpts)[0])}
          >
            {CATEGORY_LABELS[cat]}
          </button>
        ))}
      </nav>
      <div className="settings-body" data-single={singleSection ? "true" : undefined} ref={pane}>
        <aside className="settings-side" data-single={singleSection ? "true" : undefined}>
          <h2>{CATEGORY_LABELS[category]}</h2>
          <nav
            className="settings-nav"
            aria-label="Settings sections"
            onKeyDown={(e) => onArrowFocus(e)}
          >
            {catSections.map((name) => (
              <button
                key={name}
                type="button"
                title={SECTION_LABELS[name]}
                aria-pressed={section === name}
                onClick={() => open(name)}
              >
                {SECTION_LABELS[name]}
              </button>
            ))}
          </nav>
        </aside>
        <div className="settings-pane">
          <header className="settings-head">
            <h1>{SECTION_LABELS[section]}</h1>
          </header>
          <section className="settings" aria-label={SECTION_LABELS[section]}>
            <PageBoundary key={section}>
              {section === "general" && general()}
              {section === "account" && account()}
              <StatusLine note={note} className="note" />
              {section === "defaults" && (
                <div className="settings-cards">
                  <Defaults settings={loaded} onSaved={setSettings} onToast={emitToast} />
                </div>
              )}
              {section === "behavior" && (
                <Behavior
                  tray={caps.tray}
                  onCloseToTray={(closeToTray) =>
                    setSettings((cur) => (cur ? { ...cur, closeToTray } : cur))
                  }
                  onToast={emitToast}
                  dock={
                    inShell()
                      ? { on: loaded.dockPanels, onToggle: (on) => void flip(() => setDockPanels(on), "Dockable panels saved") }
                      : null
                  }
                  chatExtras={<ScreenshotExplain />}
                  notificationExtras={
                    gamesDetected ? (
                      <>
                        {caps.pulse && (
                          <GameCompanionSetting
                            notifications={Boolean(loaded.notifications && caps.notifications)}
                          />
                        )}
                        <GameWatch />
                      </>
                    ) : null
                  }
                  housekeepingExtras={
                    <>
                      <KeepThingsTidy />
                      <LivingWall />
                    </>
                  }
                />
              )}
              {section === "appearance" && (
                <Appearance
                  theme={loaded.theme}
                  textSize={Boolean(caps.autoSetup)}
                  onSaved={(theme) => setSettings((cur) => (cur ? { ...cur, theme } : cur))}
                  onToast={emitToast}
                />
              )}
              {section === "personality" && (
                <Personality onOpenSoul={onOpenSoul} onOpenGrowth={onOpenGrowth} getToKnowYou={Boolean(caps.autoSetup)} />
              )}
              {section === "playbooks" && (
                <div className="settings-cards">
                  <Playbooks />
                  {dev.visible && <Workflows />}
                </div>
              )}
              {section === "permissions" && <Permissions />}
              {section === "privacy" && <Privacy onOpenLocalAi={caps.localAi ? () => open("localAi") : undefined} />}
              {section === "privacy" && <Learned />}
              {section === "background" && (
                <div className="settings-cards">
                  <Background />
                </div>
              )}
              {section === "autoSetup" && caps.autoSetup && <AutoSetupPage />}
              {section === "pcHelpers" && caps.autoSetup && <PcHelpers />}
              {section === "slicerEngines" && caps.printLab && !caps.remote && (
                <div className="settings-cards">
                  <SlicerEngines />
                  <PlateQueueSettings />
                  <LowFilamentSettings />
                </div>
              )}
              {section === "code" && caps.code && dev.visible && <CodeSettings showDeveloper={dev.visible} />}
              {section === "pulse" && caps.pulse && (
                <>
                  <div className="settings-cards">
                    <Interests />
                    <SteamPulseSources />
                    {caps.localAi && <LocalModelsSource />}
                    <KnowMe />
                    <PulseWeather onOpenPersonal={onOpenPersonal} />
                    <PcHealth />
                  </div>
                  <PulseAuto />
                </>
              )}
              {section === "localAi" && caps.localAi && (
                <LocalAi
                  focus={modelFocus && goToN !== undefined ? { id: modelFocus, n: goToN } : undefined}
                  onOpenStore={onOpenStore}
                  refusedTasks={refusalRetry()}
                />
              )}
              {section === "aiModels" && caps.localAi && <AiModels />}
              {section === "webAccess" && caps.webAccess && (
                <div className="settings-cards">
                  <WebAccess />
                </div>
              )}
              {section === "labs" && caps.plugins && <Labs />}
              {section === "errorReports" && (
                <div className="settings-cards">
                  <ErrorReports
                    onOpenDiagnostics={
                      caps.plugins
                        ? () => {
                            open("labs");
                            setJumpTarget((now) => ({ text: "Diagnostics", n: (now?.n ?? 0) + 1 }));
                          }
                        : undefined
                    }
                  />
                </div>
              )}
              {section === "about" && (
                <div className="settings-cards">
                  <About version={loaded.version} />
                  <BackupsPanel />
                </div>
              )}
            </PageBoundary>
          </section>
        </div>
      </div>
      {!onToast && <ToastStack notices={localNotices} onAction={() => {}} />}
    </div>
  );

  function general() {
    const onThisComputer = basics();
    const notifyGroup = notifications();
    const devGroup = developerGroup();
    if (!caps.desktopControl) {
      const browser = isDesktopApp(caps) && <BrowserAttach />;
      if (!browser && !onThisComputer && !notifyGroup && !devGroup) return <p className="note">{GENERAL_EMPTY}</p>;
      return (
        <div className="settings-cards">
          {browser}
          {onThisComputer}
          {notifyGroup}
          {devGroup}
        </div>
      );
    }
    return (
      <div className="settings-cards">
        <div className="settings-group">
          <h2>Desktop control</h2>
          <Toggle checked={settings?.desktopControl ?? false} onChange={flipDesktopControl} disabled={!settings}>
            Let {PRODUCT_NAME} control the desktop
          </Toggle>
          {settings?.desktopControl && <p className="note warn">{DESKTOP_NOTE}</p>}
          {globalHalt !== null && <p className="note">{globalHalt ? haltKeysNote() : haltKeysLocal()}</p>}
        </div>
        {settings?.desktopControl && <BotDesktop />}
        <BrowserAttach />
        {onThisComputer}
        {notifyGroup}
        {devGroup}
      </div>
    );
  }

  function developerGroup() {
    if (!caps.code || caps.remote) return null;
    return (
      <div className="settings-group" role="group" aria-label="Developer">
        <h2>Developer</h2>
        <Toggle
          checked={dev.showDeveloper}
          onChange={(on) => {
            dev.setShowDeveloper(on);
            emitToast(
              "success",
              on ? "Developer settings shown" : "Developer settings hidden",
              undefined,
              "Settings",
            );
          }}
        >
          Show developer settings
        </Toggle>
        <p className="note">{DEVELOPER_SETTINGS_NOTE}</p>
      </div>
    );
  }

  /** Start at login, the summon hotkey and notifications: desktop only. */
  function basics() {
    if (!caps.autostart && !caps.summonHotkey && !caps.notifications) return null;
    return (
      <div className="settings-group" role="group" aria-label="On this computer">
        <h2>On this computer</h2>
        {caps.autostart && (
          <Toggle
            checked={autostart === true}
            disabled={autostart === null}
            onChange={(on) => void flipAutostart(on)}
          >
            Start {PRODUCT_NAME} when you sign in
          </Toggle>
        )}
        {caps.summonHotkey && (
          <Toggle
            checked={loaded.summonHotkey}
            onChange={(on) => void flip(() => setSummonHotkey(on), "Summon hotkey saved")}
          >
            Bring up {PRODUCT_NAME} from anywhere with {summonKeys()}
          </Toggle>
        )}
      </div>
    );
  }

  /** Desktop notification categories, DND, and Quiet Hours bypass. */
  function notifications() {
    if (!caps.notifications) return null;
    return (
      <div className="settings-group settings-notify" role="group" aria-label="Notifications">
        <h2>Notifications</h2>
        <Toggle
          checked={loaded.notifications}
          onChange={(on) => void flip(() => setNotifications(on), "Notifications saved")}
        >
          Desktop notifications
        </Toggle>
        <p className="note">
          Native OS banners while {PRODUCT_NAME} is in the background. OS Focus / Do Not Disturb still applies.
        </p>
        <Toggle checked={loaded.dnd === true} onChange={(on) => void flip(() => setDnd(on))}>
          Do Not Disturb
        </Toggle>
        <p className="note">
          Pauses in-app toasts and non-critical OS notifications. The Bell still records everything.
        </p>
        <Toggle
          checked={loaded.notifyImportant === true}
          onChange={(on) => void flip(() => setNotifyImportant(on))}
        >
          Important only
        </Toggle>
        <p className="note">Replies and things that need you; skip routine finishes.</p>
        <div className="settings-notify-grid" role="group" aria-label="Notification categories">
          <Toggle
            checked={loaded.notifyReplies !== false}
            onChange={(on) => void flip(() => setNotifyReplies(on))}
          >
            Replies &amp; agent runs
          </Toggle>
          <Toggle
            checked={loaded.notifyPrintLab !== false}
            onChange={(on) => void flip(() => setNotifyPrintLab(on))}
          >
            Print Lab alerts
          </Toggle>
          <Toggle
            checked={loaded.notifyAutomations !== false}
            onChange={(on) => void flip(() => setNotifyAutomations(on))}
          >
            Automations
          </Toggle>
          <Toggle
            checked={loaded.notifyUpdates !== false}
            onChange={(on) => void flip(() => setNotifyUpdates(on))}
          >
            App updates
          </Toggle>
          <Toggle
            checked={loaded.notifyProactive !== false}
            onChange={(on) => void flip(() => setNotifyProactive(on))}
          >
            Pulse &amp; proactive
          </Toggle>
        </div>
        <p className="note">Turning off Print Lab alerts also keeps safety-critical print alerts in the Bell only.</p>
        {caps.printLab && (
          <>
            <Toggle
              checked={loaded.printCriticalAlerts !== false}
              onChange={(on) => void flip(() => setPrintCriticalAlerts(on))}
            >
              Allow critical print alerts during Do Not Disturb
            </Toggle>
            <p className="note">
              Vision Guard, print failure, stalled print, filament runout and thermal errors bypass Nyx&apos;s Do Not
              Disturb, Quiet Hours and game mode. OS banners and sound still depend on the operating system.
            </p>
            <Toggle checked={loaded.alertChime === true} onChange={(on) => void flip(() => setAlertChime(on))}>
              Play alert chime for critical failures
            </Toggle>
          </>
        )}
      </div>
    );
  }

  /** Settings → Local AI: a refused online task reruns on the local model. */
  function refusalRetry() {
    return (
      <div className="settings-group" role="group" aria-label="Refused tasks">
        <h2>Refused tasks</h2>
        <Toggle
          checked={loaded.retryRefusedLocally !== false}
          onChange={(on) => void flip(() => setRetryRefusedLocally(on), "Refused-task retry saved")}
        >
          {RETRY_REFUSED_LABEL}
        </Toggle>
        <p className="note">{RETRY_REFUSED_NOTE}</p>
      </div>
    );
  }

  function account() {
    return (
      <div className="settings-cards">
        <ProfileSettings
          onProfile={onProfile}
          signedIn={loaded.signedIn ? `${loaded.signedIn.name ?? ""}|${loaded.signedIn.email ?? ""}` : ""}
          // Every desktop has a tray; phones have no file picker.
          canPick={caps.tray}
        />
        {caps.grokSignIn && (
          <GrokSignIn
            signedIn={loaded.signedIn}
            planNote={loaded.planNote}
            billingNote={loaded.billingNote}
            grokCliProxy={loaded.grokCliProxy}
            grokCliProxyPaused={loaded.grokCliProxyPaused}
            onToggleCliProxy={(on) => void flip(() => setGrokCliProxy(on))}
            onChange={setSettings}
          />
        )}
        {loaded.planUsage && (
          <div className="settings-group" role="group" aria-label="Your plan">
            <h2>Your plan</h2>
            <p className="note">{loaded.planUsage}</p>
          </div>
        )}
        {loaded.hasApiKey && <PriorityServiceTier />}
        <div className="key">
          <h2>{caps.grokSignIn ? "Or use an xAI API key" : "xAI API key"}</h2>
          <p>{loaded.hasApiKey ? "A key is saved." : "No key saved yet."}</p>
          <form
            className="key-row"
            onSubmit={(e) => {
              e.preventDefault();
              void saveKey();
            }}
          >
            <input
              type="password"
              aria-label="API key"
              placeholder="xai-…"
              autoComplete="off"
              value={key}
              onChange={(e) => setKey(e.target.value)}
            />
            <button type="submit" disabled={!key.trim()}>
              Save key
            </button>
            {loaded.hasApiKey && (
              <button type="button" className="quiet" onClick={removeKey}>
                Remove key
              </button>
            )}
          </form>
        </div>
      </div>
    );
  }
}

/** Settings → Local AI: the refused-task retry switch and its hint. */
export const RETRY_REFUSED_LABEL = "Retry refused tasks on my local model";
export const RETRY_REFUSED_NOTE = "When an online model refuses, your local model does the task instead.";

/** Settings → About: stack line under the tagline. */
export const ABOUT_STACK = `${PRODUCT_NAME} runs locally on this computer.`;

function About({ version }: { version: string }) {
  return (
    <div className="about">
      <h2 className="brand-lockup">
        <img src={LOGO_MARK_URL} alt="" />
        {PRODUCT_NAME}
      </h2>
      <p className="note">{TAGLINE}</p>
      <p className="note">{ABOUT_STACK}</p>
      <p>Version {version}</p>
      {inShell() && <Updates />}
    </div>
  );
}

export const REMOTE_NOTE =
  `You're using ${PRODUCT_NAME} on your computer from this browser. Change settings and the API key there.`;

/** The web app shows the desktop's settings but can't change them. */
function RemoteSettings({
  settings,
  onClose,
  backTo,
}: {
  settings: Shape;
  onClose?: () => void;
  backTo?: string;
}) {
  return (
    <PageShell as="section" className="settings-page" aria-label="Settings">
      {onClose && (
        <header className="settings-top">
          <button type="button" className="settings-back" onClick={onClose}>
            <ArrowLeft size={16} strokeWidth={1.8} aria-hidden />{" "}
            {backTo ? `Back to ${backTo}` : "Back"}
          </button>
          <span className="settings-title">Settings</span>
        </header>
      )}
      <div className="settings-body" data-single="true">
        <div className="settings-pane">
          <div className="settings">
            <p className="note">{REMOTE_NOTE}</p>
            <div className="settings-cards">
              <section className="settings-group" aria-label={SECTION_LABELS.account}>
                <h2>{SECTION_LABELS.account}</h2>
                <dl>
                  <dt>xAI API key</dt>
                  <dd>{settings.hasApiKey ? "Saved on your computer." : "Not set yet."}</dd>
                  <dt>Grok sign-in</dt>
                  <dd>{settings.signedIn ? "Signed in on your computer." : "Not signed in."}</dd>
                  <dt>Version</dt>
                  <dd>{settings.version}</dd>
                </dl>
              </section>
              <section className="settings-group" aria-label={SECTION_LABELS.defaults}>
                <h2>{SECTION_LABELS.defaults}</h2>
                <Defaults settings={settings} readOnly />
              </section>
              <section className="settings-group" aria-label={SECTION_LABELS.behavior}>
                <h2>{SECTION_LABELS.behavior}</h2>
                <Behavior tray readOnly />
              </section>
              <section className="settings-group" aria-label={SECTION_LABELS.privacy}>
                <h2>{SECTION_LABELS.privacy}</h2>
                <Privacy readOnly />
              </section>
              <section className="settings-group" aria-label={SECTION_LABELS.background}>
                <h2>{SECTION_LABELS.background}</h2>
                <Background />
              </section>
            </div>
          </div>
        </div>
      </div>
    </PageShell>
  );
}

const SETTING_ROW_SELECTORS = [
  "button.personality-link",
  "label.toggle-row",
  "label",
  "summary",
  ".chip-group",
  "form",
  "li",
  "dt",
  "h2",
  "h3",
  "p",
  // Whole cards last, so a jump prefers the heading or note it names.
  ".settings-group",
  ".card",
] as const;

const FOCUSABLE_SELECTOR =
  'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])';

function findSettingRow(
  container: HTMLElement,
  text: string,
): { highlight: HTMLElement; focusTarget: HTMLElement } | null {
  const needle = text.replace(/\s+/g, " ").trim().toLowerCase();
  if (!needle) return null;

  for (const selector of SETTING_ROW_SELECTORS) {
    const candidates = container.querySelectorAll<HTMLElement>(selector);
    for (const el of candidates) {
      // A loading note goes away, and would take the highlight and focus with it.
      if (el.matches(".settings-loading")) continue;
      const normalized = (el.textContent ?? "").replace(/\s+/g, " ").trim().toLowerCase();
      const aria = (el.getAttribute("aria-label") ?? "").replace(/\s+/g, " ").trim().toLowerCase();
      if (!normalized.includes(needle) && !aria.includes(needle)) continue;

      const highlight =
        selector === "label" ? (el.closest<HTMLElement>("form") ?? el) : el;
      // A card takes focus itself: on its first switch, a second Enter would flip it.
      const focusTarget = el.matches(".settings-group, .card")
        ? highlight
        : (el.querySelector<HTMLElement>(FOCUSABLE_SELECTOR) ??
          highlight.querySelector<HTMLElement>(FOCUSABLE_SELECTOR) ??
          highlight);
      if (focusTarget === highlight && !focusTarget.hasAttribute("tabindex") && !focusTarget.matches(FOCUSABLE_SELECTOR)) {
        focusTarget.tabIndex = -1;
      }
      return { highlight, focusTarget };
    }
  }
  return null;
}
