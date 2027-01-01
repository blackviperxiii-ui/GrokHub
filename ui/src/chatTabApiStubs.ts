// Safe defaults for Chat / App API exports in vitest mocks. Spread into every
// `vi.mock("./api", …)` (or `../../api`) that mounts `<Chat />`, `<App />`, or
// another host that keeps Chat mounted. Add new Chat/App-read exports here so
// one missing stub does not break dozens of files.

const emptyTab = { id: "", title: "", pinned: false, updated: 0, main: false };

/** Plain promise stubs — safe inside `vi.mock` factories (no vi.fn required). */
export function chatTabApiStubs() {
  return {
    listChatTabs: () => Promise.resolve([] as typeof emptyTab[]),
    listArchivedChats: () => Promise.resolve([] as typeof emptyTab[]),
    listDeletedChats: () => Promise.resolve([] as typeof emptyTab[]),
    chatTabSwitch: () => Promise.resolve({ ...emptyTab }),
    chatTabPin: () => Promise.resolve(false),
    chatTabSetSync: () => Promise.resolve({ ...emptyTab }),
    chatTabRename: () => Promise.resolve(),
    chatTabArchive: () => Promise.resolve({ ...emptyTab }),
    chatTabUnarchive: () => Promise.resolve({ ...emptyTab }),
    chatTabSoftDelete: () => Promise.resolve({ ...emptyTab }),
    chatTabRestoreDeleted: () => Promise.resolve({ ...emptyTab }),
    clearChat: () => Promise.resolve(null),
    // No provider: the composer shows no model selector.
    getAiModels: () => Promise.reject(new Error("no providers")),
    // No profile: the rail shows no avatar unless a suite gives one.
    getProfile: () => Promise.reject(new Error("no profile")),
    // No hub and no screenshot: the empty chat shows no device glance.
    getDeviceGlance: () => Promise.resolve(null),
    // Sentence autocomplete stays off in tests unless a suite turns it on.
    getBehavior: () =>
      Promise.resolve({
        closeToTray: true,
        behavior: {
          autocomplete: false,
          composerGlow: false,
          suggestions: true,
          sendReplyChips: false,
          quietStart: "",
          quietEnd: "",
          lane: "coding",
        },
      }),
    composerGhostSuggest: () => Promise.resolve(""),
    // The top bar's pills read these; a suite that cares mocks its own.
    getPersonalities: () => Promise.reject(new Error("not mocked")),
    getPrivacy: () => Promise.reject(new Error("not mocked")),
    // The helper strip above the composer: no helper runs unless a suite says so.
    getQueue: () => Promise.resolve({ todos: [], tasks: [] }),
    onTasksChanged: () => Promise.resolve(() => {}),
    steerTask: () => Promise.resolve({ todos: [], tasks: [] }),
    stopTask: () => Promise.resolve({ todos: [], tasks: [] }),
    // Settings → Account: off / missing command unless a suite turns it on.
    getPriorityServiceTier: () => Promise.reject("unknown command get_priority_service_tier"),
    setPriorityServiceTier: () => Promise.reject("unknown command set_priority_service_tier"),
    uiReady: () => Promise.resolve(),
    getHomeSlot: () => Promise.reject(new Error("get_home_slot not mocked")),
    nyxLook: () => Promise.resolve(null),
    nyxTiles: () => Promise.resolve({}),
    // Chat's shell-update strip: idle unless a suite drives a download.
    getShellUpdatePhase: () => Promise.resolve({ kind: "idle" as const }),
    onShellUpdateProgress: () => Promise.resolve(() => {}),
    installShellUpdate: () => Promise.resolve(),
    restartShellUpdate: () => Promise.resolve(),
    undoForgetMemoryRow: () => Promise.resolve({} as never),
    codeProjects: () => Promise.resolve({ bound: "", projects: [] }),
    onRemoteAlert: () => Promise.resolve(() => {}),
    setViewedChat: () => Promise.resolve(),
    setTrayUnread: () => Promise.resolve(),
    // Held follow-ups and Steer/Queue stay empty unless a suite drives them.
    loadHeldFollowups: () => Promise.resolve([] as string[]),
    saveHeldFollowups: () => Promise.resolve(),
    loadBusyMode: () => Promise.resolve("steer"),
    saveBusyMode: () => Promise.resolve(),
    noteTaskHandoff: () => Promise.resolve(),
    loadTaskHandoff: () => Promise.resolve(null),
    getWakeWord: () =>
      Promise.resolve({ phase: "off", listeningActive: false, voiceBusy: false, gameMuted: false }),
    wakeWordAct: () =>
      Promise.resolve({ phase: "off", listeningActive: false, voiceBusy: false, gameMuted: false }),
    // App + Chat hosts subscribe to fleet sync; DeferredAttachments lists pending blobs.
    onSyncApplied: () => Promise.resolve(() => {}),
    listChatDeferredAttachments: () => Promise.resolve([] as never[]),
    ensureChatAttachment: () => Promise.resolve("unavailableOffline" as const),
    // Learned → Details mounts PlaybookMismatchReview; empty unless a suite drives it.
    playbookMismatchSummary: () => Promise.resolve({ rows: [], total: 0, hasMore: false }),
  };
}
