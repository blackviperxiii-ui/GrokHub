// Stubbed Tauri internals for the screenshot / color-share harness.
// Injected before the app boots so `inShell()` is true and every `invoke`
// resolves from fixtures (no real desktop).

import { SHOT_THUMB, WORKFLOW_PIPES, WORKFLOW_TEMPLATES, plainBoard, workflowBoard } from "./workflow-board.mjs";

/** Stable fake settings the Appearance and top bar read. */
export function settings(theme = "ops-dark") {
  return {
    closeToTray: true,
    hasApiKey: true,
    signedIn: { name: "user", email: null },
    workspace: "",
    workspacePath: "/home/user/GrokHub",
    approvals: "ask",
    desktopControl: false,
    theme,
    version: "3.5.0",
    summonHotkey: false,
    notifications: true,
    planNote: null,
  };
}

/** Caps that show Chat, Home, Pulse, Code and Settings (no first-run). */
export function capabilities() {
  return {
    desktopControl: true,
    pulse: true,
    localAi: true,
    tray: true,
    webAccess: true,
    plugins: true,
    grokSignIn: true,
    autostart: true,
    summonHotkey: true,
    notifications: true,
    voice: true,
    library: true,
    remote: false,
    autoSetup: false,
    code: true,
    mods: true,
    printLab: true,
    windowControls: true,
  };
}

const slicerEngine = (id, name, source, offeredVersion, over = {}) => ({
  id, name, licence: "AGPL-3.0", sourceUrl: `https://github.com/${source}`, default: false, offeredVersion,
  canInstall: true, origin: null, path: null, version: null, size: null, health: null, refusal: null, update: false,
  customPath: null, customMissing: false, job: null, ...over,
});
const healthy = (version) => ({ ok: true, version, detail: null });
const SLICER_ENGINES = [
  slicerEngine("orca-slicer", "OrcaSlicer", "OrcaSlicer/OrcaSlicer", "2.5.4", {
    default: true, origin: "managed", path: "/home/user/.config/nyx-agent/bin/orcaslicer/orca-slicer", version: "2.4.0",
    size: 201_214_456, health: healthy("2.4.0"), update: true,
  }),
  slicerEngine("creality-print", "Creality Print", "CrealityOfficial/CrealityPrint", "7.3.3"),
  slicerEngine("prusa-slicer", "PrusaSlicer", "prusa3d/PrusaSlicer", null, {
    origin: "found", path: "/var/lib/flatpak/exports/bin/com.prusa3d.PrusaSlicer", version: "2.9.8", health: healthy("2.9.8"),
  }),
  slicerEngine("bambu-studio", "Bambu Studio", "bambulab/BambuStudio", "02.09.02.65", {
    origin: "found", path: "/home/user/Applications/Bambu_Studio_ubuntu-24.04.AppImage", version: "02.08.00.50",
    size: 188_743_680, health: { ok: false, version: null, detail: "error while loading shared libraries: libwebkit2gtk-4.1.so.0" },
  }),
  slicerEngine("cura-engine", "CuraEngine", "Ultimaker/CuraEngine", "5.14.1"),
];

const BEHAVIOR = {
  closeToTray: true,
  behavior: {
    autocomplete: false,
    composerGlow: false,
    suggestions: true,
    sendReplyChips: false,
    quietStart: "",
    quietEnd: "",
    dailyTokenBudget: 0,
    pauseOverBudget: false,
    lane: "coding",
  },
  budgets: [
    { value: 0, label: "Off" },
    { value: 1000000, label: "1.0M tokens a day" },
  ],
};

const EMPTY_BOARD = {
  columns: [],
  cards: [],
  swept: null,
  archived: [],
};

const EMPTY_PULSE = {
  feed: [
    {
      id: "shot-post",
      source: "pulse:writer",
      title: "Screenshot harness post",
      summary: "A fixed Pulse card so the screen is not empty.",
      because: "",
      icon: "🚀",
      why: "Harness fixture.",
      images: [],
      createdAt: Date.now() - 60_000,
      ago: "1m ago",
      link: "",
      model: "",
      loved: false,
    },
    {
      id: "shot-post-2",
      source: "pulse:writer",
      title: "Season patch: your main got a buff",
      summary: "Faster reload and a smaller recoil kick.",
      because: "",
      icon: "🎮",
      why: "Harness fixture.",
      images: [],
      createdAt: Date.now() - 3 * 3_600_000,
      ago: "3h ago",
      link: "",
      model: "",
      loved: true,
    },
  ],
  ideas: [],
};

const EMPTY_TRANSCRIPT = {
  id: "shot-chat",
  title: "Hangout",
  lines: [
    { role: "user", text: "hey" },
    { role: "assistant", text: "Hello from the screenshot harness." },
  ],
  earlier: 0,
};

const EMPTY_TAB = { id: "shot-chat", title: "Hangout", pinned: false, updated: 0, main: false };
const SECOND_TAB = { id: "shot-chat-2", title: "Fan curve", pinned: false, updated: 0, main: false };

/** Composer and Home chip row: three starter chips, ids as the app gives them (Code drops these), two plain and the one primary. */
const QUICK_CHIPS = [
  { id: "seed-weekend", label: "Plan my weekend", value: "Plan my weekend", action: "ask", hint: "", primary: false },
  { id: "seed-roast", label: "Roast my build", value: "Roast my build", action: "ask", hint: "", primary: false },
  { id: "seed-stutter", label: "Fix my stutter", value: "Fix my stutter", action: "ask", hint: "", primary: true },
];

// The Code agent's own row (the `code` chip surface).
const CODE_CHIPS = [
  { id: "seed-code-tests", label: "Run the tests", value: "Run the tests and tell me what fails.", action: "ask", hint: "", primary: false },
  { id: "seed-code-explain", label: "Explain this repo", value: "Explain what this repo does and how it is laid out.", action: "ask", hint: "", primary: false },
  { id: "seed-code-bug", label: "Find a bug to fix", value: "Find a likely bug in this repo and propose a fix.", action: "ask", hint: "", primary: false },
];

const XP = {
  level: 14,
  title: "Grinder",
  xp: 2340,
  nextLevelXp: 2600,
  frac: 0.78,
  today: 110,
  week: { days: [true, true, false, true, false, false, false], today: 3, active: 3, target: 4, inARow: 5, played: 7, freezes: 1 },
};

function homeView(over) {
  return {
    state: "ready",
    tag: null,
    text: { big: "", caption: "", detail: null, tone: "normal" },
    rows: [],
    progress: null,
    buttons: [],
    tap: null,
    updatedMs: null,
    ...over,
  };
}

/** What Home's Command Center reads: a full set of zones, so layout checks
 * measure the real page and not its error card. */
const HOME_CENTER = {
  version: 1,
  updatedAtMs: 1_750_000_000_000,
  stale: false,
  payload: {
    needsAttention: {
      total: 3,
      counts: { decisions: 1, workboard: 1, openLoops: 0, helperQuestions: 0, printerAlerts: 1 },
      items: [
        {
          id: "decision_inbox:1",
          source: "decision_inbox",
          title: "Allow file write",
          detail: "Approval waiting",
          severity: "normal",
          targetView: "chat",
          targetId: "shot-chat",
          createdAtMs: null,
          actions: [
            { id: "allow", label: "Allow", kind: "approve", risk: "confirm" },
            { id: "deny", label: "Deny", kind: "deny", risk: "low" },
          ],
        },
        {
          id: "printer_alert:1",
          source: "printer_alert",
          title: "Printer filament runout",
          detail: "42% done",
          severity: "high",
          targetView: "print-lab",
          targetId: "printer-1",
          createdAtMs: 1_750_000_000_000,
          actions: [{ id: "dismiss", label: "Dismiss", kind: "dismiss", risk: "low" }],
        },
        {
          id: "workboard:1",
          source: "workboard",
          title: "Deploy check paused",
          detail: "Paused",
          severity: "normal",
          targetView: "chat",
          targetId: "shot-chat",
          createdAtMs: 1_750_000_000_000,
          actions: [{ id: "resume", label: "Resume run", kind: "resume", risk: "low" }],
        },
      ],
    },
    live: { activeCount: 0, printers: [], bgRuns: { liveCount: 0, jobs: [] }, routines: [] },
    whatsNew: {
      items: ["new", "updated", "idea", "new"].map((badge, i) => ({
        id: `news-${i}`,
        badge,
        source: badge === "idea" ? "idea" : "pulse",
        title: `Example update ${i + 1}`,
        summary: "A short summary that takes up to two lines in its card before it is cut off.",
        ago: `${i + 1}h ago`,
        targetView: "pulse",
        targetId: null,
        risk: "low",
      })),
      pulsePosts: [],
      ideas: [],
      appUpdate: {
        version: "1.0.0",
        channel: "beta",
        updatable: true,
        phase: "idle",
        targetVersion: null,
        downloadPct: null,
        note: null,
        checkFailed: null,
      },
      updatesTile: { headline: "Up to date", caption: "", detail: null, tone: "normal", checked: true, waitingCount: 0 },
      modelDrops: [],
    },
    quickActions: ["New chat", "Run tune-up", "Open Workboard", "Check updates"].map((label, i) => ({
      id: `quick-${i}`,
      label,
      description: "",
      targetView: "chat",
      targetId: null,
      actionKind: "nav",
      risk: "low",
      badgeCount: null,
      enabled: true,
    })),
  },
};

