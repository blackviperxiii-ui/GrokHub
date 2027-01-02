import { viewingReply, shouldNotifyReplyFinished } from "./features/chat/replyNotifications";
import {
  Activity,
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from "react";
import { errorText } from "./errorText";
import { PageBoundary } from "./features/page-boundary/PageBoundary";
import { openProjectPicker } from "./features/projects/ProjectChip";
import { keyLabel } from "./features/rail/keyLabel";
import { markCodeTabOpened } from "./features/fleet/detectedTools";
import { useDeveloperSettings } from "./features/fleet/useDeveloperSettings";
import { startPoll } from "./features/poll/startPoll";
import { answerPlanNudge, type PlanNudge } from "./features/plan-notice/api";
import { FREE_CLOUD_QUESTION, useFreeCloudNotice } from "./features/free-cloud/useFreeCloudNotice";
import {
  LOW_FILAMENT_QUESTION,
  useLowFilamentNotice,
} from "./features/print-lab/useLowFilamentNotice";
import {
  clearPairingNotice,
  ignorePending,
  pairPending,
  refreshPendingPairs,
  useChannelPairingNotices,
} from "./features/channel-pairing/pairingStore";
import { setLowFilamentPrefs } from "./features/print-lab/lowFilamentApi";
import { announceProviders } from "./features/openrouter/providersChanged";
import { usePlanNotice } from "./features/plan-notice/usePlanNotice";
import {
  CORE_ONLY,
  getCapabilities,
  getProfile,
  getNotificationStatus,
  getSettings,
  getWorkboard,
  haltDesktop,
  listChats,
  onAutomationRan,
  onChatEvent,
  setDnd,
  setTrayUnread,
  setViewedChat,
  onCompanionEvent,
  onHalt,
  onLocalEngineEvent,
  onRemoteAlert,
  onSkillInstallOffer,
  onSyncApplied,
  onUpdateAvailable,
  saveDockLayout,
  shareSchedulerClock,
  takeSkillInstallOffer,
  uiReady,
  undoForgetMemoryRow,
  WEB,
  workboardSweepUndo,
  type BoardSwept,
  type Capabilities,
  type DockLayout,
  type MemoryNotes,
  type Profile,
  type RemoteAlert,
  type Settings as ShellSettings,
  type SkillInstallPreview,
  setFreeCloud,
} from "./api";
import {
  NO_HUSH,
  toastAllowed,
  type NotifyHush,
  type NotifyPrefs,
} from "./features/notices/notifyDelivery";
import { SkillInstallConfirm } from "./SkillInstallConfirm";
import { onGameCompanionNotice } from "./gameSession";
import {
  cardsByChat,
  chatActivity,
  pruneActivity,
  routineFinished,
  routineStarted,
  type ActivityItem,
} from "./activity";
import { ActivityDock } from "./ActivityDock";
import { onCreativePicture } from "./features/creative-moments/api";
import { CreativeMomentsPrompt } from "./features/creative-moments/CreativeMoments";
import { ProactiveConversationBanner } from "./features/proactive-conversations/ProactiveConversations";
import { Automations, resultLine, type RunNotice } from "./Automations";
import { NoticeBell } from "./NoticeBell";
import { SyncStatusChip } from "./features/sync/SyncStatusChip";
import { ToastStack } from "./features/toasts/ToastStack";
import { printLabChat } from "./features/print-lab/chatStore";
import { listenToPrintLab } from "./features/print-lab/printLabEvents";
import { onPrintLabNotice, printNoticeEntry } from "./features/print-lab/printNotice";
import { onNoticeNavigate, type NavigateTarget } from "./features/notices/navigate";
import { onAutoResumeStopped } from "./autoResume";
import {
  appendClearedBatch,
  chatFrom,
  clearedMessage,
  loadNotices,
  markAllRead,
  markNoticeRead,
  markNoticeUnread,
  markSeen,
  pushNotice,
  pushUpdateNotice,
  removeNotice,
  pushToastOnly,
  restoreClearedBatches,
  saveNotices,
  spendAction,
  takeNotices,
  unreadCount,
  type Notice,
  type NoticeAction,
  type NoticeKind,
  type NoticeOptions,
  type Notices,
  type PendingClear,
} from "./notices";
import { Chat, newConversationId, type Prefill } from "./Chat";
import { dialogOpen } from "./chatKeys";
import { useChipRow } from "./Chips";
import { MicPrivacyIndicator } from "./MicPrivacyIndicator";
import { RecordIndicator } from "./RecordIndicator";
import { HALT_DONE, HALT_FAILED, HaltButton, HaltNote, haltShown, isHaltKey } from "./Halt";
import { COMPOSER_SLASH, NO_CHATS, NO_SOURCES, SAVED_CHATS, shellKeys, type CommandRunners, type PaletteAction } from "./features/rail/paletteShell";
import {
  loadRailPrefs,
  RAIL_PREFS_EVENT,
  saveRailPrefs,
  type RailPrefs,
  type RailSectionId,
} from "./railPrefs";
import { Shortcuts } from "./Shortcuts";
import type { Section } from "./sections";
import { useOverscroll } from "./rubberBand";
import { useHidingBar } from "./tabBar";
import { applyTheme } from "./theme";
import { inShell } from "./transport";
import { LOGO_MARK_URL, PRODUCT_NAME } from "./brand";
import { Rail } from "./Rail";
import { ChatLeft, ChatSide, ChatSnapshot } from "./ChatSide";
import { StatusPills } from "./StatusPills";
import {
  Dock,
  cleanLayout,
  cycleFocus,
  emptyLayout,
  focusPage,
  focusedPage,
  sameLayout,
} from "./Dock";
import {
  NON_DOCKABLE_VIEWS,
  VIEW_LABELS,
  VIEW_LOADERS,
  VIEW_ORDER,
  dockableViews,
  hasPage,
  isDockable,
  preloadViews,
  type View,
} from "./features/views/viewRegistry";
import { AutoNote, useAutoSetup } from "./features/first-run/autoSetupNote";
import { LocalSetupNote } from "./features/first-run/LocalSetupNote";
import { useLocalSetup } from "./features/first-run/useLocalSetup";
import { CloseDirtyPrompt } from "./features/unsaved/CloseDirtyPrompt";
import { WindowControls } from "./WindowControls";
import { Loading } from "./features/loading/Loading";
import { retryableLazy } from "./features/page-boundary/retryableLazy";
import { focusHomeAnchor, routeHomeDeepLink, type HomeDeepLink } from "./features/home-links/homeDeepLink";

const FirstRun = lazy(() => import("./features/first-run/FirstRun").then((m) => ({ default: m.FirstRun })));
const FirstRunV2 = lazy(() => import("./FirstRunV2").then((m) => ({ default: m.FirstRunV2 })));
const OnboardStage = lazy(() => import("./GetToKnowYou").then((m) => ({ default: m.OnboardStage })));
const loadPaletteModule = () => import("./Palette");
const Palette = lazy(() => loadPaletteModule().then((m) => ({ default: m.Palette })));

const Agents = retryableLazy(VIEW_LOADERS.agents);
const Connectors = retryableLazy(VIEW_LOADERS.connectors);
const Marketplace = retryableLazy(VIEW_LOADERS.marketplace);
const Devices = retryableLazy(VIEW_LOADERS.devices);
const Fleet = retryableLazy(VIEW_LOADERS.fleet);
const History = retryableLazy(VIEW_LOADERS.history);
const Home = retryableLazy(VIEW_LOADERS.home);
const Journal = retryableLazy(VIEW_LOADERS.journal);
const Library = retryableLazy(VIEW_LOADERS.library);
const Memory = retryableLazy(VIEW_LOADERS.memory);
const Mods = retryableLazy(VIEW_LOADERS.mods);
const PrintLab = retryableLazy(VIEW_LOADERS["print-lab"]);
const Objectives = retryableLazy(VIEW_LOADERS.objectives);
const Pulse = retryableLazy(VIEW_LOADERS.pulse);
const Skills = retryableLazy(VIEW_LOADERS.skills);
const Team = retryableLazy(VIEW_LOADERS.team);
const Settings = retryableLazy(VIEW_LOADERS.settings);
const Workboard = retryableLazy(VIEW_LOADERS.workboard);
const UpdatesDrivers = retryableLazy(VIEW_LOADERS.updates);

/** How often the window tells the scheduler its clock. */
const CLOCK_SHARE_MS = 5 * 60 * 1000;

/** How long the Clear Undo toast stays, matching Workboard Unlink. */
const CLEAR_UNDO_MS = 6_000;

type NoticeMore = Omit<NoticeOptions, "action" | "decline" | "from" | "durationMs">;
/** Background work that ended. Finished work earns a toast as well as the
 * bell; work that died is critical, so its toast waits to be dismissed. */
function ended(ok: boolean): NoticeMore {
  return ok ? { delivery: "toast+bell" } : { priority: "critical" };
}

/** A page that stays mounted once it has opened. Hidden, it keeps its state
 * (a half-typed form stays) and its effects stop; they run again when it
 * shows, so its lists reload. Reload is read-only: Connectors never closes
 * app-level MCP clients on hide or remount. */
function Page({ shown, children }: { shown: boolean; children: ReactNode }) {
  return (
    <Activity mode={shown ? "visible" : "hidden"}>
      <PageBoundary>{children}</PageBoundary>
    </Activity>
  );
}


/** How much of a run's reply its notification shows; Automations has the rest. */
export const NOTICE_CHARS = 200;

export function runNoticeText(run: RunNotice): string {
  const text = run.text.length > NOTICE_CHARS ? `${run.text.slice(0, NOTICE_CHARS).trimEnd()}…` : run.text;
  return `${run.name} ${run.ok ? "finished" : "failed"}${text ? `: ${text}` : ""}`;
}

/** A failed run also links straight to its log on Automations. */
export function runNoticeSecondary(run: RunNotice): NoticeAction | undefined {
  return run.ok ? undefined : { kind: "automations", label: "Open Automations" };
}

export function runNoticeAction(run: RunNotice): NoticeAction {
  return run.ok
    ? { kind: "draft", label: "Ask about it", text: `About the "${run.name}" automation run: ` }
    : {
        kind: "draft",
        label: "Find the cause",
        text: `The "${run.name}" automation failed: ${run.text}. What went wrong and how do I fix it?`,
      };
}

export function App() {
  const [nav, setNav] = useState<{
    view: View;
    before: View;
    dockView: View;
    opened: ReadonlySet<View>;
  }>(() => ({
    view: "home",
    before: "home",
    dockView: "chat",
    opened: new Set(["home"]),
  }));
  const view = nav.view;
  const before = nav.before;
  const setView = useCallback((next: View) => {
    setNav((now) => {
      const opened = now.opened.has(next) ? now.opened : new Set(now.opened).add(next);
      const nextBefore = next !== "settings" ? next : now.before;
      const dockView = isDockable(next) ? next : now.dockView;
      if (
        now.view === next &&
        now.opened === opened &&
        now.before === nextBefore &&
        now.dockView === dockView
      ) {
        return now;
      }
      return { view: next, before: nextBefore, dockView, opened };
    });
  }, []);
  const [prefill, setPrefill] = useState<Prefill>();
  // A browser is the web app from its first render: it must not run a
  // desktop-only step (the last chat, say) while its capabilities load.
  const [caps, setCaps] = useState<Capabilities>(() => (inShell() ? CORE_ONLY : WEB));
  const [capsLoaded, setCapsLoaded] = useState(() => !inShell());
  const dev = useDeveloperSettings(!caps.remote && Boolean(caps.code), view);
  // The palette (Ctrl+K, Command).
  const [palette, setPalette] = useState<false | "all">(false);
  const [printLabJump, setPrintLabJump] = useState<{
    tab: "viewport" | "printers";
    modelPath?: string;
    libraryModel?: string;
    /** The printer a notification named. */
    printer?: string;
    n: number;
  }>({ tab: "viewport", n: 0 });
  const openPrintLab = useCallback(
    (tab: "viewport" | "printers", modelPath?: string, printer?: string) => {
      setPrintLabJump((now) => ({ tab, modelPath, printer, n: now.n + 1 }));
      if (hasPage(caps, "print-lab")) setView("print-lab");
    },
    [caps, setView],
  );
  const [railPrefs, setRailPrefs] = useState<RailPrefs>(() => loadRailPrefs());
  const setRail = useCallback((next: RailPrefs) => {
    setRailPrefs(next);
    saveRailPrefs(next);
  }, []);
  const setRailPin = useCallback(
    (page: View, on: boolean) => {
      const pinned = on
        ? railPrefs.pinned.includes(page)
          ? railPrefs.pinned
          : [...railPrefs.pinned, page]
        : railPrefs.pinned.filter((v) => v !== page);
      setRail({ ...railPrefs, pinned });
    },
    [railPrefs, setRail],
  );
  const toggleRailSection = useCallback(
    (id: RailSectionId) => {
      const collapsed = railPrefs.collapsed.includes(id)
        ? railPrefs.collapsed.filter((s) => s !== id)
        : [...railPrefs.collapsed, id];
      setRail({ ...railPrefs, collapsed });
    },
    [railPrefs, setRail],
  );
  useEffect(() => {
    function onPrefs(event: Event) {
      const detail = (event as CustomEvent<RailPrefs>).detail;
      if (detail) setRailPrefs(detail);
    }
    window.addEventListener(RAIL_PREFS_EVENT, onPrefs);
    return () => window.removeEventListener(RAIL_PREFS_EVENT, onPrefs);
  }, []);
  const [sheet, setSheet] = useState(false);
  const paletteChips = useChipRow({ surface: "palette", active: palette === "all" });
  const [signedOut, setSignedOut] = useState(false);
  const [memoryFocus, setMemoryFocus] = useState<{ n: number }>();
  const [goTo, setGoTo] = useState<{ section: Section; n: number; model?: string; targetText?: string }>();
  const [channelsFocus, setChannelsFocus] = useState(0);
  const [notices, setNotices] = useState<Notices>(loadNotices);
  const [noticeOpen, setNoticeOpen] = useState(false);
  const [notifyPrefs, setNotifyPrefs] = useState<NotifyPrefs>({
    notifications: true,
    notifyImportant: false,
    dnd: false,
    notifyReplies: true,
    notifyPrintLab: true,
    notifyAutomations: true,
    notifyUpdates: true,
    notifyProactive: true,
    printCriticalAlerts: true,
  });
  const [notifyHush, setNotifyHush] = useState<NotifyHush>(NO_HUSH);
  const [settingsLoaded, setSettingsLoaded] = useState(false);
  const [hushLoaded, setHushLoaded] = useState(false);
  const hushReady = capsLoaded && settingsLoaded && (!caps.notifications || hushLoaded);
  const [activityOpen, setActivityOpen] = useState(false);
  const [notifPerm, setNotifPerm] = useState<NotificationPermission>(() =>
    typeof Notification !== "undefined" ? Notification.permission : "denied",
  );
  const [open, setOpen] = useState<{ id: string; n: number }>();
  /** The chat History deleted last, and every chat it has deleted: Delete all
   * reports its chats in one tick, so one id would lose all but the last. */
  const [deleted, setDeleted] = useState<{ id: string; ids: string[]; n: number }>();
  const [skillInstall, setSkillInstall] = useState<SkillInstallPreview | null>(null);
  const [activity, setActivity] = useState<Record<string, ActivityItem>>({});
  // Which work card each chat works, from the Workboard's last load.
  const [cardChats, setCardChats] = useState<Record<string, string>>({});
  const [openCard, setOpenCard] = useState<{ id: string; n: number }>();
  const [pulseFocus, setPulseFocus] = useState<{ id: string; n: number }>();
  const stopAnchor = useRef<(() => void) | null>(null);
  useEffect(() => () => stopAnchor.current?.(), []);
  const [desktopOn, setDesktopOn] = useState(false);
  /** The rail's avatar; null until read, or when it can't be. */
  const [profile, setProfile] = useState<Profile | null>(null);
  const [haltNote, setHaltNote] = useState<string>();
  const auto = useAutoSetup();
  const helper = useLocalSetup({
    enabled: Boolean(caps.autoSetup && caps.localAi),
    firstRun: auto.reply?.firstRun === true,
  });
  // Halt is the computer's own: phones and the web app have no desktop control.
  const canHalt = caps.desktopControl && !caps.remote;
  /** No system title bar: the top bar drags the window and holds its buttons. */
  const drags = Boolean(caps.windowControls) && !caps.remote;
  const busy = Object.values(activity).some((item) => item.status === "running" || item.status === "waiting");
  // The conversation the window last heard from, for when Chat hasn't said which is open.
  const [openChat, setOpenChat] = useState<string>();
  const [chatSession, setChatSession] = useState<string>();
  const [chatLaunch, setChatLaunch] = useState<"loading" | "start">();
  const noteChatSession = useCallback((id: string, launch?: "loading" | "start") => {
    setChatSession(id);
    setChatLaunch(launch);
  }, []);
  // The chat Home, Objectives and Running now follow: the one open in Chat.
  const followedChat = (chatLaunch === "loading" ? undefined : chatSession) ?? openChat;
  // On the start chat Home keeps its default scope, which the app resolves to
  // that same chat, so the saved Home page shows at once on launch.
  const homeChat = chatLaunch ? undefined : followedChat;
  // Settings → Behavior → Dockable panels: off, the pages render as they
  // always have; on (desktop shell only), they sit in the dock's panes.
  const [dockPanels, setDockPanels] = useState(false);
  const [dockLayout, setDockLayout] = useState<DockLayout>(emptyLayout);
  const dockOn = dockPanels && inShell() && !caps.remote;
  // Derived layout & opened set: keeps the focused pane synced to the active
  // dockable page and ensures every mounted dock tab is marked opened.
  const syncedDockLayout = dockOn
    ? focusPage(cleanLayout(dockLayout, dockableViews(caps)), nav.dockView)
    : dockLayout;
  // A dock pane can show Chat without holding the focused tab; a full-page
  // non-dockable view hides the whole dock. The last event is not the viewed chat.
  const chatShown = dockOn
    ? isDockable(view) && syncedDockLayout.panes.some((pane) => pane.tabs[pane.active] === "chat")
    : view === "chat";
  const drawerChat = useSyncExternalStore(printLabChat.subscribe, printLabChat.shownChat);
  const viewedChat = chatShown ? chatSession : view === "print-lab" ? drawerChat : undefined;
  const viewedChatRef = useRef<string | undefined>(undefined);
  const remoteRef = useRef(Boolean(caps.remote));
  useLayoutEffect(() => {
    viewedChatRef.current = viewedChat;
    remoteRef.current = Boolean(caps.remote);
    if (inShell() && !caps.remote) void setViewedChat(viewedChat ?? null).catch(() => {});
  }, [viewedChat, caps.remote]);
  const opened = (() => {
    if (!dockOn) return nav.opened;
    const tabs = syncedDockLayout.panes.flatMap((pane) => pane.tabs) as View[];
    if (tabs.every((tab) => nav.opened.has(tab))) return nav.opened;
    return new Set([...nav.opened, ...tabs]);
  })();
  // A screen recording or an audio check is running: the bar holding its
  // clock and Stop stays on screen in a narrow window too.
  const [recLive, setRecLive] = useState(false);
  const [memoryRestored, setMemoryRestored] = useState<{ notes: MemoryNotes; n: number } | null>(null);
  const barAway = useHidingBar(palette !== false || (canHalt && recLive));
  useOverscroll();
  const homeUndoRef = useRef<Map<string, () => void>>(new Map());
  const homeUndoSeqRef = useRef(0);
  /** Bell clears waiting to offer one combined Undo toast once the panel closes. */
  const clearUndoPending = useRef<PendingClear | null>(null);
  /** An Undo toast that left the screen can no longer be pressed. */
  const forgetHomeUndo = useCallback((gone: Notice) => {
    if (gone.action?.kind === "undoHomeTriage") homeUndoRef.current.delete(gone.action.id);
  }, []);
  /** Something worth keeping: it goes in the bell, with a toast when it matters. */
  const notify = useCallback(
    (kind: NoticeKind, text: string, action?: NoticeAction, from?: string, more?: NoticeMore) => {
      setNotices((now) => pushNotice(now, kind, text, Date.now(), { action, from, ...more }));
    },
    [],
  );
  /** The echo of the user's own click: a toast, never in the bell. */
  const toast = useCallback((kind: NoticeKind, text: string, action?: NoticeAction, from?: string, durationMs?: number) => {
    setNotices((now) => pushToastOnly(now, kind, text, Date.now(), { action, from, durationMs }));
  }, []);
  // A paired browser keeps nothing in its storage: the bell there lasts the visit.
  useEffect(() => {
    if (!caps.remote) saveNotices(notices);
  }, [notices, caps.remote]);
  // The tray's tooltip shows the same number as the bell.
  const unread = unreadCount(notices);
  const hasTray = inShell() && caps.tray && !caps.remote;
  useEffect(() => {
    if (hasTray) void setTrayUnread(unread).catch(() => {});
  }, [unread, hasTray]);
  usePlanNotice(
    inShell() && !caps.remote,
    useCallback((nudge: PlanNudge) => {
      const details: NoticeAction = { kind: "planDetails", label: nudge.primary };
      const mute: NoticeAction = { kind: "planMute", label: nudge.secondary };
      setNotices((now) =>
        pushNotice(now, "info", nudge.title, Date.now(), {
          action: details,
          decline: mute,
          from: "Your plan",
          category: "system",
          dedupKey: "plan-nudge",
          once: true,
        }),
      );
    }, []),
  );
  useFreeCloudNotice(
    inShell() && !caps.remote,
    useCallback(() => {
      const yes: NoticeAction = { kind: "freeCloudYes", label: "Yes" };
      const no: NoticeAction = { kind: "freeCloudNo", label: "No" };
      setNotices((now) =>
        pushNotice(now, "info", FREE_CLOUD_QUESTION, Date.now(), {
          action: yes,
          decline: no,
          from: "AI models",
          category: "system",
          dedupKey: "free-cloud",
          once: true,
        }),
      );
    }, []),
  );
  useLowFilamentNotice(
    inShell() && Boolean(caps.printLab) && !caps.remote,
    useCallback(() => {
      const yes: NoticeAction = { kind: "lowFilamentYes", label: "Yes" };
      const no: NoticeAction = { kind: "lowFilamentNo", label: "No" };
      setNotices((now) =>
        pushNotice(now, "info", LOW_FILAMENT_QUESTION, Date.now(), {
          action: yes,
          decline: no,
          from: "Print Lab",
          category: "printLab",
          dedupKey: "print-lab-low-filament",
          once: true,
        }),
      );
    }, []),
  );
  useChannelPairingNotices(inShell() && !caps.remote, setNotices, hushReady);
  /** Something happened in a chat: the entry names the chat and opens it. */
  const notifyChat = useCallback(
    (kind: NoticeKind, conversationId: string, words: (name: string) => string, label: string) => {
      // A side answer (`<chat>~side-<n>`) belongs to its chat.
      const id = conversationId.split("~side-")[0];
      const post = (title?: string) => {
        const name = title?.trim();
        notify(kind, words(name ? `"${name}"` : "your chat"), { kind: "chat", label, id }, chatFrom(name), {
          ...ended(kind !== "error"),
          category: "chat",
        });
      };
      listChats().then(
        (rows) => post(rows.find((row) => row.id === id)?.title),
        () => post(),
      );
    },
    [notify],
  );
  /** An automation run ended: its result, with a one-tap follow-up. */
  const notifyRun = useCallback(
    (run: RunNotice) =>
      notify(run.ok ? "success" : "error", runNoticeText(run), runNoticeAction(run), "Automations", {
        ...ended(run.ok),
        secondary: runNoticeSecondary(run),
        category: "automations",
      }),
    [notify],
  );
  // A Workboard tidy, read at start and whenever the Workboard loads.
  const swept = useRef<number>(undefined);
  const noteSweep = useCallback(
    (sweep: BoardSwept | null) => {
      if (
        !sweep ||
        typeof sweep.at !== "number" ||
        typeof sweep.text !== "string" ||
        sweep.text.trim().length === 0 ||
        swept.current === sweep.at
      ) {
        return;
      }
      swept.current = sweep.at;
      notify("info", sweep.text, { kind: "undoSweep", label: "Undo" }, "Workboard", {
        dedupKey: `sweep:${sweep.at}`,
        once: true,
        category: "workboard",
      });
    },
    [notify],
  );
  useEffect(() => {
    const idle = window.requestIdleCallback;
    if (idle) {
      const handle = idle(preloadViews, { timeout: 3000 });
      return () => window.cancelIdleCallback(handle);
    }
    const timer = window.setTimeout(preloadViews, 1500);
    return () => window.clearTimeout(timer);
  }, []);
  useEffect(() => {
    getCapabilities()
      .catch(() => CORE_ONLY)
      .then((next) => {
        setCaps(next);
        setCapsLoaded(true);
      });
    const applyNotify = (s: ShellSettings) => {
      setNotifyPrefs({
        notifications: s.notifications,
        notifyImportant: s.notifyImportant,
        dnd: s.dnd,
        notifyReplies: s.notifyReplies,
        notifyPrintLab: s.notifyPrintLab,
        notifyAutomations: s.notifyAutomations,
        notifyUpdates: s.notifyUpdates,
        notifyProactive: s.notifyProactive,
        printCriticalAlerts: s.printCriticalAlerts,
      });
      if (typeof s.dnd === "boolean") {
        setNotifyHush((now) => ({ ...now, dnd: s.dnd === true }));
      }
    };
    getSettings().then(
      (s) => {
        applyTheme(s.theme);
        setDockPanels(s.dockPanels ?? false);
        if (s.dockLayout) setDockLayout(s.dockLayout);
        applyNotify(s);
        if (!dropped) setSettingsLoaded(true);
      },
      () => {
        if (!dropped) setSettingsLoaded(true);
      },
    );
    // A local read, so a chat's dock item can open its work card.
    getWorkboard().then(
      (board) => {
        setCardChats(cardsByChat(board));
        noteSweep(board.swept);
      },
      () => {},
    );
    let stopSync: (() => void) | undefined;
    let dropped = false;
    void onSyncApplied((applied) => {
      if (!applied.prefs) return;
      getSettings().then(
        (s) => {
          applyTheme(s.theme);
          setDockPanels(s.dockPanels ?? false);
          if (s.dockLayout) setDockLayout(s.dockLayout);
          applyNotify(s);
        },
        () => {},
      );
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stopSync = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stopSync?.();
    };
  }, [noteSweep]);
  // Settings may have turned desktop control on or off; read it again when
  // the view changes (leaving Settings included).
  useEffect(() => {
    if (!canHalt) return;
    getSettings().then(
      (s) => {
        setDesktopOn(s.desktopControl);
        setNotifyPrefs({
          notifications: s.notifications,
          notifyImportant: s.notifyImportant,
          dnd: s.dnd,
          notifyReplies: s.notifyReplies,
          notifyPrintLab: s.notifyPrintLab,
          notifyAutomations: s.notifyAutomations,
          notifyUpdates: s.notifyUpdates,
          notifyProactive: s.notifyProactive,
          printCriticalAlerts: s.printCriticalAlerts,
        });
        if (typeof s.dnd === "boolean") {
          setNotifyHush((now) => ({ ...now, dnd: s.dnd === true }));
        }
      },
      () => {},
    );
  }, [canHalt, view]);
  // Quiet Hours / gaming can start or end without a restart; keep the Bell
  // muted mark and toast gate in sync.
  useEffect(() => {
    if (!caps.notifications || caps.remote) return;
    let alive = true;
    const read = () =>
      getNotificationStatus().then(
        (status) => {
          if (!alive) return;
          if (status && typeof status.dnd === "boolean") {
            setNotifyHush({
              dnd: status.dnd,
              quiet: Boolean(status.quiet),
              gaming: Boolean(status.gaming),
            });
            setNotifyPrefs((now) => (now.dnd === status.dnd ? now : { ...now, dnd: status.dnd }));
          }
          setHushLoaded(true);
        },
        () => {
          if (alive) setHushLoaded(true);
        },
      );
    void read();
    const stop = startPoll(() => void read(), { intervalMs: 30_000 });
    return () => {
      alive = false;
      stop();
    };
  }, [caps.notifications, caps.remote]);
  // Read the name and picture again with each view, as above; Settings and
  // Get to know you also hand over a change the moment it lands.
  const readProfile = useCallback(() => {
    getProfile().then(setProfile, () => setProfile(null));
  }, []);
  useEffect(readProfile, [readProfile, view]);
  // The tray's Halt and Super+Shift+Esc land here too.
  useEffect(() => {
    if (!canHalt) return;
    let stop: (() => void) | undefined;
    let dropped = false;
    void onHalt(() => setHaltNote(HALT_DONE)).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, [canHalt]);
  // loadout://skill/install deep links: pending offer + live event.
  useEffect(() => {
    if (!inShell()) return;
    let stop: (() => void) | undefined;
    let dropped = false;
    void takeSkillInstallOffer().then(
      (preview) => {
        if (!dropped && preview) setSkillInstall(preview);
      },
      () => {},
    );
    void onSkillInstallOffer((preview) => setSkillInstall(preview)).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, []);
  // The palette's Sign in row follows the key and the Grok sign-in, which
  // Settings may have added.
  useEffect(() => {
    if (palette === "all") getSettings().then((s) => setSignedOut(!s.hasApiKey && !s.signedIn && !s.providerReady), () => {});
  }, [palette]);
  // Print Lab hears nothing while its page is hidden, so its events are kept here.
  const printLabHere = inShell() && caps.printLab && !caps.remote;
  useEffect(() => (printLabHere ? listenToPrintLab() : undefined), [printLabHere]);
  // The Activity Dock follows every chat turn, whichever view is open.
  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    void onChatEvent((envelope) => {
      setOpenChat(envelope.conversationId);
      const { event, conversationId: id } = envelope;
      const focused = document.hasFocus() && !document.hidden;
      // Remote clients receive completion alerts over their dedicated stream.
      // A local bell is for real work that finished while the chat was not visible.
      if (!remoteRef.current && shouldNotifyReplyFinished(event, focused, viewedChatRef.current, id))
        notifyChat("success", id, (name) => `Reply finished in ${name}`, "Open chat");
      else if (!focused && event.kind === "error")
        notifyChat("error", id, (name) => `Reply failed in ${name}: ${event.message}`, "Open chat");
      setActivity((now) => {
        const key = `chat:${envelope.conversationId}`;
        const next = chatActivity(now[key], envelope, Date.now());
        if (next === now[key]) return now;
        const copy = pruneActivity({ ...now }, Date.now());
        if (next) copy[key] = next;
        else delete copy[key];
        return copy;
      });
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, [notifyChat]);
  useEffect(() => {
    performance.mark?.("app_mounted");
  }, []);
  // A new update, the local engine finishing or failing, and a Workboard
  // tidy land in the bell, whichever page is open.
  useEffect(() => {
    const stops: (() => void)[] = [];
    let dropped = false;
    const keep = (unlisten: () => void) => {
      if (dropped) unlisten();
      else stops.push(unlisten);
    };
    const updateReady = onUpdateAvailable((update) => {
      const version = update.available;
      if (version) setNotices((now) => pushUpdateNotice(now, version, Date.now()));
    }).then(keep);
    let downloading = false;
    const engineReady = onLocalEngineEvent((event) => {
      if (event.error) {
        downloading = false;
        notify(
          "error",
          `Local AI: ${event.error}`,
          { kind: "settings", label: "Open Local AI", section: "localAi" },
          "Settings › Local AI",
          { ...ended(false), category: "system" },
        );
      } else if (event.state === "downloading") {
        downloading = true;
      } else if (event.state === "ready" && downloading) {
        downloading = false;
        notify(
          "success",
          event.message ?? "Local AI is ready.",
          { kind: "settings", label: "Open Local AI", section: "localAi" },
          "Settings › Local AI",
          { ...ended(true), category: "system" },
        );
      }
    }).then(keep);
    void Promise.all([updateReady, engineReady]).then(() => {
      if (!dropped) void uiReady?.("app_mounted", Math.round(performance.now()))?.catch(() => {});
    });
    return () => {
      dropped = true;
      for (const stop of stops) stop();
    };
  }, [notify]);
  const halt = useCallback(() => {
    haltDesktop().then(
      () => setHaltNote(HALT_DONE),
      (err) => setHaltNote(`${HALT_FAILED} ${errorText(err)}`),
    );
  }, []);
  // The shell's scheduler fires jobs at local times, so it needs this
  // window's clock; again every few minutes for daylight saving.
  useEffect(() => {
    const share = () => void shareSchedulerClock().catch(() => {});
    share();
    return startPoll(share, { intervalMs: CLOCK_SHARE_MS });
  }, []);
  // A companion's wake opens a new chat; what it heard is sent in the open one.
  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    void onCompanionEvent((event) => {
      if (event.kind === "heard") {
        if (!event.text.trim()) return;
        setPrefill((now) => ({ text: event.text, n: (now?.n ?? 0) + 1, send: true }));
      } else {
        setPrefill((now) => ({ text: "", n: (now?.n ?? 0) + 1, conversationId: newConversationId() }));
        notify("info", `${event.name} woke this app.`, { kind: "chat", label: "Open chat" }, "Devices", {
          priority: "low",
          category: "system",
        });
      }
      setView("chat");
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, [notify, setView]);
  // An auto-resume stopped for the day: the card waits in Blocked, and the
  // bell says so.
  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    void onAutoResumeStopped(({ text }) =>
      notify("info", text, { kind: "workboard", label: "Open Workboard" }, "Workboard", { category: "workboard" }),
    ).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, [notify]);
  // A Creative Moments picture landed in a chat that isn't on screen.
  useEffect(
    () =>
      onCreativePicture(({ conversationId: id }) => {
        if (remoteRef.current || viewedChatRef.current === id) return;
        const action: NoticeAction = { kind: "chat", label: "Open picture", id };
        notify("info", `${PRODUCT_NAME} shared a new picture with you.`, action, "Creative Moments", { category: "chat" });
      }),
    [notify],
  );
  // A game launch companion ping went out: the bell keeps the same line.
  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    void onGameCompanionNotice((line) =>
      notify("info", line, { kind: "pulse", label: "Open Pulse" }, "Pulse", { priority: "low", category: "system" }),
    ).then(
      (unlisten) => {
        if (dropped) unlisten();
        else stop = unlisten;
      },
      () => {},
    );
    return () => {
      dropped = true;
      stop?.();
    };
  }, [notify]);
  // A Print Lab alert (a printer poll's, or the vision failure guard's): the
  // bell and a toast, with one press to the printer. The desktop sends the OS
  // notification itself.
  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    void onPrintLabNotice((alert) => {
      const entry = printNoticeEntry(alert);
      notify(entry.kind, entry.text, entry.action, "Print Lab", entry.extras);
    }).then(
      (unlisten) => {
        if (dropped) unlisten();
        else stop = unlisten;
      },
      () => {},
    );
    return () => {
      dropped = true;
      stop?.();
    };
  }, [notify]);
  // A clicked desktop notification: the window is already up, and this opens
  // the chat, printer or page the notification was about.
  const followTarget = useRef<(target: NavigateTarget) => void>(() => {});
  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    void onNoticeNavigate((target) => followTarget.current(target)).then(
      (unlisten) => {
        if (dropped) unlisten();
        else stop = unlisten;
      },
      () => {},
    );
    return () => {
      dropped = true;
      stop?.();
    };
  }, []);
  // A scheduled run ended: the bell keeps the result and the Activity Dock
  // shows it for a while.
  useEffect(() => {
    let stop: (() => void) | undefined;
    let dropped = false;
    void onAutomationRan(({ id, name, result }) => {
      const run: RunNotice = { id, name, ok: !result.error, text: resultLine(result) };
      notifyRun(run);
      setActivity((now) => {
        const item = routineStarted(id, name, Date.now());
        return {
          ...pruneActivity(now, Date.now()),
          [`run:${id}`]: routineFinished(item, run.ok, run.text, Date.now()),
        };
      });
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, [notifyRun]);
  // Alerts the host sends its web app. The desktop hears the same events
  // first-hand, so here they would only repeat what the bell already holds.
  useEffect(() => {
    if (!caps.remote) return;
    let dropped = false;
    let stop: (() => void) | undefined;
    void onRemoteAlert((alert: RemoteAlert) => {
      if (dropped) return;
      if (alert.kind === "run_done" && alert.conversationId &&
          viewingReply(document.hasFocus() && !document.hidden, viewedChatRef.current, alert.conversationId))
        return;
      const action = alert.conversationId
        ? { kind: "chat" as const, label: "Open chat", id: alert.conversationId }
        : undefined;
      notify(
        alert.kind === "run_error" ? "error" : alert.kind === "needs_you" ? "info" : "success",
        alert.body,
        action,
        alert.title,
        {
          ...(alert.kind === "needs_you" ? { priority: "high" } : ended(alert.kind !== "run_error")),
          category: "chat",
        },
      );
      if (
        typeof Notification !== "undefined" &&
        Notification.permission === "granted"
      ) {
        const targetUrl = alert.url || "/";
        if (typeof navigator !== "undefined" && "serviceWorker" in navigator) {
          void navigator.serviceWorker.ready
            .then((reg) =>
              reg.showNotification(alert.title, {
                body: alert.body,
                tag: alert.id,
                data: { url: targetUrl, conversationId: alert.conversationId },
              }),
            )
            .catch(() => {
              new Notification(alert.title, { body: alert.body, tag: alert.id });
            });
        } else {
          new Notification(alert.title, { body: alert.body, tag: alert.id });
        }
      }
    }).then((unlisten) => {
      if (dropped) unlisten();
      else stop = unlisten;
    }).catch(() => {});
    return () => {
      dropped = true;
      stop?.();
    };
  }, [caps.remote, notify]);
  /** A fresh conversation, as the chat's own New chat button starts. */
  const newChat = useCallback(() => {
    setPrefill((now) => ({ text: "", n: (now?.n ?? 0) + 1, conversationId: newConversationId() }));
    setView("chat");
  }, [setView]);
  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (canHalt && isHaltKey(event)) {
        event.preventDefault();
        halt();
        return;
      }
      if (!(event.ctrlKey || event.metaKey) || event.altKey) return;
      const key = event.key.toLowerCase();
      if (key === "k") {
        if (
          palette !== "all" &&
          (skillInstall || Boolean(caps.autoSetup && auto.reply?.firstRun) || (dialogOpen() && !sheet))
        ) {
          return;
        }
        event.preventDefault();
        setSheet(false);
        setPalette((open) => (open === "all" ? false : "all"));
      } else if (key === "n" || key === "," || key === "/") {
        const blockedByOtherModal =
          Boolean(skillInstall) ||
          Boolean(caps.autoSetup && auto.reply?.firstRun) ||
          (dialogOpen() && palette !== "all" && !sheet);
        if (blockedByOtherModal || (sheet && key !== "/")) return;
        event.preventDefault();
        setPalette(false);
        if (key === "n") newChat();
        else if (key === ",") setView("settings");
        else setSheet((open) => !open);
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [canHalt, halt, newChat, setView, palette, sheet, skillInstall, caps.autoSetup, auto.reply?.firstRun]);
  // The dock switch lives in Settings, so it can only have changed while
  // Settings was open: re-read it on the way out.
  const viewBefore = useRef(view);
  useEffect(() => {
    const was = viewBefore.current;
    viewBefore.current = view;
    if (was !== "settings" || view === "settings") return;
    getSettings().then(
      (s) => setDockPanels(s.dockPanels ?? false),
      () => {},
    );
  }, [view]);
  // The layout is kept in shell.json as it changes, like the cabin kept its.
  const lastSavedDockLayout = useRef<DockLayout | null>(null);
  useEffect(() => {
    if (!dockOn || !capsLoaded) {
      if (!dockOn) lastSavedDockLayout.current = null;
      return;
    }
    if (lastSavedDockLayout.current && sameLayout(lastSavedDockLayout.current, syncedDockLayout)) {
      return;
    }
    lastSavedDockLayout.current = syncedDockLayout;
    void saveDockLayout(syncedDockLayout).catch(() => {});
  }, [dockOn, capsLoaded, syncedDockLayout]);
  // F6 walks pane focus, Shift+F6 back.
  useEffect(() => {
    if (!dockOn) return;
    function onF6(event: KeyboardEvent) {
      if (event.key !== "F6") return;
      event.preventDefault();
      const next = cycleFocus(syncedDockLayout, event.shiftKey ? -1 : 1);
      if (next === syncedDockLayout) return;
      setDockLayout(next);
      const page = focusedPage(next);
      if (page) setView(page);
    }
    window.addEventListener("keydown", onF6);
    return () => window.removeEventListener("keydown", onF6);
  }, [dockOn, syncedDockLayout, setView]);

  /** A page a tile, a chip or the chat asks for: opened only if this app has
   * it (`hasPage`). Whether it opened, so `/hub` can say when it did not. */
  function openView(next: View): boolean {
    const here = hasPage(caps, next);
    if (here) setView(next);
    return here;
  }

  /** A task the person typed and ran on another page: Chat opens and sends it. */
  function askNow(
    text: string,
    plan?: import("./api").SendChatPlanCtx,
    opts?: { typed?: boolean },
  ) {
    setPrefill((now) => ({
      text,
      n: (now?.n ?? 0) + 1,
      send: true,
      typed: opts?.typed,
      planOrigin: plan?.planOrigin,
      planTrigger: plan?.planTrigger,
    }));
    setView("chat");
  }

  /** Resume on Workboard or Home: the resume block goes once, as the resume turn's input. */
  function sendResumed({ prompt, conversationId }: { prompt: string; conversationId: string }) {
    setPrefill((now) => ({ text: prompt, n: (now?.n ?? 0) + 1, send: true, conversationId }));
    setView("chat");
  }

  /** Queue → Run: Chat opens in the job's chat and sends its prompt as a
   * normal turn (the cabin's `start_queued_job`). */
  function runQueued(prompt: string, threadId: string) {
    setPrefill((now) => ({ text: prompt, n: (now?.n ?? 0) + 1, send: true, ...(threadId ? { conversationId: threadId } : {}) }));
    setView("chat");
  }

  /** Text for the chat box; with `conversationId`, in that chat (a Pulse card's own). */
  function ask(text: string, conversationId?: string) {
    setPrefill((now) => ({ text, n: (now?.n ?? 0) + 1, ...(conversationId ? { conversationId } : {}) }));
    setView("chat");
  }

  /** A Team card's Chat: the start of a message in the box, ready to type on. */
  function messageAgent(text: string) {
    setPrefill((now) => ({ text, n: (now?.n ?? 0) + 1, focus: true }));
    setView("chat");
  }

  // The palette's commands this shell can run; the others have no row yet.
  const runners: CommandRunners = {
    "new-chat": newChat,
    code: () => {
      markCodeTabOpened();
      setView("chat");
      openProjectPicker();
    },
    halt,
    "sign-in": () => run({ kind: "settings", section: "account" }),
    shortcuts: () => setSheet(true),
  };

  /** A saved chat, opened in Chat as History opens one. The web app has no
   * History, so there it switches to the browser's own chat. */
  function openSaved(id: string) {
    // Chat can't draw a turn it didn't start, and an approval may wait in this one.
    if (printLabChat.owns(id)) {
      printLabChat.setOpen(true);
      setView("print-lab");
      return;
    }
    if (caps.remote) setPrefill((now) => ({ text: "", n: (now?.n ?? 0) + 1, conversationId: id }));
    else setOpen((now) => ({ id, n: (now?.n ?? 0) + 1 }));
    setView("chat");
  }

  function run(action: PaletteAction) {
    if (action.kind === "view") setView(action.view);
    else if (action.kind === "ask") ask(action.text);
    else if (action.kind === "command") runners[action.id]?.();
    else if (action.kind === "chat") openSaved(action.id);
    else {
      setGoTo((now) => ({ section: action.section, n: (now?.n ?? 0) + 1, targetText: action.targetText }));
      setView("settings");
    }
  }
  function openHomeLink(link: HomeDeepLink) {
    stopAnchor.current?.();
    stopAnchor.current = null;
    setPulseFocus(undefined);
    routeHomeDeepLink(link, {
      openView,
      openSaved,
      newChat,
      focusPulse: (id) => setPulseFocus((now) => ({ id, n: (now?.n ?? 0) + 1 })),
      openPrintLab,
      openWorkboard: (id) => setOpenCard((now) => ({ id, n: (now?.n ?? 0) + 1 })),
      openSettings: (section, targetText) => run({ kind: "settings", section, targetText }),
      focusAnchor: (tab, id) => {
        // Wait for the destination to render before looking for its item.
        const timer = window.setTimeout(() => {
          stopAnchor.current = focusHomeAnchor(tab, id);
        }, 0);
        stopAnchor.current = () => window.clearTimeout(timer);
      },
    });
  }

  /** A Pulse model card's Open in Settings: Local AI, on that model. */
  function openModel(id: string) {
    setGoTo((now) => ({ section: "localAi", n: (now?.n ?? 0) + 1, model: id }));
    setView("settings");
  }
  function answerPlan(picked: Notice, primary: boolean) {
    setNotices((now) => removeNotice(now, picked.id));
    // A lost answer is harmless: the shell already waits 30 days to ask again.
    answerPlanNudge(primary).catch(() => {});
  }
  /** × on a bell entry. Waving away the plan question is its Not now, as in Clear all. */
  function dismissNotice(picked: Notice) {
    if (picked.decline?.kind === "planMute") answerPlan(picked, false);
    else setNotices((now) => removeNotice(now, picked.id));
  }
  /** Clear all, or Clear these under a filter: the named entries go, and an
   * Undo toast (the Workboard Unlink pattern) can put them back. Waving away
   * the plan question is still its Not now, and that answer is not undone. */
  function clearBell(ids: number[]) {
    const asked = notices.items.find((n) => n.decline?.kind === "planMute" && ids.includes(n.id));
    if (asked) answerPlan(asked, false);
    const { next, taken, watermark } = takeNotices(notices, ids);
    setNotices(next);
    const back = taken.filter((t) => t.notice.id !== asked?.id);
    if (back.length === 0) return;
    const all = notices.items.every((n) => n.toastOnly || ids.includes(n.id));
    clearUndoPending.current = appendClearedBatch(
      clearUndoPending.current,
      { taken: back, watermark, removed: taken.length },
      all,
    );
  }
  // The Undo toast waits for the panel to close: while the bell is open the
  // toast stack stays quiet, so a toast raised then would never be seen.
  useEffect(() => {
    if (noticeOpen) return;
    const pending = clearUndoPending.current;
    if (!pending) return;
    clearUndoPending.current = null;
    const id = `clear:${++homeUndoSeqRef.current}`;
    homeUndoRef.current.set(id, () => setNotices((now) => restoreClearedBatches(now, pending.batches)));
    toast("info", clearedMessage(pending), { kind: "undoHomeTriage", label: "Undo", id }, "Notifications", CLEAR_UNDO_MS);
  }, [noticeOpen, toast]);
  /** Opens what a bell button or a clicked desktop notification points at. A
   * page this build doesn't have leaves the view where it is. */
  function openAndFocusChannels() {
    setChannelsFocus((n) => n + 1);
    openView("connectors");
  }
  function openTarget(target: NavigateTarget | { kind: "chat" } | { kind: "printLab"; printer?: string }) {
    if (target.kind === "chat") {
      if ("id" in target && target.id) openSaved(target.id);
      else setView("chat");
    }
    else if (target.kind === "printLab") openPrintLab("printers", undefined, target.printer || undefined);
    else if (target.kind === "automations") openView("automations");
    else if (target.kind === "workboard") openView("workboard");
    else if (target.kind === "channels") openAndFocusChannels();
    else openView("pulse");
  }
  useEffect(() => {
    followTarget.current = openTarget;
  });
  function noticeAction(picked: Notice, action: NoticeAction) {
    // Used from the bell or from its toast, an entry is read.
    setNotices((now) => markNoticeRead(spendAction(now, picked.id), picked.id));
    if (action.kind === "draft") ask(action.text);
    else if (action.kind === "channels") {
      setNoticeOpen(false);
      openAndFocusChannels();
    }
    else if (action.kind === "channelPair" || action.kind === "channelIgnore") {
      const id = action.id;
      const run = action.kind === "channelPair" ? pairPending(id) : ignorePending(id);
      void run.then(
        () => {
          setNotices((now) => clearPairingNotice(now, id));
          void refreshPendingPairs();
        },
        (err) => {
          const text = err instanceof Error ? err.message : String(err);
          notify(
            "error",
            text.toLowerCase().includes("expired")
              ? "This pairing request expired. Ask the sender to message again."
              : `Pairing update failed: ${errorText(err)}`,
            undefined,
            "Phone and chat apps",
            { category: "system" },
          );
          void refreshPendingPairs();
        },
      );
    }
    else if (
      action.kind === "chat" ||
      action.kind === "printLab" ||
      action.kind === "automations" ||
      action.kind === "workboard" ||
      action.kind === "pulse"
    )
      openTarget(action);
    else if (action.kind === "settings") run({ kind: "settings", section: action.section });
    else if (action.kind === "planDetails") {
      answerPlan(picked, true);
      run({ kind: "settings", section: "account", targetText: "Your plan" });
    }
    else if (action.kind === "planMute") answerPlan(picked, false);
    else if (action.kind === "freeCloudYes" || action.kind === "freeCloudNo") {
      setNotices((now) => removeNotice(now, picked.id));
      setFreeCloud(action.kind === "freeCloudYes").then(announceProviders, (err) =>
        notify("error", `Free cloud models weren't changed: ${errorText(err)}`, undefined, "AI models", { category: "system" }),
      );
    }
    else if (action.kind === "lowFilamentYes" || action.kind === "lowFilamentNo") {
      setNotices((now) => removeNotice(now, picked.id));
      setLowFilamentPrefs(action.kind === "lowFilamentYes").catch((err) =>
        notify(
          "error",
          `Low-filament heads-ups weren't changed: ${errorText(err)}`,
          undefined,
          "Print Lab",
          { category: "printLab" },
        ),
      );
    }
    else if (action.kind === "undoHomeTriage") {
      const undo = homeUndoRef.current.get(action.id);
      if (undo) {
        homeUndoRef.current.delete(action.id);
        undo();
      }
    }
    else if (action.kind === "undoForget") {
      undoForgetMemoryRow(action.id).then(
        (restored) => {
          setMemoryRestored((now) => ({ notes: restored, n: (now?.n ?? 0) + 1 }));
          toast("success", "Restored to Personal.", undefined, "Personal");
        },
        (err) => toast("error", `Undo didn't go through: ${errorText(err)}`, undefined, "Personal"),
      );
    }
    else
      workboardSweepUndo().then(
        () => toast("success", "Put the archived cards back in Todo.", undefined, "Workboard"),
        (err) => toast("error", `Undo didn't go through: ${errorText(err)}`, undefined, "Workboard"),
      );
  }
  /** One page's node, mounted only once it has opened and this platform has
   * it. `shown` is whether it is the page on screen; `active` (the plain-div
   * pages only) is whether it holds the window's focus — in the dock a
   * visible page in an unfocused pane is shown but not active. The plain
   * stack passes both as `view === name`; a dock pane passes shown and its
   * own focus. */
  function pageNode(name: View, shown: boolean, active: boolean = shown): ReactNode {
    switch (name) {
      case "chat":
        // Chat and Automations are not in <Activity>: hidden there, their
        // listeners would stop and a reply landing meanwhile would be lost.
        return (
          <div key="chat" hidden={!shown}>
            <PageBoundary shown={shown}>
              <Chat
                onOpenSettings={() => setView("settings")}
                onSignIn={() => run({ kind: "settings", section: "account" })}
                onOpenView={openView}
                onOpenPrintLab={
                  caps.printLab && !caps.remote ? () => openPrintLab("printers") : undefined
                }
                onOpenSection={(section) =>
                  // `/plugins` lands on the Marketplace, where plugins moved from Labs.
                  section === "labs" && openView("marketplace") ? undefined : run({ kind: "settings", section })
                }
                onOpenPalette={() => setPalette("all")}
                prefill={prefill}
                open={open}
                deleted={deleted}
                onConversation={noteChatSession}
                active={active}
                remote={Boolean(caps.remote)}
                grokSignIn={Boolean(caps.grokSignIn)}
                side={
                  <ChatSide
                    active={active}
                    conversationId={chatSession}
                    pulse={Boolean(caps.pulse)}
                    remote={Boolean(caps.remote)}
                    onOpen={openView}
                  />
                }
                left={
                  <ChatLeft
                    active={active}
                    conversationId={chatSession}
                    onOpen={openView}
                    onOpenChat={openSaved}
                  />
                }
                snapshot={<ChatSnapshot active={active} onOpen={openView} />}
                tuned={auto.reply}
              />
            </PageBoundary>
          </div>
        );
      case "automations":
        return (
          <div key="automations" hidden={!shown}>
            <PageBoundary shown={shown}>
              <Automations
                active={active}
                onStarted={(id, name) =>
                  setActivity((now) => ({
                    ...pruneActivity(now, Date.now()),
                    [`run:${id}`]: routineStarted(id, name, Date.now()),
                  }))
                }
                onFinished={(run) => {
                  notifyRun(run);
                  setActivity((now) => {
                    const key = `run:${run.id}`;
                    const item = now[key] ?? routineStarted(run.id, run.name, Date.now());
                    return {
                      ...pruneActivity(now, Date.now()),
                      [key]: routineFinished(item, run.ok, run.text, Date.now()),
                    };
                  });
                }}
              />
            </PageBoundary>
          </div>
        );
      case "home":
        return opened.has("home") ? (
          <Page key="home" shown={shown}>
            <Home
              conversationId={homeChat}
              remote={Boolean(caps.remote)}
              onOpen={openView}
              onOpenChat={openSaved}
              onDeepLink={openHomeLink}
              printLab={Boolean(caps.printLab && !caps.remote)}
              onAsk={ask}
              onAskNow={askNow}
              onResumeRun={sendResumed}
              onSettings={(section, failure) => {
                if (failure) notify("error", failure, undefined, "Home", { category: "system" });
                run({ kind: "settings", section });
              }}
              onOpenChannels={openAndFocusChannels}
              activity={Object.values(activity)}
              onUndoToast={(message, onUndo, durationMs) => {
                const id = `home:${++homeUndoSeqRef.current}`;
                homeUndoRef.current.set(id, onUndo);
                toast("info", message, { kind: "undoHomeTriage", label: "Undo", id }, "Home", durationMs);
              }}
              onErrorToast={(message) => notify("error", message, undefined, "Home", { category: "system" })}
              onClickFailed={(message) => toast("error", message, undefined, "Home")}
            />
          </Page>
        ) : null;
      case "objectives":
        return opened.has("objectives") ? (
          <Page key="objectives" shown={shown}>
            <Objectives
              conversationId={followedChat}
              remote={Boolean(caps.remote)}
              onOpenChat={openSaved}
              onHome={() => setView("home")}
              onAsk={ask}
            />
          </Page>
        ) : null;
      case "pulse":
        return opened.has("pulse") && caps.pulse ? (
          <Page key="pulse" shown={shown}>
            <Pulse
              focus={pulseFocus}
              onRun={ask}
              onOpenInterests={() => run({ kind: "settings", section: "pulse" })}
              onOpenPersonal={() => setView("memory")}
              onOpenModel={caps.localAi ? openModel : undefined}
              onOpenPrintLab={
                caps.printLab && !caps.remote
                  ? (libraryModel) => {
                      setPrintLabJump((now) => ({ tab: "viewport", libraryModel, n: now.n + 1 }));
                      setView("print-lab");
                    }
                  : undefined
              }
              remote={Boolean(caps.remote)}
            />
          </Page>
        ) : null;
      case "workboard":
        return opened.has("workboard") ? (
          <Page key="workboard" shown={shown}>
            <Workboard
              onWork={ask}
              resumable={!caps.remote}
              openCard={openCard}
              onCards={setCardChats}
              onSwept={noteSweep}
              onOpenChat={(id) => {
                openSaved(id);
                setView("chat");
              }}
              onResume={sendResumed}
              onUndoToast={(message, onUndo, durationMs) => {
                const id = `workboard:${++homeUndoSeqRef.current}`;
                homeUndoRef.current.set(id, onUndo);
                toast("info", message, { kind: "undoHomeTriage", label: "Undo", id }, "Workboard", durationMs);
              }}
            />
          </Page>
        ) : null;
      case "journal":
        return opened.has("journal") && !caps.remote ? (
          <Page key="journal" shown={shown}>
            <Journal
              onMission={({ prompt, conversationId }) => {
                setPrefill((now) => ({ text: prompt, n: (now?.n ?? 0) + 1, conversationId }));
                setView("chat");
              }}
              onOpenChat={openSaved}
            />
          </Page>
        ) : null;
      case "team":
        return opened.has("team") && !caps.remote ? (
          <Page key="team" shown={shown}>
            <Team
              shown={shown}
              onChat={messageAgent}
              onOpenDevices={hasPage(caps, "devices") ? () => setView("devices") : undefined}
            />
          </Page>
        ) : null;
      case "history":
        return opened.has("history") && !caps.remote ? (
          <Page key="history" shown={shown}>
            <History
              onOpen={openSaved}
              onDeleted={(id) =>
                setDeleted((now) => ({ id, ids: [...(now?.ids ?? []), id], n: (now?.n ?? 0) + 1 }))
              }
            />
          </Page>
        ) : null;
      case "memory":
        return opened.has("memory") ? (
          <Page key="memory" shown={shown}>
            <Memory
              soulFocus={memoryFocus}
              onOpenGrowth={caps.remote ? undefined : () => run({ kind: "settings", section: "privacy", targetText: "What Nyx Learned & Growth" })}
              onForget={(id, text) =>
                toast("info", `Forgot "${text}"`, { kind: "undoForget", label: "Undo", id }, "Personal")
              }
              restored={memoryRestored}
            />
          </Page>
        ) : null;
      case "skills":
        return opened.has("skills") ? (
          <Page key="skills" shown={shown}>
            <Skills onUse={ask} onOpenConnectors={() => setView("connectors")} remote={Boolean(caps.remote)} />
          </Page>
        ) : null;
      case "connectors":
        return opened.has("connectors") ? (
          <Page key="connectors" shown={shown}>
            <Connectors remote={Boolean(caps.remote)} focusChannels={channelsFocus} />
          </Page>
        ) : null;
      case "marketplace":
        return opened.has("marketplace") && caps.plugins ? (
          <Page key="marketplace" shown={shown}>
            <Marketplace onUse={ask} remote={Boolean(caps.remote)} />
          </Page>
        ) : null;
      case "updates":
        return opened.has("updates") && !caps.remote ? (
          <Page key="updates" shown={shown}>
            <UpdatesDrivers />
          </Page>
        ) : null;
      case "library":
        return opened.has("library") && caps.library ? (
          <Page key="library" shown={shown}>
            <Library
              onOpenChat={openSaved}
              onAsk={ask}
              onOpenPrintLab={
                caps.printLab && !caps.remote
                  ? (path) => openPrintLab("viewport", path)
                  : undefined
              }
            />
          </Page>
        ) : null;
      case "mods":
        return opened.has("mods") && caps.mods && !caps.remote ? (
          <Page key="mods" shown={shown}>
            <Mods />
          </Page>
        ) : null;
      case "print-lab":
        return opened.has("print-lab") && caps.printLab && !caps.remote ? (
          <Page key="print-lab" shown={shown}>
            <PrintLab
              key={printLabJump.n}
              startTab={printLabJump.tab}
              focusPrinter={printLabJump.printer}
              importPath={printLabJump.modelPath}
              initialModel={printLabJump.libraryModel}
              onOpenChat={openSaved}
            />
          </Page>
        ) : null;
      case "settings":
        return opened.has("settings") ? (
          <Page key="settings" shown={shown}>
            <Settings
              caps={caps}
              shown={shown}
              goTo={goTo}
              onClose={() => setView(before)}
              backTo={VIEW_LABELS[before]}
              onProfile={setProfile}
              onToast={toast}
              onOpenStore={() => setView("skills")}
              onOpenSoul={() => { setMemoryFocus((now) => ({ n: (now?.n ?? 0) + 1 })); setView("memory"); }}
              onOpenPersonal={() => setView("memory")}
              onOpenGrowth={() => run({ kind: "settings", section: "privacy", targetText: "What Nyx Learned & Growth" })}
            />
          </Page>
        ) : null;
      case "devices":
        return opened.has("devices") && caps.webAccess && !caps.remote ? (
          <Page key="devices" shown={shown}>
            <Devices
              shown={shown}
              onOpenWebAccess={() => run({ kind: "settings", section: "webAccess" })}
              onRun={(text) => askNow(text, undefined, { typed: true })}
            />
          </Page>
        ) : null;
      case "fleet":
        return opened.has("fleet") && caps.webAccess && !caps.remote ? (
          <Page key="fleet" shown={shown}>
            <Fleet
              shown={shown}
              onOpenDevices={hasPage(caps, "devices") ? () => setView("devices") : undefined}
            />
          </Page>
        ) : null;
      case "agents":
        return opened.has("agents") ? (
          <Page key="agents" shown={shown}>
            <Agents
              conversationId={followedChat}
              onOpenChat={() => setView("chat")}
              onRun={(prompt, threadId) => runQueued(prompt, threadId)}
            />
          </Page>
        ) : null;
    }
  }
  const modalOpen =
    palette === "all" ||
    sheet ||
    Boolean(skillInstall) ||
    Boolean(caps.autoSetup && auto.reply?.firstRun);
  // Nothing floats over an open dialog, the bell's menu or the Activity list.
  const floatsHidden = modalOpen || noticeOpen || activityOpen;

  return (
    <div className={barAway ? "app bar-away" : "app"}>
      <div data-app-root className="app-root">
        <a className="skip-link" href="#main">
          Skip to content
        </a>
        <header className="topbar" {...(drags ? { "data-tauri-drag-region": "" } : {})}>
          <div className="brand-mark" {...(drags ? { "data-tauri-drag-region": "deep" } : {})}>
            <img src={LOGO_MARK_URL} alt="" width={22} height={22} />
            <span>{PRODUCT_NAME}</span>
          </div>
          <div className="topbar-fill" {...(drags ? { "data-tauri-drag-region": "" } : {})} />
          <StatusPills
            remote={Boolean(caps.remote)}
            refresh={`${view === "settings"}:${busy}`}
            onSettings={(section) => run({ kind: "settings", section })}
          />
          <SyncStatusChip
            remote={Boolean(caps.remote)}
            onOpenDevices={() => setView("devices")}
          />
          {canHalt && haltShown(desktopOn, busy) && <HaltButton onHalt={halt} />}
          <ActivityDock
            items={Object.values(activity)}
            onOpenChat={(chat) => (printLabChat.owns(chat) ? openSaved(chat) : setView("chat"))}
            onOpenAutomations={() => setView("automations")}
            cardFor={(chat) => cardChats[chat]}
            onOpenCard={(id) => {
              setOpenCard((now) => ({ id, n: (now?.n ?? 0) + 1 }));
              setView("workboard");
            }}
            onOpenChange={setActivityOpen}
          />
          {canHalt && (
            <MicPrivacyIndicator
              onOpenSettings={() => run({ kind: "settings", section: "localAi" })}
            />
          )}
          {canHalt && (
            <RecordIndicator
              onEvent={(event) =>
                notify(
                  event.ok ? "success" : "error",
                  event.text,
                  event.chat ? { kind: "chat", label: "Open report", id: event.chat } : undefined,
                  event.kind === "audio" ? "Audio check" : "Screen recording",
                  { ...(event.ok ? ended(true) : {}), category: "system" },
                )
              }
              onLive={setRecLive}
            />
          )}
          {caps.remote && notifPerm === "default" && (
            <button
              type="button"
              className="quiet alerts-enable"
              onClick={() => {
                if (typeof Notification === "undefined") return;
                void Notification.requestPermission().then(setNotifPerm);
              }}
            >
              Enable alerts
            </button>
          )}
          <NoticeBell
            notices={notices}
            onSeen={(ids) => setNotices((now) => markSeen(now, ids))}
            onOpenChange={setNoticeOpen}
            onRead={(id) => setNotices((now) => markNoticeRead(now, id))}
            onUnread={(id) => setNotices((now) => markNoticeUnread(now, id))}
            onMarkAllRead={() => setNotices(markAllRead)}
            onDismiss={dismissNotice}
            onClear={clearBell}
            onAction={noticeAction}
            dnd={notifyPrefs.dnd === true}
            hushActive={notifyHush.quiet || notifyHush.gaming}
            onDndChange={(on) => {
              setNotifyPrefs((now) => ({ ...now, dnd: on }));
              setNotifyHush((now) => ({ ...now, dnd: on }));
              void setDnd(on).then(
                (s) => {
                  setNotifyPrefs((now) => ({ ...now, dnd: s.dnd === true }));
                  setNotifyHush((now) => ({ ...now, dnd: s.dnd === true }));
                },
                () => {
                  setNotifyPrefs((now) => ({ ...now, dnd: !on }));
                  setNotifyHush((now) => ({ ...now, dnd: !on }));
                },
              );
            }}
          />
          <button
            type="button"
            className="palette-open"
            aria-label="Command"
            title={`Command palette (${keyLabel("Ctrl+K")})`}
            onPointerEnter={() => {
              void loadPaletteModule();
            }}
            onFocus={() => {
              void loadPaletteModule();
            }}
            onClick={() => setPalette("all")}
          >
            <span>Command</span>
            <kbd className="palette-key-hint" aria-hidden="true">
              {keyLabel("Ctrl+K")}
            </kbd>
          </button>
          {drags && <WindowControls />}
        </header>
        <div className="app-body">
          <Rail
            caps={caps}
            view={view}
            pinned={railPrefs.pinned}
            collapsed={railPrefs.collapsed}
            onOpen={setView}
            onPin={setRailPin}
            onToggleSection={toggleRailSection}
            profile={profile}
            // The web app's Settings has no Account page: the avatar only shows there.
            onProfile={caps.remote ? undefined : () => run({ kind: "settings", section: "account" })}
          />
          <main id="main" className="views" tabIndex={-1}>
            {haltNote && <HaltNote text={haltNote} onDismiss={() => setHaltNote(undefined)} />}
            {caps.autoSetup && caps.localAi && !auto.reply?.firstRun && (
              <LocalSetupNote phase={helper.phase} onStop={helper.stop} onResume={helper.resume} onClose={helper.dismiss} />
            )}
            {caps.autoSetup && auto.note && !auto.reply?.firstRun && (
              <AutoNote note={auto.note} act={auto.act} onClose={auto.closeNote} />
            )}
            {/* Chat and Automations stay mounted so a reply or a Run now in flight
                is not lost when another tab opens. */}
            {dockOn ? (
              <>
                {/* Pages the dock does not hold still take the whole area; the
                    dock stays mounted underneath, so Chat never unmounts. */}
                <div hidden={isDockable(view)}>
                  {NON_DOCKABLE_VIEWS.map((name) => pageNode(name, view === name))}
                </div>
                <div hidden={!isDockable(view)}>
                  <Dock
                    layout={syncedDockLayout}
                    onLayout={setDockLayout}
                    onFocusPage={setView}
                    renderPage={(page, active) => pageNode(page, true, active)}
                  />
                </div>
              </>
            ) : (
              VIEW_ORDER.map((name) => pageNode(name, view === name))
            )}
          </main>
        </div>
      </div>
          {caps.autoSetup && auto.reply?.firstRun && (
            <Suspense fallback={<Loading />}>
              <FirstRun
                reply={auto.reply}
                act={auto.act}
                onClose={auto.closeFirstRun}
                helperSize={helper.size}
                onGetStarted={helper.begin}
              />
            </Suspense>
          )}
          {caps.autoSetup && (
            <Suspense fallback={null}>
              <OnboardStage after={auto.reply !== null && !auto.reply.firstRun} auto={false} onSaved={readProfile} />
            </Suspense>
          )}
          {caps.autoSetup && (
            <Suspense fallback={<Loading />}>
              <FirstRunV2
                after={auto.reply !== null && !auto.reply.firstRun}
                auto={false}
                onAsk={askNow}
                onOpenLocalAi={caps.localAi ? () => run({ kind: "settings", section: "localAi" }) : undefined}
              />
            </Suspense>
          )}
      {palette === "all" && (
        <Suspense fallback={null}>
          <Palette
            caps={caps}
            sources={{
              ...NO_SOURCES,
              runners,
              signedOut,
              chats: caps.remote ? NO_CHATS : SAVED_CHATS,
              slash: COMPOSER_SLASH,
              chips: paletteChips.chips,
              onChip: paletteChips.picked,
              showDeveloper: dev.visible,
            }}
            onPick={run}
            onClose={() => setPalette(false)}
          />
        </Suspense>
      )}
      {sheet && (
        <Shortcuts
          keys={[
            ...shellKeys(caps, runners),
            ...(dockOn
              ? [
                  { keys: "F6", action: "Next pane" },
                  { keys: "Shift+F6", action: "Previous pane" },
                ]
              : []),
          ]}
          onClose={() => setSheet(false)}
        />
      )}
      {skillInstall && (
        <SkillInstallConfirm
          preview={skillInstall}
          onDone={(note) => {
            setSkillInstall(null);
            setView("skills");
            toast("success", note);
          }}
          onCancel={() => setSkillInstall(null)}
        />
      )}
      <CloseDirtyPrompt />
      {!caps.remote && (
        <>
          <ProactiveConversationBanner onOpen={openSaved} openedId={open?.id} suppressed={floatsHidden} />
          <CreativeMomentsPrompt suppressed={floatsHidden} />
        </>
      )}
      <ToastStack
        notices={notices}
        onAction={noticeAction}
        onDismiss={forgetHomeUndo}
        suppressed={modalOpen || activityOpen}
        bellOpen={noticeOpen}
        allowToast={(n) => toastAllowed(n, notifyPrefs, notifyHush)}
        ready={hushReady}
      />
    </div>
  );
}
