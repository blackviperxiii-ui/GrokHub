// Workboard fixtures for workflow cards: the board view, each card's
// pipeline and the built-in templates, with every field the views read.
// `plainBoard()` is the same board as the app showed it before workflows had
// a face, for before/after shots.

const T0 = Date.UTC(2026, 10, 30, 15, 0);
const MIN = 60_000;

const check = (kind, attempts, verdict, needsYou = false) => ({
  kind,
  needsYou,
  attempts,
  verdict,
});

function card(id, title, lane, steps, extra = {}) {
  const done = steps.filter((s) => s.status === "done").length;
  return {
    id,
    title,
    detail: "",
    notes: "",
    priority: "",
    fresh: false,
    report: "",
    result: "",
    owner: "Agent",
    kind: null,
    leftOff: null,
    steps,
    checkpoint: null,
    progress: [done, steps.length],
    canResume: false,
    running: false,
    chat: null,
    updatedMs: T0 + 40 * MIN,
    archivedMs: 0,
    queued: null,
    flow: null,
    userSteps: false,
    stepsText: steps.map((s) => s.text).join("\n"),
    dueAt: null,
    workflow: { name: "Plan, build, test, verify", retryMax: 3 },
    ...extra,
    lane,
  };
}

const step = (text, status, chk) => ({ text, status, check: chk });

const CARDS = [
  card("wf-tray", "Ship the tray fix", "doing", [
    step("Plan", "done", check("reviewer", 1, "pass")),
    step("Build", "done", check("reviewer", 1, "pass")),
    step("Test", "doing", check("command", 2, "fail")),
    step("Verify", "planned", check("reviewer", 0, null)),
    step("Done", "planned", check("human", 0, null, true)),
  ]),
  card(
    "wf-driver",
    "Update the GPU driver",
    "blocked",
    [
      step("Back up the current driver", "done", check("command", 1, "pass")),
      step("Install the new driver", "failed", check("command", 3, "fail")),
      step("Confirm it loads", "planned", check("file_exists", 0, null)),
    ],
    {
      workflow: { name: "PC driver update", retryMax: 3 },
      checkpoint: {
        goal: "Newest stable driver installed",
        next: "",
        blocker: "Install the new driver failed its check: exit 1",
        refs: [],
      },
    },
  ),
  card("wf-notes", "Write the release notes", "doing", [
    step("Plan", "done", check("reviewer", 1, "pass")),
    step("Build", "done", check("reviewer", 1, "pass")),
    step("Test", "done", check("command", 1, "pass")),
    step("Verify", "done", check("screenshot_diff", 2, "pass")),
    step("Done", "doing", check("human", 0, null, true)),
  ]),
  card("plain-1", "Sort the downloads folder", "todo", [], { workflow: undefined, owner: "You" }),
];

const LANES = [
  ["todo", "Todo"],
  ["doing", "Doing"],
  ["blocked", "Blocked"],
  ["done", "Done"],
];

function page(cards) {
  return {
    columns: LANES.map(([lane, label]) => ({
      lane,
      label,
      cards: cards.filter((c) => c.lane === lane).map(({ lane: _, ...c }) => c),
    })),
    archived: [],
    stamp: 7,
    swept: null,
    queueNote: null,
  };
}

export function workflowBoard() {
  return page(CARDS);
}

/** The board before workflows had a face: no check, no workflow. */
export function plainBoard() {
  return page(
    CARDS.map(({ workflow: _, ...c }) => ({ ...c, steps: c.steps.map(({ check: __, ...s }) => s) })),
  );
}

const proof = (kind, verdict, reason, evidence, by, at) => ({
  kind,
  verdict,
  reason,
  evidence,
  by,
  atMs: T0 + at * MIN,
});

const PLAN = proof("reviewer", "pass", "The plan covers every ask and names its files.", ["Plan: notes from the merged changes"], "reviewer", 2);
const BUILD = proof("reviewer", "pass", "The draft reads clean and keeps to the template.", [], "reviewer", 9);
const TEST = proof("command", "pass", "exit 0", ["checked 42 links\n0 broken"], "shell", 14);
const SHOT1 = proof("screenshot_diff", "fail", "4% of pixels differ (at most 1%)", ["/shots/notes-after.png", "4000 of 100000 pixels"], "pixels", 18);
const SHOT2 = proof("screenshot_diff", "pass", "0.2% of pixels differ (at most 1%)", ["/shots/notes-after.png", "200 of 100000 pixels"], "pixels", 24);

export const WORKFLOW_PIPES = {
  "wf-notes": {
    id: "wf-notes",
    workflow: { id: "default", name: "Plan, build, test, verify", retryMax: 3, backoffS: 30 },
    steps: [
      { text: "Plan", status: "done", attempts: 1, proof: [PLAN] },
      { text: "Build", status: "done", attempts: 1, proof: [BUILD] },
      { text: "Test", status: "done", attempts: 1, proof: [TEST] },
      { text: "Verify", status: "done", attempts: 2, proof: [SHOT1, SHOT2] },
      { text: "Done", status: "doing", doneWhen: "You say the notes are done." },
    ],
    current: 4,
  },
};

export const WORKFLOW_TEMPLATES = [
  { id: "default", name: "Plan, build, test, verify", summary: "Every step checked before it counts.", vars: ["test_command"], steps: ["Plan", "Build", "Test", "Verify", "Done"] },
  { id: "code-change", name: "Code change", summary: "Branch, change, test, review.", vars: [], steps: [] },
  { id: "pc-driver-update", name: "PC driver update", summary: "Back up, install, confirm.", vars: [], steps: [] },
  { id: "game-mod-install", name: "Game mod install", summary: "Back up, install, launch.", vars: [], steps: [] },
];

/** A 240x136 thumbnail standing in for the Verify step's screenshot. */
export const SHOT_THUMB =
  "data:image/svg+xml;utf8," +
  encodeURIComponent(
    '<svg xmlns="http://www.w3.org/2000/svg" width="240" height="136"><rect width="240" height="136" fill="#16161a"/><rect x="16" y="16" width="120" height="12" fill="#d7263d"/><rect x="16" y="40" width="208" height="8" fill="#3a3a40"/><rect x="16" y="56" width="180" height="8" fill="#3a3a40"/><rect x="16" y="72" width="196" height="8" fill="#3a3a40"/></svg>',
  );