/** One busy K2 Plus with four CFS slots, a Halot, a small ledger and a few
 * models, so layout checks measure Print Lab with its panels filled. */
const num = (min, max, unit = "", whole = false) => ({ type: "number", min, max, whole, unit });
const pick = (...values) => ({ type: "choice", choices: values.map((value) => ({ value, label: value })) });
const PRINT_LAB_SETTINGS = [
  ["quality", "Quality & Layers", [["layerHeight", "Layer height", num(0.05, 0.6, "mm")], ["ironing", "Ironing", pick("none", "top")]]],
  ["strength", "Strength & Infill", [["walls", "Walls", num(1, 20, "", true)], ["infill", "Infill", num(0, 100, "%")], ["infillPattern", "Infill pattern", pick("gyroid", "grid", "cubic")]]],
  ["supports", "Supports & Bed Adhesion", [["supports", "Supports", { type: "toggle" }], ["supportStyle", "Support style", pick("normal", "tree", "organic")], ["brimType", "Brim", pick("none", "outer", "ears")]]],
  ["surface", "Surface & Seams", [["seam", "Seam position", pick("aligned", "back", "random")]]],
  ["speed", "Speed & Anti-Stringing", [["outerWallSpeed", "Outer wall speed", num(5, 1000, "mm/s")], ["retraction", "Retraction", num(0, 10, "mm")]]],
  ["temperature", "Temperatures & Cooling", [["nozzleTemp", "Nozzle temperature", num(150, 350, "°C", true)], ["bedTemp", "Bed temperature", num(0, 120, "°C", true)], ["chamberTemp", "Chamber temperature", num(0, 60, "°C", true)]]],
  ["fit", "Dimensional Fit", [["holeGrowth", "Hole growth", num(-1, 1, "mm")]]],
  ["multicolor", "Multicolor & Waste", [["primeTower", "Prime tower", { type: "toggle" }]]],
].map(([group, label, settings]) => ({ group, label, settings: settings.map(([key, name, kind]) => ({ key, label: name, kind })) }));

// The desktop lists every setting. One nothing changed has no value of its own.
const allSettings = (changed) => PRINT_LAB_SETTINGS.flatMap(({ group, settings }) => settings.map(({ key, label }) =>
  changed.find((s) => s.key === key) ?? { key, label, group, value: null, source: "preset" }));

const PRINT_LAB = {
  fleet: { printers: [{ name: "K2 Plus", link: "192.168.1.40", lan: true, k2Plus: true }] },
  telemetry: {
    name: "K2 Plus",
    reachable: true,
    error: null,
    model: "K2 Plus",
    bucket: "Moonraker",
    state: "printing",
    file: "plate.gcode",
    progressPct: 35,
    etaSecs: 4200,
    layer: 12,
    layers: 40,
    nozzle: { now: 210, target: 220 },
    bed: { now: 59, target: 60 },
    chamber: { now: 38, target: 40 },
    thumbnail: null,
    slots: ["#d23b3b", "#2f7de1", "#e8e8e8", "#1f1f1f"].map((color, slotId) => ({
      boxId: 1,
      slotId,
      state: "rfid",
      material: "PLA",
      name: "Hyper PLA",
      color,
      percent: 80 - slotId * 15,
      selected: slotId === 0,
    })),
    k2Plus: true,
    calibrationDefault: true,
    message: null,
    excludeObject: { objects: ["cube_1", "cube_2"], excluded: [], current: "cube_1" },
    boxStatus: { state: "ready", activeSlot: "T1A", temp: 27, humidity: 32, error: null },
    boxes: [{ id: 1, kind: "cfs", temp: 27, humidity: 32, error: null }],
    sampledAtMs: 1_750_000_000_000,
  },
  models: ["cube.stl", "bracket.3mf", "vase.stl"].map((name) => ({
    name,
    format: name.split(".")[1],
    size: 120_000,
    modified: 1_750_000_000_000,
  })),
  // A 40 mm tetrahedron, as an STL.
  preview: [
    "solid s",
    ...[
      [[0, 0, 0], [0, 40, 0], [40, 0, 0]],
      [[0, 0, 0], [40, 0, 0], [0, 0, 40]],
      [[0, 0, 0], [0, 0, 40], [0, 40, 0]],
      [[40, 0, 0], [0, 40, 0], [0, 0, 40]],
    ].map(
      (points) =>
        `facet normal 0 0 0\nouter loop\n${points.map((v) => `vertex ${v.join(" ")}`).join("\n")}\nendloop\nendfacet`,
    ),
    "endsolid s",
  ].join("\n"),
  catalog: {
    defaultMachine: "K2 Plus 0.4 nozzle",
    slicer: "OrcaSlicer",
    slicerInstalled: true, slicerProblem: null,
    printers: [{ model: "K2 Plus", machines: ["K2 Plus 0.4 nozzle"] }],
    settings: PRINT_LAB_SETTINGS,
  },
  options: {
    hasCfs: true,
    processes: ["0.20mm Standard"],
    volume: { machine: "K2 Plus 0.4 nozzle", model: "K2 Plus", min: [0, 0], size: [350, 350, 350] },
    filaments: [{ name: "Hyper PLA", material: "PLA", brim: false }],
    process: "0.20mm Standard",
    filament: "Hyper PLA",
  },
  // The AI changed three settings, the person one, and one needs a fix.
  session: {
    state: {
      revision: 1, machine: "K2 Plus 0.4 nozzle", filaments: [{ name: "Hyper PLA", pressureAdvance: null, slot: null, loaded: null }],
      settings: allSettings([
        { key: "layerHeight", label: "Layer height", group: "quality", value: 0.24, source: "ai", preset: 0.2, why: "Thicker layers finish sooner." },
        { key: "walls", label: "Walls", group: "strength", value: 6, source: "user", preset: 2, recommended: { value: 2, why: "Two walls print faster." } },
        { key: "infill", label: "Infill", group: "strength", value: 10, source: "ai", preset: 15, why: "Light infill is enough for a part nobody loads." },
        { key: "supports", label: "Supports", group: "supports", value: true, source: "preset" },
        { key: "brimType", label: "Brim", group: "supports", value: "ears", source: "ai", preset: "none", why: "The part is 9 times taller than its base, so mouse ears hold it down." },
        { key: "chamberTemp", label: "Chamber temperature", group: "temperature", value: 50, source: "user", preset: 0 },
      ]),
      warnings: [{
        rule: "chamberTemp", severity: "block", settings: ["chamberTemp"],
        message: "A 50 °C chamber is too warm for PLA. It softens in the hotend and jams.",
        fix: { label: "Set the chamber to 35 °C", settings: { chamberTemp: 35 } },
      }],
      capabilities: { hasCfs: true, hasCalibrationToggle: true, hasChamberTemp: true, hasAuxFan: true },
      analysis: {
        sizeMm: [40, 40, 40], fitsBed: true, bodies: 1,
        overhangs: { steepestDeg: 62, unsupportedAreaMm2: 84 },
        stance: { heightToBase: 1 }, thin: { thinnestWallMm: 1.6 }, joints: { printInPlace: false },
      },
    },
  },
  halotPrinters: {
    printers: [{ id: "saved:Resin", name: "Resin", address: "192.168.1.60", model: null, saved: true }],
    unreachable: 0,
  },
  halotStatus: {
    state: "idle",
    stateLabel: "idle",
    file: null,
    progressPct: null,
    layer: null,
    layers: null,
    etaSecs: null,
    error: null,
    busy: false,
    uploaded: null,
    upload: null,
    result: null,
    canUpload: true,
    canPause: false,
    canStop: false,
  },
  uvtools: { available: true, version: "5.0.0", managed: true, path: null },
  filament: {
    spools: ["#d23b3b", "#2f7de1"].map((color, slotId) => ({
      id: `spool-${slotId}`,
      name: "Hyper PLA",
      vendor: "Example",
      material: "PLA",
      color,
      grams: 640 - slotId * 200,
      capacity: 1000,
      printer: "K2 Plus",
      slot: { boxId: 1, slotId },
      tag: { kind: "byHand" },
    })),
    resins: [
      { id: "grey", name: "", vendor: "", kind: "Standard", color: "#808080", ml: 700, capacity: 1000, printer: "" },
    ],
  },
  history: {
    jobs: ["cube", "bracket", "vase"].map((name, i) => ({
      key: `job-${i}`,
      name,
      end: "finished",
      cause: null,
      started: 1_750_000_000 - i * 90_000,
      ended: 1_750_003_600 - i * 90_000,
      printSecs: 3600,
      fileKept: true,
      spent: [
        {
          tool: 0,
          material: "PLA",
          color: "#d23b3b",
          grams: 12.5,
          from: "slicer",
          taken: { spool: "spool-0", grams: 12.5, atMs: 1 },
          byHand: false,
        },
      ],
    })),
    totals: { jobs: 3, printSecs: 10_800, filamentMm: 5000 },
    untracked: [],
    error: null,
  },
};

/** Mission Control with the tiles the shell fills (same shape as Home.test.tsx). */
const HOME = {
  preset: "mission_control",
  xpBar: true,
  xp: XP,
  glance: { memories: 12, proposed: 2, connectors: 3, connected: 2, failing: 0 },
  slots: [
    {
      slot: "large",
      size: "large",
      module: "objectives",
      name: "Objectives",
      purpose: "",
      refreshSecs: null,
      tile: {
        kind: "objectives",
        xp: XP,
        today: [
          { id: "1", title: "Aim routine 12/20", detail: "Done", done: true },
          { id: "2", title: "Three ranked wins", detail: "0 / 3", done: false },
          { id: "3", title: "Review one replay", detail: "0 / 1", done: false },
        ],
      },
    },
    {
      slot: "medium-1",
      size: "medium",
      module: "pc_loadout",
      name: "PC Rig",
      purpose: "",
      refreshSecs: null,
      tile: {
        kind: "view",
        view: homeView({
          text: { big: "92%", caption: "GPU 74° · driver latest", detail: null, tone: "normal" },
          rows: [
            { label: "GPU", value: "74°", tone: "warn", tap: null },
            { label: "Driver", value: "Latest", tone: "normal", tap: null },
          ],
          buttons: [
            { label: "Tune-up", action: { kind: "ask", ask: "Check this PC and suggest a tune-up." }, primary: true },
            { label: "Details", action: { kind: "details", module: "pc_loadout" }, primary: false },
          ],
          tap: { kind: "details", module: "pc_loadout" },
        }),
      },
    },
    {
      slot: "medium-2",
      size: "medium",
      module: "recent_chats",
      name: "Recent Chats",
      purpose: "",
      refreshSecs: null,
      tile: { kind: "recentChats", chats: [{ id: "shot-chat", title: "Hangout", updated: 2 }, { id: "shot-chat-2", title: "Fan curve", updated: 1 }] },
    },
    {
      slot: "small-1",
      size: "small",
      module: "automations",
      name: "Automations",
      purpose: "",
      refreshSecs: null,
      tile: { kind: "automations", active: 2, next: [{ id: "a1", name: "Morning brief", summary: "daily at 08:00" }] },
    },
    {
      slot: "small-2",
      size: "small",
      module: "pulse",
      name: "Pulse · For You",
      purpose: "",
      refreshSecs: null,
      tile: {
        kind: "pulse",
        post: { id: "shot-post", title: "New GPU driver", summary: "", ago: "2h ago" },
        idea: { id: "i1", title: "I can tidy your downloads", action: "tidy my downloads folder" },
      },
    },
    {
      slot: "small-3",
      size: "small",
      module: "streak",
      name: "Streak",
      purpose: "",
      refreshSecs: null,
      tile: { kind: "streak", xp: XP },
    },
  ],
};

const EMPTY_MEMORY = {
  global: "",
  workspace: "",
  globalPath: "",
  workspacePath: "",
  amr: false,
  writesOn: false,
  rows: [],
};

const DAYS = [
  { days: 30, label: "30 days" },
  { days: 60, label: "60 days" },
  { days: 90, label: "90 days" },
  { days: 180, label: "180 days" },
  { days: 365, label: "365 days" },
  { days: 0, label: "Keep everything" },
];

const EMPTY_PRIVACY = {
  offlineOnly: false,
  localReady: false,
  sent: "0 calls sent off-device this week",
  sentCalls: 0,
  hosts: [],
  encrypted: true,
  encryptedNote: "Personal memory and the logs are sealed with your keyring.",
  dataFolder: "/home/user/.config/GrokHub",
  filesFolder: "/home/user/Documents/Loadout",
  canOpenFolder: true,
};

const EMPTY_BACKGROUND = {
  runner: "Nyx Agent runs automations on their schedule while it is open or in the tray.",
  nextDue: null,
  quiet: "No quiet hours",
  budget: "Daily token budget: Off",
  rows: [],
};

const SKILLS = {
  rows: [
    { name: "tidy", description: "Tidy the repo", trigger: "Use the tidy skill.", source: "user", folder: "/home/user/.config/GrokHub/skills/tidy", on: true },
    { name: "summarize", description: "Summarize a file", trigger: "Use the summarize skill.", source: "builtin", folder: "", on: false },
  ],
};

const MEMORY_FILES = {
  soul: "# Soul\n\nCalm and direct.\n",
  user: "# User\n\nPlays ranked on weekends.\n",
  memory: "# Memory\n\n- Prefers short answers.\n",
  soulPath: "/home/user/.config/GrokHub/SOUL.md",
  userPath: "/home/user/.config/GrokHub/USER.md",
  memoryPath: "/home/user/.config/GrokHub/MEMORY.md",
  soulPrev: false,
  userPrev: false,
  memoryPrev: false,
  rawLines: [],
  rawTidyDone: true,
};

const EMPTY_PERSONALITY = {
  presets: [
    {
      id: "default",
      name: "Default",
      description: "Brief, warm and plain.",
      sample: "",
      toneRules: "",
      emoji: "none",
      verbosity: "normal",
      explicit: false,
      custom: false,
    },
  ],
  current: "default",
  problems: [],
  explicit: false,
  ageCheck: false,
  heat: "clean",
  dynamicChat: false,
};

const EMPTY_PLAYBOOKS = { rows: [], problems: [] };
const EMPTY_PERMISSIONS = { rules: [], imported: [], grants: [], folderTrusted: false };
// Connectors → GitHub: no token saved yet.
const GITHUB = { tokenSet: false, status: "" };
// Connectors → Hooks: one of yours, and one of this project's waiting for trust.
const HOOKS = {
  folder: "/home/user/my-app",
  trusted: false,
  projectHooks: 1,
  rows: [
    {
      event: "PreToolUse",
      matcher: "",
      command: "echo checked",
      kind: "command",
      origin: "user",
      path: "/home/user/.grok/hooks/check.json",
      runs: true,
      note: "",
    },
    {
      event: "PostToolUse",
      matcher: "Edit",
      command: "npm run lint",
      kind: "command",
      origin: "project",
      path: "/home/user/my-app/.grok/hooks/lint.json",
      runs: false,
      note: "Runs after you trust this folder",
    },
  ],
  status: "",
};
const EMPTY_INTERESTS = { topics: [], note: "" };
const EMPTY_PLUGINS = { rows: [], marketUrl: "", note: "" };
const EMPTY_WEB = { on: false, code: "", links: [], fingerprint: "" };
const EMPTY_LEARNED = {
  rows: [],
  singleChips: 0,
  paused: false,
  trust: {
    dials: [],
    goals: [],
    now: { quiet: false, busy: false, halted: false, gaming: false, onBattery: false },
    askingFirst: false,
    leftToday: 5,
    asks: [],
    decisions: [],
  },
};
const cloudRates = (input, cached, output) => ({ input, cached, output });
const cloudPrices = (input, cached, output, longThreshold) => ({
  rates: cloudRates(input, cached, output),
  longRates: longThreshold ? cloudRates(input * 2, cached * 2, output * 2) : null,
  longThreshold,
});
const cloudModel = (id, name, context, efforts, prices, over = {}) => ({
  id, name, state: "available", reason: "", context, efforts, prices,
  priceSource: "account", betaPrices: null, ...over,
});
const GROK4_EFFORTS = ["low", "medium", "high", "xhigh"];
const CLOUD_MODELS = [
  cloudModel("grok-5-beta", "Grok 5 (beta)", 576000, ["low", "medium", "high", "max"], cloudPrices(2, 0.2, 6, 256000), {
    state: "unavailable",
    reason: "Grok 5 beta isn't available on this account.",
    priceSource: "list",
    betaPrices: cloudPrices(1, 0.1, 3, 256000),
  }),
  cloudModel("grok-4.7", "Grok 4.7", 500000, GROK4_EFFORTS, cloudPrices(2, 0.5, 6, 200000)),
  cloudModel("grok-4.6", "Grok 4.6", 500000, GROK4_EFFORTS, cloudPrices(2, 0.5, 6, 200000)),
  cloudModel("grok-4.3", "Grok 4.3", 1000000, ["none", ...GROK4_EFFORTS], cloudPrices(1.25, 0.2, 2.5, 200000)),
  cloudModel("grok-4.20-0309-non-reasoning", "Grok 4.20 (non-reasoning)", 1000000, [], cloudPrices(1.25, 0.2, 2.5, 200000)),
  cloudModel("grok-code-fast-1", "Grok Code Fast 1", 256000, [], cloudPrices(1, 0.2, 2, null)),
];
const EMPTY_AI_MODELS = {
  cloudModels: CLOUD_MODELS,
  providers: [],
  benched: [],
  table: [],
  tableBuiltAt: 0,
  locked: "",
  webSearch: {
    backend: "duckduckgo",
    backends: [
      { id: "duckduckgo", label: "DuckDuckGo Lite (free, no key)" },
      { id: "searxng", label: "SearXNG (self-hosted URL)" },
      { id: "brave", label: "Brave Search (your API key)" },
    ],
    searxngUrl: "",
    searxngProblem: "",
    braveKeySet: false,
  },
  openrouter: {
    connection: "disconnected",
    pause: null,
    offline: false,
    freeOnly: false,
    pick: null,
    roster: [],
    rosterReadMs: 0,
    paid: [],
    paidReady: false,
    retain: false,
    freeCloud: true,
    freeLimit: null,
    freeRemaining: null,
    today: null,
    freeModels: 0,
    freeContext: null,
    savedAnswers: { on: true, kept: 0, savedThisWeek: 0 },
    stale: false,
    dataPolicy: "",
    keysPage: "https://openrouter.ai/settings/keys",
    keychainHelp: "Nyx Agent can't reach this computer's keychain, where it keeps keys, so nothing was saved. Start or unlock your keyring (GNOME Keyring or KWallet), then try again.",
  },
  status: "",
};
const EMPTY_LOCAL_AI = {
  config: {
    mode: "auto",
    pauseForGames: true,
    useIdleTime: true,
    throttleOnBattery: true,
    manual: {
      backend: "auto",
      ngl: null,
      ctx: null,
      threads: null,
      kv: "auto",
      idleMinutes: 10,
      caps: { rampUp: 90, normal: 80, throttle: 50 },
      neverUnload: false,
      allowApps: [],
      denyApps: [],
    },
    localModel: { selected: "" },
    ownFiles: [],
    noticeSeen: [],
  },
  status: {
    tier: "T2",
    model: "",
    state: "Normal",
    reason: "normal use",
    tokS: "",
    memory: "",
  },
  picker: { models: [], onThisPc: [], selected: "" },
  limits: [],
  maxThreads: 8,
  engine: {
    state: "missing",
    version: "b0",
    sizeLabel: "",
    hint: "Local engine is off in the harness.",
    button: "",
    progress: null,
    error: null,
  },
  draftOffer: null,
  draftOffers: [],
  draftProgress: null,
  running: {
    lines: ["Running now: nothing. The model loads with the next reply."],
    loaded: false,
    keptLoaded: false,
    dynamic: true,
    dynamicHint: "On: each task runs on the model on disk that's best at it.",
  },
  localUse: {
    on: true,
    hint: "On. Set up a local engine and model below and it starts helping.",
  },
  tidy: { on: false, available: false, hint: "Off. Set up a local engine and model first." },
  modelChoices: [],
  forcedLabel: null,
  loadError: null,
  loadingModel: false,
};

const EMPTY_PULSE_AUTO = {
  fixes: [],
  watchers: {
    id: "nudgeWatchers",
    label: "Watch for things worth a heads-up",
    note: "Read only. Posts a Pulse card about low disk space and news for your Steam games. Nothing is installed or deleted.",
    on: false,
  },
  reminders: false,
  pause: {
    on: false,
    label: "Pause an automation that keeps failing",
    note: "Changes an app setting, not your computer. Only after 5 failed runs in a row. A card says what it did, with Undo.",
    held: null,
  },
};
const EMPTY_STEAM_PULSE = {
  achievementsOn: false,
  wishlistOn: false,
  threshold: "",
  thresholds: [],
  hasId: false,
  canUseLocal: false,
  achNote: "",
  wishNote: "",
  achPrivate: false,
  wishPrivate: false,
};
const EMPTY_KNOW_ME = { on: false, signals: [], lastScan: null, tags: [] };
const EMPTY_KNOW_ME_ANSWER = { view: EMPTY_KNOW_ME, status: "" };

const EMPTY_CODE_SHIP = {
  autoBase: "beta",
  hosts: { github: true, other: false },
  extraProtected: ["main"],
  activityKeep: 2000,
};
const EMPTY_CODE_REPO = {
  workspace: "/home/user/GrokHub",
  isRepo: true,
  branch: "beta",
  upstream: "origin/beta",
  ahead: 0,
  behind: 0,
  files: [],
  more: false,
};
const EMPTY_CODE_PROJECTS = { bound: "/home/user/GrokHub", projects: [] };
const EMPTY_CODE_TEST_PLAN = {
  command: "cargo test --workspace --locked",
  remembered: "cargo test --workspace --locked",
};
const EMPTY_MODEL_LIBRARY = {
  tabs: [
    { label: "Chat", rows: [], empty: "No chat models in the harness.", all: null },
    { label: "Drafts", rows: [], empty: null, all: null },
    { label: "Image", rows: [], empty: "No image models yet.", all: null },
    { label: "Voice", rows: [], empty: "No voice models yet.", all: null },
    { label: "Other", rows: [], empty: "Nothing here yet.", all: null },
  ],
  lineup: null,
  everything: null,
  status: { job: null, queued: 0, message: null, errors: {}, running: false },
  retired: [],
  notices: [],
};

const LIBRARY_GAMES = {
  steamFound: true,
  games: [
    { appId: 10101, name: "Rift Circuit", installed: true, lastPlayed: 1732500000, playtimeMin: 5160 },
    { appId: 10202, name: "Hollow Peak", installed: true, lastPlayed: 1732400000, playtimeMin: 1840 },
    { appId: 10303, name: "Starfall Ops", installed: true, lastPlayed: 1732300000, playtimeMin: 920 },
    { appId: 10404, name: "Iron Tide", installed: true, lastPlayed: 1732200000, playtimeMin: 640 },
    { appId: 10505, name: "Glass Orbit", installed: false, lastPlayed: 1732100000, playtimeMin: 310 },
    { appId: 10606, name: "Dustline", installed: true, lastPlayed: 1732000000, playtimeMin: 480 },
    { appId: 10707, name: "Night Vault", installed: false, lastPlayed: 0, playtimeMin: 0 },
    { appId: 10808, name: "Echo Front", installed: true, lastPlayed: 1731900000, playtimeMin: 215 },
  ],
};

/** Browser init script: installs `__TAURI_INTERNALS__` for one theme. */
export function initScript(theme = "ops-dark") {
  const payload = JSON.stringify({
    theme,
    settings: settings(theme),
    caps: capabilities(),
    board: EMPTY_BOARD,
    // localStorage "grokhub-workflow-shot": "before" or "after" swaps in a
    // board of workflow cards (e2e/workflow-board.mjs).
    workflowBoard: { before: plainBoard(), after: workflowBoard() },
    workflowPipes: WORKFLOW_PIPES,
    workflowTemplates: WORKFLOW_TEMPLATES,
    shotThumb: SHOT_THUMB,
    pulse: EMPTY_PULSE,
    chat: EMPTY_TRANSCRIPT,
    tab: EMPTY_TAB,
    tab2: SECOND_TAB,
    chips: QUICK_CHIPS,
    codeChips: CODE_CHIPS,
    home: HOME,
    homeCenter: HOME_CENTER,
    printLab: PRINT_LAB,
    slicerEngines: SLICER_ENGINES,
    behavior: BEHAVIOR,
    memory: EMPTY_MEMORY,
    privacy: EMPTY_PRIVACY,
    background: EMPTY_BACKGROUND,
    skills: SKILLS,
    memoryFiles: MEMORY_FILES,
    xp: XP,
    days: DAYS,
    personality: EMPTY_PERSONALITY,
    playbooks: EMPTY_PLAYBOOKS,
    permissions: EMPTY_PERMISSIONS,
    hooks: HOOKS,
    github: GITHUB,
    interests: EMPTY_INTERESTS,
    plugins: EMPTY_PLUGINS,
    web: EMPTY_WEB,
    learned: EMPTY_LEARNED,
    aiModels: EMPTY_AI_MODELS,
    // A fresh install: no name or picture saved, no Grok sign-in.
    profile: { name: "", shownName: "You", initial: "Y", picture: null },
    localAi: EMPTY_LOCAL_AI,
    pulseAuto: EMPTY_PULSE_AUTO,
    steamPulse: EMPTY_STEAM_PULSE,
    knowMe: EMPTY_KNOW_ME,
    knowMeAnswer: EMPTY_KNOW_ME_ANSWER,
    codeShip: EMPTY_CODE_SHIP,
    modelLibrary: EMPTY_MODEL_LIBRARY,
    library: LIBRARY_GAMES,
    codeRepo: EMPTY_CODE_REPO,
    codeProjects: EMPTY_CODE_PROJECTS,
    codeTestPlan: EMPTY_CODE_TEST_PLAN,
  });
  return `(() => {
    const fix = ${payload};
    const emptyList = [];
    let customChips = [];
    let cooldown = { enabled: false, thresholdC: null };
    const emptyObj = {};
    function boardWatchFixture() {
      let mode = "before";
      try {
        mode = localStorage.getItem("grokhub-board-shot") || "before";
      } catch {
        mode = "before";
      }
      const off = {
        enabled: false,
        projectId: "proj-1",
        projectName: "Example",
        provider: "notion",
        boardId: "",
        mine: "",
        assigneeProperty: "Assigned",
        assigneeKind: "select",
        providers: ["notion"],
        activities: [],
        cards: [],
      };
      if (mode !== "after") return off;
      return {
        ...off,
        enabled: true,
        boardId: "collection://11111111-1111-1111-1111-111111111111",
        mine: "Code",
        activities: [
          { atMs: 1700000000000, kind: "claimed", cardId: "card-mine", detail: "Card card-mine", url: "https://example.com/card-mine" },
          { atMs: 1700000001000, kind: "started", cardId: "card-mine", detail: "session shell-board-1", url: "https://example.com/card-mine" },
          { atMs: 1700000002000, kind: "pr", cardId: "card-mine", detail: "https://example.com/pr/9", url: "https://example.com/card-mine" },
          { atMs: 1700000003000, kind: "done", cardId: "card-mine", detail: "shipped", url: "https://example.com/card-mine" },
          { atMs: 1700000004000, kind: "blocked", cardId: "card-other", detail: "needs a decision", url: "https://example.com/card-other" },
          { atMs: 1700000005000, kind: "error", cardId: "card-mine", detail: "notion write failed", url: "https://example.com/card-mine" },
        ],
      };
    }
    function reply(cmd, args) {
      switch (cmd) {
        case "plugin:event|listen": {
          const event = args && args.event;
          const handler = args && args.handler;
          if (event && handler != null) {
            if (!window.__GROKHUB_LISTENERS__) window.__GROKHUB_LISTENERS__ = {};
            const list = window.__GROKHUB_LISTENERS__[event] || [];
            list.push(handler);
            window.__GROKHUB_LISTENERS__[event] = list;
          }
          return 1;
        }
        case "plugin:event|unlisten":
        case "plugin:event|emit":
        case "plugin:event|emit-to":
          return null;
        case "get_priority_service_tier":
        case "set_priority_service_tier":
          // Settings → Account (#2324). Default off; null here blew ui-shots
          // with "Cannot read properties of null (reading 'on')".
          return { on: false };
        case "get_notification_status":
          return { dnd: false, quiet: false, gaming: false };
        case "get_channel_pairing_requests":
          return [];
        case "mark_channel_pairing_notified":
          return null;
        case "get_settings":
          return { ...fix.settings, theme: fix.theme };
        case "get_profile":
          return fix.profile;
        case "set_profile_name": {
          const name = String((args && args.name) || "").trim().slice(0, 64);
          const shownName = name || "You";
          fix.profile = { ...fix.profile, name, shownName, initial: shownName[0].toUpperCase() };
          return fix.profile;
        }
        case "pick_profile_picture":
          return null;
        case "clear_profile_picture":
          fix.profile = { ...fix.profile, picture: null };
          return fix.profile;
        case "set_theme": {
          fix.theme = (args && args.theme) || fix.theme;
          return { ...fix.settings, theme: fix.theme };
        }
        case "save_settings":
          return { ...fix.settings, theme: fix.theme };
        case "get_capabilities":
          return fix.caps;
        case "get_behavior":
        case "save_behavior":
          return fix.behavior;
        case "get_halt_keys":
          return { global: false };
        case "get_autostart":
        case "set_autostart":
          return false;
        case "get_privacy":
          return fix.privacy;
        case "get_background":
          return fix.background;
        case "get_memory":
          return fix.memory;
        case "get_memory_retention":
        case "set_memory_retention":
        case "get_chat_archive":
        case "set_chat_archive":
          return { days: 90, label: "90 days", choices: fix.days };
        case "get_game_watch":
        case "set_game_watch":
          return { on: false, note: "" };
        case "get_game_companion":
        case "set_game_companion":
        case "set_game_companion_ping":
          return { on: false, ping: false, note: "" };
        case "companion_note":
          return { game: "Hades", note: "" };
        case "companion_frame":
          return { note: "", news: [], guidesUrl: null };
        case "companion_set_note":
          return "";
        case "get_living_wall":
        case "set_living_wall":
          return { on: false };
        case "get_workboard_tidy":
        case "set_workboard_tidy":
          return { autoArchiveDays: 30, autoDeleteDays: 0 };
        case "get_screenshot_offer":
        case "set_screenshot_explain":
        case "dismiss_screenshot_offer":
          return { enabled: false, offer: null };
        case "get_personalities":
        case "set_personality":
        case "set_explicit_personalities":
        case "confirm_adult":
        case "set_quip_heat":
        case "set_dynamic_chat":
        case "save_personality":
        case "delete_personality":
          return fix.personality;
        case "get_feed_prompt":
        case "save_feed_prompt":
          return { text: "" };
        case "get_playbooks":
        case "reset_playbook":
        case "delete_playbook":
          return fix.playbooks;
        case "cancel_playbook_draft":
          return null;
        case "workflow_library":
        case "workflow_save":
        case "workflow_reset":
        case "workflow_import":
          return { rows: [], problems: [] };
        case "get_permissions":
        case "add_permission_rule":
        case "remove_permission_rule":
        case "remember_grant":
        case "forget_grant":
          return fix.permissions;
        case "get_github":
          return fix.github;
        case "save_github_token": {
          const tokenSet = Boolean(args && String(args.token || "").trim());
          fix.github = { tokenSet, status: tokenSet ? "GitHub token saved." : "GitHub token removed." };
          return fix.github;
        }
        case "run_github":
          if (args && args.tool === "listRepos") {
            return {
              summary: "2 repositories, most recently updated first.",
              repos: [
                { name: "octo/my-app", private: false, description: "An app" },
                { name: "octo/notes", private: true, description: "" },
              ],
            };
          }
          return { summary: "Signed in as octo (Robin Lee) · 3 public repos", repos: [] };
        case "get_github_readiness":
        case "ensure_github_readiness":
          return {
            state: "ready",
            summary: "GitHub connected · Git identity & push ready",
            git: { state: "ready", message: "Git is installed." },
            gh: { state: "ready", message: "GitHub CLI is signed in." },
            identity: { state: "ready", message: "Git identity is set." },
            push: { state: "ready", message: "HTTPS push credentials are ready." },
            details: [],
            checking: false,
          };
        case "get_hooks":
          return fix.hooks;
        case "set_hooks_trust": {
          const trusted = Boolean(args && args.trusted);
          fix.hooks = {
            ...fix.hooks,
            trusted,
            rows: fix.hooks.rows.map((r) =>
              r.origin === "project"
                ? { ...r, runs: trusted, note: trusted ? "" : "Runs after you trust this folder" }
                : r,
            ),
            status: trusted
              ? "Trusted " + fix.hooks.folder + ". Its hooks run from your next message."
              : "Stopped trusting " + fix.hooks.folder + ". Its hooks don't run from your next message.",
          };
          return fix.hooks;
        }
        case "get_interests":
        case "add_interest":
        case "interest_act":
          return fix.interests;
        case "get_plugins":
          return fix.plugins;
        case "plugin_act":
        case "install_plugin":
          return {
            ...fix.plugins,
            note: "Done.",
            result: { ok: true, note: "Done." },
          };
        case "fetch_plugin_market": {
          const url =
            "https://raw.githubusercontent.com/xai-org/plugin-marketplace/main/.grok-plugin/marketplace.json";
          return {
            entries: [
              {
                name: "vercel",
                version: "1.0.0",
                description: "Vercel deployment platform integration.",
                source: "https://github.com/vercel/vercel-plugin.git",
                category: "deployment",
                homepage: "https://github.com/vercel/vercel-plugin",
                keywords: ["vercel"],
                sha: "8b2c4a6491fd388f63f5ec84e8a9e78def592e4f",
                domains: ["vercel.com"],
              },
              {
                name: "sentry",
                version: "1.0.0",
                description: "Sentry error monitoring integration.",
                source: "https://github.com/getsentry/plugin-grok.git",
                category: "monitoring",
                homepage: "https://github.com/getsentry/sentry-for-ai",
                keywords: ["sentry"],
                sha: "3b4ec482aa94a964b210d004c817bdce15cda8f7",
                domains: ["sentry.io"],
              },
            ],
            page: {
              ...fix.plugins,
              marketUrl: url,
              note: "2 plugins listed. Nothing was installed.",
              result: { ok: true, note: "2 plugins listed. Nothing was installed." },
            },
            read: true,
          };
        }
        case "get_web_access":
        case "set_web_access":
          return fix.web;
        case "get_learned":
        case "learned_act":
          return fix.learned;
        case "chatgpt_sign_in_status":
          return { waiting: null };
        case "openrouter_sign_in_status":
          return fix.openrouterSignIn ?? { waiting: null, code: null };
        case "start_openrouter_sign_in":
        case "start_openrouter_code_sign_in":
          return { url: "https://openrouter.ai/auth?code_challenge=c&code_challenge_method=S256&key_label=Nyx%20Agent", opened: true, why: "" };
        case "wait_openrouter_sign_in":
          return new Promise(() => {});
        case "stop_openrouter_sign_in":
          return null;
        case "free_requests":
          return fix.aiModels.openrouter.today;
        case "local_model_ready":
          return Boolean(window.__GROKHUB_LOCAL_READY__);
        case "finish_openrouter_code_sign_in":
        case "connect_openrouter_key":
        case "disconnect_openrouter":
        case "check_openrouter":
        case "pick_openrouter_model":
        case "refresh_openrouter_models":
        case "set_openrouter_retain":
          return fix.aiModels;
        case "set_free_cloud":
          fix.aiModels.openrouter.freeCloud = args.on;
          return structuredClone(fix.aiModels);
        case "set_reuse_saved_answers":
          fix.aiModels.openrouter.savedAnswers.on = args.on;
          return structuredClone(fix.aiModels);
        case "clear_saved_answers":
          fix.aiModels.openrouter.savedAnswers.kept = 0;
          return structuredClone(fix.aiModels);
        case "ask_free_cloud":
          return window.__GROKHUB_FREE_CLOUD_ASK__ || "never";
        case "get_ai_models":
          if (window.__GROKHUB_GROK5__) {
            const [first, ...rest] = fix.aiModels.cloudModels;
            return { ...fix.aiModels, cloudModels: [{ ...first, ...window.__GROKHUB_GROK5__ }, ...rest] };
          }
          return fix.aiModels;
        case "add_ai_provider":
        case "allow_ai_provider":
        case "remove_ai_provider":
        case "save_web_search":
        case "save_brave_key":
          return fix.aiModels;
        case "get_route_mode":
        case "set_route_mode": {
          const mode = (args && args.mode) || (window.__GROKHUB_ROUTE_MODE__ || "auto");
          if (args && args.mode) window.__GROKHUB_ROUTE_MODE__ = args.mode;
          return {
            mode,
            effective: mode,
            forced: false,
            forcedWhy: null,
            cloudReady: true,
            frontierReady: true,
            offline: false,
            resourcesFree: true,
          };
        }
        case "note_route_override": {
          const mode = window.__GROKHUB_ROUTE_MODE__ || "auto";
          return {
            mode,
            effective: mode,
            forced: false,
            forcedWhy: null,
            cloudReady: true,
            frontierReady: true,
            offline: false,
            resourcesFree: true,
          };
        }
        case "send_chat": {
          const conversationId = (args && args.conversationId) || "shot-chat";
          const text = (args && args.text) || "";
          const emit = (event) => {
            const list = (window.__GROKHUB_LISTENERS__ && window.__GROKHUB_LISTENERS__["chat://event"]) || [];
            if (!window.__TAURI_INTERNALS__) return;
            for (const handler of list) {
              window.__TAURI_INTERNALS__.runCallback(handler, {
                event: "chat://event",
                id: handler,
                payload: { conversationId, event },
              });
            }
          };
          return new Promise((resolve) => {
            setTimeout(() => {
              emit({ kind: "text", text: text ? ("Got it: " + text) : "Got it." });
              emit(
                window.__GROKHUB_MODEL_LINE__ || {
                  kind: "modelLine",
                  text: "Gemma 4 E2B",
                  model: "Gemma 4 E2B",
                  place: "local",
                  reason: "local:default",
                  why: "Ran on this computer.",
                },
              );
              emit({ kind: "done", stop: "end_turn" });
              resolve("end_turn");
            }, 40);
          });
        }
        case "get_local_ai":
        case "save_local_ai":
        case "reset_local_ai":
        case "set_local_keep_loaded":
        case "set_local_dynamic":
        case "set_local_use":
        case "set_prompt_tidy":
        case "unload_local_model": {
          let shot = null;
          try { shot = localStorage.getItem("grokhub-host-gpu-shot"); } catch {}
          if (shot === "active") {
            return {
              ...fix.localAi,
              status: {
                tier: "T0",
                model: "Gemma 4 E2B",
                state: "Normal",
                reason: "Low-end CPU fallback · Using Desk GPU over Fleet",
                tokS: "about 4 tok/s on CPU",
                memory: "4 GB of system RAM",
              },
              hostGpu: {
                hubId: "hub-desk",
                hubName: "Desk GPU",
                tier: "T3",
                model: "gemma-4-26b",
              },
            };
          }
          return fix.localAi;
        }
        case "get_devices":
          return { computer: "WeakBook (T0)", on: false, lan: "", browsers: [], remembered: [] };
        case "get_share":
          return { on: false, port: 18766, code: "", address: "", otherNetworks: [], pairedSinceCode: false, peers: [] };
        case "get_companions":
          return { on: false, address: "", code: "", companions: [] };
        case "get_hub_join": {
          let shot = null;
          try { shot = localStorage.getItem("grokhub-host-gpu-shot"); } catch {}
          if (shot === "active") {
            const now = Date.now();
            return {
              joined: {
                address: "https://192.168.1.40:18766",
                hubId: "hub-desk",
                hubName: "Desk GPU",
                joinedAt: now - 3_600_000,
              },
              lastSentAt: now - 35_000,
              lastError: null,
              hostGpu: {
                hubId: "hub-desk",
                hubName: "Desk GPU",
                tier: "T3",
                model: "gemma-4-26b",
              },
            };
          }
          return { joined: null, lastSentAt: null, lastError: null };
        }
        case "get_fleet_links": {
          let shot = null;
          try { shot = localStorage.getItem("grokhub-host-gpu-shot"); } catch {}
          if (shot === "active") {
            return [
              {
                hubId: "hub-desk",
                hubName: "Desk GPU",
                address: "https://192.168.1.40:18766",
                transport: "LAN",
                status: "connected",
                lastSeenAt: Date.now() - 35_000,
                lastError: null,
                usingHostGpu: true,
              },
            ];
          }
          return emptyList;
        }
        case "get_fleet_service":
          return { serviceInstalled: false, closeToTray: false };
        case "get_remote_fleet_status":
          return null;
        case "get_wake_word":
        case "wake_word_act": {
          const storageKey = "grokhub-mock-wake-word";
          const defaults = {
            micConsent: false,
            enabled: false,
            phrases: [],
            stopPhrases: [],
            routes: [],
            defaultProfile: "",
            phase: "off",
            voiceBusy: false,
            allowInGames: false,
            gameMuted: false,
            listeningActive: false,
            defaultPhrases: ["hey loadout", "hey grok"],
            defaultStop: ["stop listening", "that's enough", "cancel"],
            privacy:
              "Wake listening stays on this computer. Mic access is opt-in; audio for wake matching is never sent to the cloud.",
          };
          let state = defaults;
          try {
            const raw = localStorage.getItem(storageKey);
            if (raw) state = { ...defaults, ...JSON.parse(raw) };
          } catch {}
          if (cmd === "wake_word_act" && args?.act) {
            const a = args.act;
            if (a.kind === "setMicConsent") {
              state.micConsent = Boolean(a.on);
              if (!state.micConsent) {
                state.enabled = false;
                state.phase = "off";
              }
            } else if (a.kind === "setEnabled") {
              state.enabled = Boolean(a.on) && state.micConsent;
              if (!state.enabled) state.phase = "off";
            } else if (a.kind === "setAllowInGames") {
              state.allowInGames = Boolean(a.on);
            } else if (a.kind === "setPhrases" && Array.isArray(a.phrases)) {
              state.phrases = a.phrases;
            } else if (a.kind === "setStopPhrases" && Array.isArray(a.phrases)) {
              state.stopPhrases = a.phrases;
            } else if (a.kind === "setRoutes" && Array.isArray(a.routes)) {
              state.routes = a.routes;
            } else if (a.kind === "setDefaultProfile") {
              state.defaultProfile = String(a.profileId || "");
            } else if (a.kind === "arm" && state.micConsent && state.enabled) {
              state.phase = "armed";
            } else if (a.kind === "disarm" || a.kind === "endTurn") {
              state.phase = a.kind === "endTurn" && state.micConsent && state.enabled ? "armed" : "off";
            }
            state.listeningActive =
              state.micConsent && state.enabled && state.phase !== "off" && !state.voiceBusy && !state.gameMuted;
            try {
              localStorage.setItem(storageKey, JSON.stringify(state));
            } catch {}
          }
          return state;
        }
        case "set_pulse_auto_fix":
          if (args?.id === fix.pulseAuto.watchers?.id) {
            fix.pulseAuto = { ...fix.pulseAuto, watchers: { ...fix.pulseAuto.watchers, on: Boolean(args.on) } };
          }
          return fix.pulseAuto;
        case "get_pulse_auto":
        case "set_proactive_reminders":
        case "set_pulse_auto_pause":
          return fix.pulseAuto;
        case "get_steam_pulse":
        case "set_steam_achievements":
        case "set_steam_wishlist":
        case "set_steam_wishlist_threshold":
        case "save_steam_id":
        case "forget_steam_id":
        case "steam_check_now":
          return fix.steamPulse;
        case "get_local_model_news":
          return { on: false, note: "" };
        case "set_local_model_news":
          return { on: Boolean(args?.on), note: "" };
        case "local_model_news_check_now":
          return { on: true, note: "Checking for new local models…" };
        case "get_know_me":
          return fix.knowMe;
        case "set_know_me_on":
        case "set_know_me_signal":
        case "know_me_scan":
        case "know_me_delete":
        case "know_me_wipe":
          return fix.knowMeAnswer;
        case "get_workboard":
        case "list_workboard": {
          let scene = null;
          try {
            scene = localStorage.getItem("grokhub-workflow-shot");
          } catch {}
          return fix.workflowBoard[scene] || fix.board;
        }
        case "workflow_templates":
          return fix.workflowTemplates;
        case "workflow_pipeline":
          return fix.workflowPipes[args.id] || { id: args.id, workflow: null, steps: [], current: null };
        case "workflow_evidence_image":
          return fix.shotThumb;
        case "get_pulse":
        case "pulse_page":
        case "list_pulse":
          return fix.pulse;
        case "list_chats":
          return [{ id: "shot-chat", title: "Hangout", updated: 0 }];
        case "list_chat_tabs":
          return [{ ...fix.tab }, { ...fix.tab2 }];
        case "list_archived_chats":
        case "list_deleted_chats":
          return emptyList;
        case "get_start_chat":
        case "load_chat":
          return fix.chat;
        case "chat_tab_switch":
        case "chat_tab_archive":
        case "chat_tab_unarchive":
        case "chat_tab_soft_delete":
        case "chat_tab_restore_deleted":
          return { ...fix.tab, id: (args && args.id) || fix.tab.id };
        case "chat_tab_pin":
          return false;
        case "chat_tab_set_sync":
          return {
            ...fix.tab,
            id: (args && args.id) || fix.tab.id,
            syncDisabled: !!(args && args.syncDisabled),
            syncLocked: false,
          };
        case "episode_state":
          return null;
        case "episode_armed":
        case "episode_pause":
          return false;
        case "episode_answer":
        case "episode_stop":
        case "episode_halt":
        case "episode_dismiss":
          return null;
        case "composer_ghost_suggest":
          return "";
        case "auto_setup":
          // caps.autoSetup is false; still answer so applyLook does not see null.
          return {
            firstRun: false,
            textSize: 100,
            reduceMotion: false,
            chatObjectives: false,
            theme: fix.theme,
            question: null,
            summary: false,
            made: [],
            offered: [],
            note: null,
            rows: [],
            said: null,
          };
        case "get_team":
          return {
            agents: [
              { id: "planner", name: "Planner", kind: "role", access: "ask", about: "Plans the week and hands out the work.", team: "home", desktop: false, talks_to: ["researcher"], share: false },
              { id: "researcher", name: "Researcher", kind: "role", access: "read_only", about: "Finds sources and sums them up.", desktop: false, share: false },
              { id: "front-desk", name: "Front desk", kind: "customer", access: "read_only", about: "Answers questions about opening hours.", team: "home", desktop: false, share: true, share_with: ["laptop-1"] },
            ],
            teams: [{ id: "home", name: "Home", lead: "planner" }],
            problem: null,
            tiers: ["workhorse"],
          };
        case "team_computers":
          return [
            { id: "laptop-1", name: "Laptop", lastSeen: Date.now() - 300_000 },
            { id: "tablet-2", name: "Tablet", lastSeen: 0 },
          ];
        case "get_agent_tasks":
          return [
            { id: "task-2", from: { agent: "planner" }, to: "researcher", state: "TASK_STATE_COMPLETED", asked: "Which router has the best range for a two-floor house?", reply: "A mesh kit with two units, one on each floor.", started_ms: Date.now() - 120_000, ended_ms: Date.now() - 90_000 },
            { id: "task-1", from: "person", to: "front-desk", state: "TASK_STATE_REJECTED", asked: "Book a table for Friday.", reply: "Front desk only answers; it can't start a booking.", started_ms: Date.now() - 600_000, ended_ms: Date.now() - 599_000 },
          ];
        case "list_automations":
        case "list_automation_blueprints":
        case "list_suggested_automations":
        case "list_connectors":
        case "list_skills":
        case "list_agents":
        case "list_projects":
        case "list_repos":
        case "list_code_repos":
        case "decision_inbox":
        case "helper_questions":
        case "plugin_list":
        case "list_plugins":
        case "list_notices":
        case "get_notices":
        case "list_playbooks":
        case "list_personalities":
        case "list_permissions":
        case "list_learned":
        case "list_local_models":
        case "list_ai_models":
        case "list_web_hosts":
        case "list_labs":
        case "list_interests":
        case "list_steam_sources":
        case "list_devices":
        case "list_library":
        case "list_mods":
          return emptyList;
        case "quick_chips":
          return args.surface === "code" ? fix.codeChips : fix.chips;
        case "get_home":
        case "get_home_layout":
        case "home_view":
          return fix.home;
        case "get_home_center":
        case "get_home_center_snapshot":
          return fix.homeCenter;
        case "print_lab_fleet":
          return fix.printLab.fleet;
        case "print_lab_telemetry":
          return fix.printLab.telemetry;
        case "print_lab_models":
          return fix.printLab.models;
        case "print_lab_preview":
          return new TextEncoder().encode(fix.printLab.preview).buffer;
        case "print_lab_slicer_catalog":
          return fix.printLab.catalog;
        case "print_lab_slicer_options":
          return fix.printLab.options;
        case "print_lab_slice_status":
          return null;
        case "print_lab_session_sync":
        case "print_lab_session_edit":
        case "print_lab_session_revert":
        case "print_lab_session_tune":
        case "print_lab_session_fix":
          return fix.printLab.session;
        case "print_lab_filament":
          return fix.printLab.filament;
        case "print_lab_print_history":
          return fix.printLab.history;
        case "print_lab_uvtools_status":
          return fix.printLab.uvtools;
        case "slicer_engines_list":
        case "slicer_engines_redetect":
        case "slicer_engine_install":
        case "slicer_engine_cancel":
        case "slicer_engine_remove":
        case "slicer_engine_set_default":
        case "slicer_engine_set_path":
        case "slicer_engine_browse": {
          const all = fix.slicerEngines;
          const one = all.find((e) => e.id === args?.id);
          const gone = { origin: null, path: null, version: null, size: null, health: null, refusal: null, update: false };
          if (cmd === "slicer_engine_set_default") for (const e of all) e.default = e === one;
          if (cmd === "slicer_engine_remove") Object.assign(one, gone);
          if (cmd === "slicer_engine_cancel") one.job = null;
          if (cmd === "slicer_engine_install") {
            one.job = { state: "running", canCancel: true, step: "downloading", done: 0, total: 209_715_200 };
          }
          if (cmd === "slicer_engine_set_path") {
            const custom = args.path ? { origin: "custom", path: args.path, health: { ok: true, version: null, detail: null } } : gone;
            Object.assign(one, custom, { customPath: args.path || null });
          }
          if (cmd === "slicer_engines_list") {
            for (const e of all.filter((x) => x.job)) {
              e.job.done += 41_943_040;
              if (e.job.done > e.job.total) {
                const version = e.offeredVersion ?? "2.9.8";
                const path = ["/home/user/.config/nyx-agent/bin/slicers", e.id, version, e.name].join("/");
                Object.assign(e, { job: null, origin: "managed", path, version, size: e.job.total, refusal: null, update: false });
                e.health = { ok: true, version, detail: null };
              }
            }
          }
          return structuredClone(all);
        }
        case "halot_printers":
          return fix.printLab.halotPrinters;
        case "halot_status":
          return fix.printLab.halotStatus;
        // The plate queue answers with a snapshot, never a bare list.
        case "print_lab_queue_list":
          return { cooldown, queues: [] };
        case "print_lab_queue_observe":
          return {
            printer: args.printer,
            phase: "empty",
            statusLine: "Queue is empty. Add sliced plates to line up your next print.",
            nextItemId: null,
            offline: args.sample?.reachable === false,
            bedTempC: args.sample?.bedTempC ?? null,
            awaitingCooldown: false,
            bedCooled: false,
            cooledAtTempC: null,
            approvingItemId: null,
            items: [],
          };
        case "print_lab_queue_set_cooldown_prefs":
          cooldown = args.prefs;
          return cooldown;
        case "print_lab_queue_get_cooldown_prefs":
          return cooldown;
        case "set_custom_chips":
          customChips = args.chips;
          return customChips;
        case "get_custom_chips":
          return customChips;
        case "print_lab_trash":
          return emptyList;
        case "get_home_slot": {
          const found = fix.home.slots.find((s) => s.module === args.module);
          return found ? found.tile : null;
        }
        case "ui_ready":
          return null;
        case "get_pc_snapshot": {
          const pc = fix.home.slots.find((s) => s.module === "pc_loadout");
          return pc && pc.tile.kind === "view" ? pc.tile.view : null;
        }
        case "get_code":
        case "code_page":
          return { repos: [], sessions: [], note: "" };
        case "code_projects":
          return fix.codeProjects;
        case "code_test_plan":
          return fix.codeTestPlan;
        case "code_session_bind":
          return fix.codeRepo.workspace;
        case "code_session_lead":
          return false;
        case "code_range_diff":
          return { path: "", text: "", cut: false };
        case "code_range_changes":
          return { files: [], more: false, base: null };
        case "code_turn_mark":
          return null;
        case "get_code_ship":
        case "save_code_ship":
          return fix.codeShip;
        case "board_watch_view":
        case "board_watch_save":
        case "board_watch_mark":
          return boardWatchFixture();
        case "board_watch_boards":
          return [
            {
              id: "collection://11111111-1111-1111-1111-111111111111",
              title: "Example board",
            },
          ];
        case "get_model_library":
        case "download_models":
        case "remove_library_model":
        case "remove_retired_model":
          return fix.modelLibrary;
        case "pause_model_downloads":
        case "cancel_model_downloads":
          return null;
        case "get_personality":
          return { id: "default", name: "Default", note: "" };
        case "get_defaults":
          return { model: "grok", temperature: 0.7 };
        case "get_skills":
          return fix.skills;
        case "get_skill_library":
          return {
            packs: [
              {
                id: "everyday-life",
                name: "Everyday Life Pack",
                description:
                  "Twelve practical workflows for meals, home upkeep, budgets, trips, tough messages, habits, and PC tidying.",
                category: "Everyday Life",
                total: 2,
                installed: 0,
              },
            ],
            categories: ["Finance & Shopping", "Home & Meals"],
            items: [
              {
                id: "weekly-meal-plan",
                name: "Weekly Meal Plan",
                description:
                  "Build a 7-day meal plan around dietary needs, budget, and a grouped grocery list.",
                category: "Home & Meals",
                tags: ["meals", "groceries"],
                pack: "everyday-life",
                trigger: "plan meals for the week",
                instructions: "1. Ask about servings and dietary needs.\\n2. Draft 7-day plan with grouped list.",
                pitfalls: "Do not invent specialty ingredients when staples work.",
                installed: false,
              },
              {
                id: "monthly-budget-check",
                name: "Monthly Budget Check",
                description:
                  "Group expenses into fixed needs, flexible spending, and savings targets.",
                category: "Finance & Shopping",
                tags: ["budget", "savings"],
                pack: "everyday-life",
                trigger: "review my monthly budget and spending",
                instructions: "1. Group expenses cleanly.\\n2. Highlight top categories to trim.",
                pitfalls: "Never give regulated tax or investment advice.",
                installed: false,
              },
            ],
          };
        case "install_library_skill":
        case "install_library_pack":
          return {
            page: fix.skills,
            library: { packs: [], categories: [], items: [] },
            note: "Installed from Skills Library. Chat can use it.",
          };
        case "get_store_catalog":
          return {
            catalogVersion: 1,
            freeDiskMb: 24576,
            categories: ["Everyday Life"],
            tiers: ["T0"],
            items: [
              {
                id: "everyday-life",
                kind: "skill_pack",
                name: "Everyday Life Pack",
                description:
                  "Twelve practical workflows for meals, home upkeep, budgets, trips, tough messages, habits, and PC tidying.",
                version: "1.0.0",
                license: "MIT",
                sizeBytes: 18432,
                sizeLabel: "18 KB",
                minTier: "T0",
                category: "Everyday Life",
                tags: ["bundled"],
                author: "Nyx Agent",
                skills: ["weekly-meal-plan", "monthly-budget-check"],
                safetyStatus: "verified",
                safetyNote: "Verified safe",
                installed: false,
                updateAvailable: false,
                canRollback: false,
                diskBlocked: false,
              },
            ],
          };
        case "get_memory_files":
          return fix.memoryFiles;
        case "get_library":
          return fix.library;
        case "library_cover":
          return null;
        case "get_battlenet":
          return { found: false, games: [] };
        case "list_chat_artifacts":
          return [
            {
              id: "art-1",
              kind: "link",
              name: "Setup guide",
              path: "https://example.com/guide",
              chatId: "shot-chat",
              chatTitle: "Hangout",
              created: 1732500000,
            },
            {
              id: "art-2",
              kind: "file",
              name: "notes.md",
              path: "/work/demo/notes.md",
              chatId: "shot-chat-2",
              chatTitle: "Fan curve",
              created: 1732400000,
            },
          ];
        case "get_imagine":
          return { tiles: [], ready: true, account: null, canSignIn: false };
        case "imagine_cancel":
          return true;
        case "imagine_image":
        case "imagine_thumb":
        case "chat_picture":
        case "chat_picture_thumb":
        case "chat_media":
          return "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        case "mods_icon":
          return args?.url?.trim()
            ? "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
            : null;
        case "save_chat_media_to_library":
          return {
            id: "saved-1",
            name: "saved-1_a.png",
            title: args?.prompt || "Saved creation",
            prompt: args?.prompt || "Saved creation",
            createdMs: 1,
            video: false,
            tall: false,
          };
        case "nyx_look":
          // The companion docked beside the chat, as on a desktop with her art.
          return { set: "hanging-out", poses: ["brand/nyx-hanging-out.jpg"], explicit: false, mood: "hanging-out" };
        case "get_mission":
          // The same mission Home's Objectives tile shows, for Chat's side column.
          return { mission: fix.home.slots.find((s) => s.tile.kind === "objectives")?.tile.mission ?? null, xp: fix.xp };
        case "get_about":
          return { version: fix.settings.version, channel: "beta" };
        case "get_shell_update_phase":
          return { kind: "idle" };
        case "install_shell_update":
        case "restart_shell_update":
          return null;
        default:
          // Prefer empty list for list_* / *_list; null otherwise so optional
          // panels (episode, offers) stay hidden instead of half-shaped.
          if (/^list_/.test(cmd) || /_list$/.test(cmd) || /_inbox$/.test(cmd)) {
            return emptyList;
          }
          return null;
      }
    }
    const callbacks = new Map();
    let next = 1;
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    };
    window.__TAURI_INTERNALS__ = {
      invoke: async (cmd, args) => reply(cmd, args || {}),
      transformCallback: (cb, once) => {
        const id = next++;
        callbacks.set(id, { cb, once: !!once });
        return id;
      },
      unregisterCallback: (id) => callbacks.delete(id),
      runCallback: (id, data) => {
        const row = callbacks.get(id);
        if (!row) return;
        row.cb(data);
        if (row.once) callbacks.delete(id);
      },
      metadata: {
        currentWindow: { label: "main" },
        currentWebview: { label: "main" },
      },
    };
    // Seed the theme cache so applyCachedTheme paints before get_settings.
    // Do not touch documentElement here — it can be null during init scripts.
    try { localStorage.setItem("shell.theme", fix.theme); } catch (_) {}
  })();`;
}
