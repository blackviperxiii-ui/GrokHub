// tauri-driver smoke test: start a mock model server, launch the built shell
// through WebDriver and send one chat. The mock model asks to write a file:
// the test checks that nothing is written and the model is not called again
// until Allow once is clicked, then waits for the file and the mocked reply.
//
//   node e2e/smoke.mjs <path to grokhub-shell binary>
//
// Needs `tauri-driver` on PATH (cargo install tauri-driver) and the platform
// driver: WebKitWebDriver on Linux, msedgedriver on Windows. macOS has none.
// Set SMOKE_NATIVE_DRIVER to that driver's path when it is not on PATH, and
// SMOKE_SCREENSHOT=<file.png> to keep a screenshot of the rendered reply.
// SMOKE_SHOTS=<folder> to keep one screenshot per page the run walks through.
// SMOKE_WEB=1 adds the web access step, which needs Playwright's Chromium.

import { execFileSync, spawn, spawnSync } from "node:child_process";
import { createRequire } from "node:module";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { connect as tlsConnect } from "node:tls";
import { homedir, tmpdir } from "node:os";
import { delimiter, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const REPLY = "Wrote the note for the smoke test";
const PROMPT = "write a note from the smoke test";
const NOTE = "smoke-note.txt";
const NOTE_TEXT = "written after Allow once";
const DRIVER = "http://127.0.0.1:4444";
// The Code tab's agent window: one message that writes a note in its
// session's folder and ticks a to-do.
const AGENT_PROMPT = "smoke agent window: write the session note";
const AGENT_NOTE = "agent-session-note.txt";
const AGENT_NOTE_TEXT = "written by the agent window's session";
const AGENT_TODO = "write the session note";
const AGENT_REPLY = "The session note is written";
// A second message in the same session, sent after the app has moved on.
const AGENT_PROMPT_2 = "smoke agent window: write the follow-up note";
const AGENT_NOTE_2 = "agent-session-follow-up.txt";
const AGENT_REPLY_2 = "The follow-up note is written";
// The Helpers tab's review, waive and commit: a session in a git project of
// its own writes a note, its review helper reports one blocker, and the
// person waives it, allows a planted key-shaped line and commits.
const SHIP_PROMPT = "smoke ship: write the ship note and review it";
const SHIP_NOTE = "ship-note.txt";
const SHIP_NOTE_TEXT = "written for the ship check";
const SHIP_REPLY = "The note is written and reviewed";
const SHIP_FINDING = "ship-note.txt:1 the note has no date";
const SHIP_KEY_FILE = "keys.txt";
// The secret scan's own test shape; not a real key.
const SHIP_KEY_LINE = 'token = "sk-abcdefghijklmnopqrstuv"';
// The start of the review helper's persona (crates/grokhub-agent/src/review.rs).
const REVIEW_PERSONA_START = "You are the review helper.";
// Where the stand-in for gh writes each command line it was started with.
const GH_CALLS = "gh-calls.log";

const binary = process.argv[2];
if (!binary) {
  console.error("usage: node e2e/smoke.mjs <path to grokhub-shell binary>");
  process.exit(2);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function sse(events) {
  return events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join("");
}

function toolCall(callId, name, args) {
  const item = { type: "function_call", call_id: callId, name, arguments: JSON.stringify(args) };
  return [
    { type: "response.output_item.done", item },
    {
      type: "response.completed",
      response: { usage: { input_tokens: 3, output_tokens: 5 }, output: [item] },
    },
  ];
}

// The loop holds a change to its done list ("the asked change is made",
// "result checked"), as with a real model: write the note, re-read it, tick
// the checklist, then reply in two pieces.
function mockReply(callNumber, body) {
  // The Team page's agent answers the message the person's chat hands it;
  // the chat asks it once, then passes the answer on.
  if (body.includes(`You are ${TEAM_NAME}, one of the person's agents`)) return textReply(TEAM_ANSWER);
  // The agent a paired computer messages through the hub.
  if (body.includes(`You are ${PEER_AGENT}, one of the person's agents`)) return textReply(PEER_ANSWER);
  if (body.includes(TEAM_ASK)) {
    if (!body.includes("smoke-team-ask")) {
      return toolCall("smoke-team-ask", "message_agent", { agent: TEAM_ID, message: TEAM_QUESTION });
    }
    return textReply(TEAM_REPLY);
  }
  // The Pulse writer's two calls: the taste note, then one post.
  if (body.includes("You keep a short note on what one person likes")) {
    return textReply("They like smoke tests and shell news.");
  }
  if (body.includes("You write one post for a person's news feed")) {
    return textReply(JSON.stringify(PULSE_POST));
  }
  if (body.includes("You suggest ideas for one person's Pulse")) {
    return textReply(JSON.stringify([PULSE_IDEA]));
  }
  if (body.includes(WEB_PROMPT)) return textReply(WEB_REPLY);
  // The review helper: one blocker, then it is done.
  if (body.includes(REVIEW_PERSONA_START)) {
    if (!body.includes("smoke-review-findings")) {
      return toolCall("smoke-review-findings", "report_findings", {
        findings: [{ severity: "high", text: SHIP_FINDING }],
      });
    }
    return textReply("One thing must be fixed before this ships.");
  }
  // A lead in the ship project: plan, write the note, read it back, start
  // a review helper, then reply.
  if (body.includes(SHIP_PROMPT)) {
    if (!body.includes("smoke-ship-plan")) {
      return toolCall("smoke-ship-plan", "exit_plan_mode", { plan: `1. Write ${SHIP_NOTE}\n2. Review it` });
    }
    if (!body.includes("smoke-ship-write")) {
      return toolCall("smoke-ship-write", "write", { path: SHIP_NOTE, content: SHIP_NOTE_TEXT });
    }
    if (!body.includes("smoke-ship-read")) {
      return toolCall("smoke-ship-read", "read_file", { target_file: SHIP_NOTE });
    }
    if (!body.includes("smoke-ship-review")) {
      return toolCall("smoke-ship-review", "spawn_subagent", {
        type: "review",
        prompt: "Check the note against the plan.",
      });
    }
    return textReply(SHIP_REPLY);
  }
  // Before the first agent prompt, which this turn carries as history.
  if (body.includes(AGENT_PROMPT_2)) {
    if (!body.includes("smoke-agent-follow-up")) {
      return toolCall("smoke-agent-follow-up", "write", { path: AGENT_NOTE_2, content: AGENT_NOTE_TEXT });
    }
    // The agent loop counts a write as unchecked until the file is read back,
    // and re-plans a turn that ends without that check, so read it back.
    if (!body.includes("smoke-agent-follow-up-read")) {
      return toolCall("smoke-agent-follow-up-read", "read_file", { target_file: AGENT_NOTE_2 });
    }
    return textReply(AGENT_REPLY_2);
  }
  if (body.includes(AGENT_PROMPT)) {
    // A new agent-window session is a lead: it plans first and stays
    // read-only until its plan is approved.
    if (!body.includes("smoke-agent-plan")) {
      return toolCall("smoke-agent-plan", "exit_plan_mode", {
        plan: `1. Write ${AGENT_NOTE}\n2. Tick the to-do`,
      });
    }
    if (!body.includes("smoke-agent-write")) {
      return toolCall("smoke-agent-write", "write", { path: AGENT_NOTE, content: AGENT_NOTE_TEXT });
    }
    if (!body.includes("smoke-agent-read")) {
      return toolCall("smoke-agent-read", "read_file", { target_file: AGENT_NOTE });
    }
    if (!body.includes("smoke-agent-todo")) {
      return toolCall("smoke-agent-todo", "todo_write", {
        todos: [{ id: "1", content: AGENT_TODO, status: "completed" }],
      });
    }
    return textReply(AGENT_REPLY);
  }
  // Supervised desktop session: types a delete that AutoBackup runs (no card).
  if (body.includes(EP_PROMPT)) {
    const asks = mockSeen.filter((c) => c.path === "/v1/responses" && c.body.includes(EP_PROMPT)).length;
    if (asks <= 1) return toolCall("smoke-ep", "type", { text: EP_TEXT });
    return textReply(EP_REPLY);
  }
  // Desktop Always: type a delete; AutoBackup snapshots + removes ~/old, no card.
  if (body.includes(DESK_PROMPT)) {
    if (!body.includes("smoke-desk")) return toolCall("smoke-desk", "type", { text: DESK_TEXT });
    return textReply(DESK_REPLY);
  }
  // Checked after the desktop prompt, whose body carries this turn as history.
  if (body.includes(PLAN_PROMPT)) {
    if (body.includes("smoke-plan-exit")) return textReply(PLAN_REPLY);
    if (body.includes("smoke-plan-write")) {
      return toolCall("smoke-plan-exit", "exit_plan_mode", { plan: PLAN_TEXT });
    }
    return toolCall("smoke-plan-write", "write", { path: "plan-note.txt", content: "no" });
  }
  if (callNumber === 1) return toolCall("smoke-write", "write", { path: NOTE, content: NOTE_TEXT });
  if (callNumber === 2) return toolCall("smoke-read", "read_file", { target_file: NOTE });
  if (callNumber === 3) {
    return toolCall("smoke-todo", "todo_write", {
      todos: [
        { id: "1", content: "the asked change is made", status: "completed" },
        { id: "2", content: "result checked", status: "completed" },
      ],
    });
  }
  return textReply(REPLY);
}

function textReply(text) {
  const half = text.length >> 1;
  return [
    { type: "response.output_text.delta", delta: text.slice(0, half) },
    { type: "response.output_text.delta", delta: text.slice(half) },
    {
      type: "response.completed",
      response: { usage: { input_tokens: 3, output_tokens: 5 }, output: [] },
    },
  ];
}

let mockSeen = [];

/** True when some model call carried the automation's instructions. */
function mockRunPrompt() {
  return mockSeen.some((c) => c.body.includes(AUTOMATION));
}

/** While set, the mock holds its answer to the agent window's first call, so
 * the test can act while that reply is still running. */
let agentHold = null;

function startMock() {
  const seen = [];
  mockSeen = seen;
  const server = createServer((req, res) => {
    if (req.url.startsWith("/pulse/")) return pulseFixture(req, res);
    let body = "";
    req.on("data", (chunk) => (body += chunk));
    req.on("end", () => {
      seen.push({ path: req.url, auth: req.headers.authorization, body });
      const calls = seen.filter((c) => c.path === "/v1/responses").length;
      const payload = sse(mockReply(calls, body));
      const answer = () => {
        res.writeHead(200, {
          "Content-Type": "text/event-stream",
          "Content-Length": Buffer.byteLength(payload),
          Connection: "close",
        });
        res.end(payload);
      };
      if (agentHold && body.includes(AGENT_PROMPT)) void agentHold.then(answer);
      else answer();
    });
  });
  return new Promise((ok) =>
    server.listen(0, "127.0.0.1", () => ok({ server, seen, port: server.address().port })),
  );
}

// The Pulse writer's network (GROKHUB_SHELL_PULSE_NET): a Hacker News search
// with one story about the smoke topic, the story's page, and its image.
const PULSE_TOPIC = "smoke news";
const PULSE_STORY = "https://smoke.example.com/story";
const PULSE_IMAGE = "https://smoke.example.com/hero.jpg";
const PULSE_TITLE = "Smoke news: the shell writes its own feed";
const PULSE_POST = {
  title: PULSE_TITLE,
  snippet: `The shell now writes [its own feed posts](${PULSE_STORY}) from free sources.`,
  icon: "🚀",
  why: "You asked for smoke news.",
};

// The idea writer's one idea, after the feed run.
const PULSE_IDEA = {
  title: "Smoke news weekly digest",
  description: "I can gather the week's smoke news into one Friday digest.",
  emoji: "🛠️",
  category: "productivity",
  action: "every Friday at 5, gather the week's smoke news into a digest",
};

function pulseFixture(req, res) {
  const url = new URL(req.url, "http://127.0.0.1");
  const asked = url.searchParams.get("url") ?? "";
  const kind = url.pathname.slice("/pulse/".length);
  let type = "text/html";
  let body = null;
  let askedHost = "";
  try {
    askedHost = new URL(asked).hostname;
  } catch {}
  if (kind === "source" && (askedHost === "hn.algolia.com" || askedHost.endsWith(".hn.algolia.com"))) {
    type = "application/json";
    body = JSON.stringify({
      hits: [
        {
          title: "Smoke news: a shell that writes its own feed",
          url: PULSE_STORY,
          points: 99,
          num_comments: 3,
          created_at_i: Math.floor(Date.now() / 1000) - 600,
          objectID: "1",
        },
      ],
    });
  } else if (kind === "page" && asked === PULSE_STORY) {
    body = `<html><head><meta property="og:image" content="${PULSE_IMAGE}"></head><body><p>Smoke news.</p></body></html>`;
  } else if (kind === "image" && asked === PULSE_IMAGE) {
    type = "image/jpeg";
    body = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "fixtures", "smoke-hero.jpg"));
  }
  if (body === null) {
    res.writeHead(404, { Connection: "close" });
    return res.end();
  }
  res.writeHead(200, { "Content-Type": type, Connection: "close" });
  res.end(body);
}

async function wd(method, path, body, retried = false) {
  const res = await fetch(`${DRIVER}${path}`, {
    method,
    headers: { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const json = await res.json();
  if (!res.ok) {
    // WebKitGTK refuses a click or type on an element that is still moving (a
    // page just opened, a post just landed, text reflowing) as "not
    // interactable" / "not focusable". Wait for it to sit still and try
    // again; one that never does still fails.
    const act = /^(\/session\/[^/]+)\/element\/([^/]+)\/(click|value)$/.exec(path);
    if (act && json.value?.error === "element not interactable" && !retried) {
      const [, s, el] = act;
      await waitFor("the element to sit still", async () => ((await settled(s, el)) ? true : null), 10000);
      return wd(method, path, body, true);
    }
    throw new Error(`${method} ${path}: ${JSON.stringify(json.value)}`);
  }
  return json.value;
}

async function waitFor(what, fn, timeoutMs = 30000) {
  const end = Date.now() + timeoutMs;
  let last;
  while (Date.now() < end) {
    try {
      const value = await fn();
      if (value) return value;
    } catch (err) {
      last = err;
    }
    await sleep(250);
  }
  throw new Error(`timed out waiting for ${what}${last ? `: ${last.message}` : ""}`);
}

// New cards rise in from opacity 0 (styles.css rise-in), and WebDriver reads
// an invisible element's text as "". Read until the card is visible and says
// what it should, then return what it said last.
async function cardText(s, card, ok, timeoutMs = 5000) {
  const end = Date.now() + timeoutMs;
  let text = "";
  while (Date.now() < end) {
    text = await wd("GET", `${s}/element/${card}/text`);
    if (ok(text)) break;
    await sleep(100);
  }
  return text;
}

const ELEMENT = "element-6066-11e4-a52e-4f735466cecf";
const AUTOMATION = "every day at 7am say hello from the smoke test";
const MEMORY_NOTE = "the smoke test likes kumquats";
const PULSE_ACTION = "close every done card on the smoke workboard";
const JOURNAL_QUESTION = "Should the smoke test ship the shell first?";
// The app reads this as a plan with no picker (intent_tests.rs pins it).
const PLAN_PROMPT = "make a plan to tidy the smoke notes";
const PLAN_TEXT = "1. Read the smoke notes. 2. Merge the duplicates.";
const PLAN_REPLY = "Plan approved, ready to tidy";
const DESK_PROMPT = "clear out the old folder from the terminal";
const DESK_TEXT = "rm -rf ~/old";
const DESK_REPLY = "Cleared the old folder";
const EP_PROMPT = "tidy the old folder as a watched session";
const EP_TEXT = "rm -rf ~/old";
const EP_REPLY = "Cleared the old folder in the session";
const OLD_FOLDER = join(homedir(), "old");
const WEB_PROMPT = "hello from the browser smoke test";
const TEAM_NAME = "Smoke researcher";
const TEAM_ID = "smoke-researcher";
const TEAM_ASK = "ask the smoke researcher which router reaches the garden";
const TEAM_QUESTION = "Which router reaches the garden?";
const TEAM_ANSWER = "The mesh kit, with one unit by the back door.";
const TEAM_REPLY = "The researcher says the mesh kit reaches it";
const WEB_REPLY = "Hello, browser";
const PEER_AGENT = "Smoke front desk";
const PEER_AGENT_ID = "smoke-front-desk";
const PEER_PC = "smoke-laptop";
const PEER_PC_NAME = "Smoke laptop";
const PEER_QUESTION = "When does the garden shop open?";
const PEER_ANSWER = "Nine to five, every day but Monday.";

async function find(s, css) {
  const el = await wd("POST", `${s}/element`, { using: "css selector", value: css });
  return el[ELEMENT];
}

async function click(s, css) {
  await wd("POST", `${s}/element/${await find(s, css)}/click`, {});
}

/** Centres the element first, for a card a sticky heading can cover after a scroll. */
async function clickCentered(s, css) {
  const id = await find(s, css);
  await wd("POST", `${s}/execute/sync`, {
    script: "arguments[0].scrollIntoView({block:'center', inline:'nearest'});",
    args: [{ [ELEMENT]: id }],
  }).catch(() => undefined);
  await wd("POST", `${s}/element/${id}/click`, {});
}

/** A view by its label, so adding a view moves no test. The rail holds the
 * main views; any other opens from the rail's More list, after which the rail
 * gives it a slot of its own, marked as the current page. */
// Waits for the item, since Pulse shows only once the capability report loads.
// Right after a turn ends the window can still be moving (the reply settles,
// a card leaves), and WebKitGTK then refuses the click as "not interactable".
// So click only once the item sits still, and click again until it is current.
const RAIL = "//nav[@aria-label='Views']";
async function tab(s, label) {
  const button = `${RAIL}//button[normalize-space()='${label}']`;
  const option = `//div[@aria-label='More pages']//li[@role='option'][normalize-space()='${label}']`;
  const one = async (xpath) => (await wd("POST", `${s}/elements`, { using: "xpath", value: xpath }))[0];
  await waitFor(`the ${label} view`, async () => {
    if (await one(`${button}[@aria-current='page']`)) return true;
    const el = (await one(button)) ?? (await one(option));
    if (el) {
      if (await settled(s, el[ELEMENT])) await wd("POST", `${s}/element/${el[ELEMENT]}/click`, {});
      return null;
    }
    const more = await one(`${RAIL}//button[@aria-haspopup='dialog']`);
    if (more && !(await one("//div[@aria-label='More pages']")) && (await settled(s, more[ELEMENT]))) {
      await wd("POST", `${s}/element/${more[ELEMENT]}/click`, {});
    }
    return null;
  });
}

/** Waits until the view `label` is the rail's current page. A page stays
 * mounted once opened, so finding its content proves nothing about what shows. */
async function onView(s, label) {
  await waitFor(`the ${label} view`, () =>
    wd("POST", `${s}/element`, {
      using: "xpath",
      value: `${RAIL}//button[normalize-space()='${label}'][@aria-current='page']`,
    }),
  );
}

/** Opens a Code window side tab (Projects / Editor / Tests / Skills / Helpers). */
async function codeSideTab(s, label) {
  const button =
    "//div[contains(@class,'code-side-tabs')][@role='tablist']//button[@role='tab'][normalize-space()='" +
    label +
    "']";
  const one = async () => (await wd("POST", `${s}/elements`, { using: "xpath", value: button }))[0];
  await waitFor(`the Code ${label} tab`, async () => {
    const el = await one();
    if (!el) return null;
    if ((await wd("GET", `${s}/element/${el[ELEMENT]}/attribute/aria-selected`)) === "true") return true;
    if (await settled(s, el[ELEMENT])) await wd("POST", `${s}/element/${el[ELEMENT]}/click`, {});
    return null;
  });
}

/** Scrolls the element into view and is true once it sits still there for
 * 300 ms, so a click lands on it. */
async function settled(s, el) {
  const where = () =>
    wd("POST", `${s}/execute/sync`, {
      script:
        "arguments[0].scrollIntoView({ block: 'center' }); const r = arguments[0].getBoundingClientRect(); return [r.x, r.y];",
      args: [{ [ELEMENT]: el }],
    });
  const [x, y] = await where();
  await sleep(300);
  const [x2, y2] = await where();
  return x === x2 && y === y2;
}

/** Types `text` into a text box and reads it back until the box holds exactly
 * that. A chat's cards animate in a view transition, which commits a beat
 * after it starts; a commit that lands mid-typing puts back the box's value
 * and focus from when it started, so keystrokes go missing. Clear and type
 * again until the text sticks. */
async function typeInto(s, el, text) {
  await waitFor(`the box to hold ${JSON.stringify(text)}`, async () => {
    if (!(await settled(s, el))) return null;
    await wd("POST", `${s}/element/${el}/clear`, {});
    await wd("POST", `${s}/element/${el}/value`, { text });
    await sleep(300);
    return (await wd("GET", `${s}/element/${el}/property/value`)) === text ? true : null;
  });
}

/** What sits on top of the element's middle, for a refused click. */
async function onTop(s, el) {
  return wd("POST", `${s}/execute/sync`, {
    script:
      "const r = arguments[0].getBoundingClientRect(); const hit = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2); return hit ? `${hit.tagName.toLowerCase()}.${hit.className} at ${Math.round(r.x)},${Math.round(r.y)}` : 'nothing';",
    args: [{ [ELEMENT]: el }],
  });
}

/** Clicks the element once it sits still. When a turn ends, the composer row
 * changes (Stop turns back into Send, the chip row comes in) and the session
 * switch and panel above it move up; a click sent mid-move is refused as
 * "element click intercepted" or lands on whatever moved under it. So wait
 * until the element holds its place, and while something else still covers
 * it, say what and wait for it to go. */
async function clickStill(s, el, what) {
  await waitFor(`${what} to take a click`, async () => {
    if (!(await settled(s, el))) return null;
    try {
      await wd("POST", `${s}/element/${el}/click`, {});
    } catch (err) {
      if (!err.message.includes("element click intercepted")) throw err;
      throw new Error(`${what} is under ${await onTop(s, el)}`);
    }
    return true;
  });
}

/** Waits for a turn to end: a finished reply holds `text` (a session's reply
 * goes on to say what waits) and the composer shows Send again (Stop while
 * the turn runs). */
async function turnOver(s, text) {
  await waitFor(`the reply ${JSON.stringify(text)} and Send`, async () => {
    // Only the Chat tab's own log and composer: the Code tab's agent window
    // has a second pair once that tab has opened.
    const replies = await wd("POST", `${s}/elements`, {
      using: "css selector",
      value: "section[aria-label='Chat'] .bubble.assistant:not(.streaming)",
    });
    let seen = false;
    for (const el of replies) {
      if ((await wd("GET", `${s}/element/${el[ELEMENT]}/text`)).includes(text)) seen = true;
    }
    if (!seen) return false;
    const send = await wd("POST", `${s}/elements`, {
      using: "xpath",
      value:
        "//section[@aria-label='Chat']//form[contains(@class,'composer')]//button[@type='submit'][normalize-space()='Send']",
    });
    return send.length === 1;
  });
}

/** The top-row category each Settings page sits in (src/sections.ts). */
const SETTINGS_CATEGORY = {
  Account: "Account",
  Appearance: "Look & feel",
  Defaults: "AI & chat",
  Personality: "AI & chat",
  Playbooks: "AI & chat",
  Pulse: "AI & chat",
  "Local AI": "AI & chat",
  General: "Your PC",
  Behavior: "Your PC",
  Background: "Your PC",
  "Privacy & data": "Privacy & safety",
  Permissions: "Privacy & safety",
  "Web access": "Privacy & safety",
  About: "Help & updates",
  Labs: "Help & updates",
};

/** A Settings section by its label: its category in the top row, then the
 * page in the side menu. */
async function section(s, label) {
  const category = SETTINGS_CATEGORY[label];
  if (!category) throw new Error(`no Settings category for ${label}`);
  const tab = await waitFor(`the ${category} category`, () =>
    wd("POST", `${s}/element`, {
      using: "xpath",
      value: `//nav[contains(@class,'settings-tabs')]/button[normalize-space()='${category}']`,
    }),
  );
  await wd("POST", `${s}/element/${tab[ELEMENT]}/click`, {});
  const el = await waitFor(`the ${label} section`, () =>
    wd("POST", `${s}/element`, {
      using: "xpath",
      value: `//nav[contains(@class,'settings-nav')]/button[normalize-space()='${label}']`,
    }),
  );
  await wd("POST", `${s}/element/${el[ELEMENT]}/click`, {});
}

async function textOf(s, css) {
  return wd("GET", `${s}/element/${await find(s, css)}/text`);
}

/** With SMOKE_SHOTS set, a screenshot of the window as it is now. */
async function shot(s, name) {
  const dir = process.env.SMOKE_SHOTS;
  if (!dir) return;
  await sleep(400);
  mkdirSync(dir, { recursive: true });
  const png = await wd("GET", `${s}/screenshot`);
  writeFileSync(join(dir, `${name}.png`), Buffer.from(png, "base64"));
}

/** Grow the window so Settings → Local AI fits Get engine + draft offer. */
async function setWindowSize(s, width, height) {
  await wd("POST", `${s}/window/rect`, { x: 0, y: 0, width, height }).catch(() => undefined);
}

async function scrollIntoView(s, css) {
  const id = await find(s, css);
  await wd("POST", `${s}/execute/sync`, {
    script: "arguments[0].scrollIntoView({block:'start', inline:'nearest'});",
    args: [{ [ELEMENT]: id }],
  }).catch(() => undefined);
}

/** Scrolls the element an XPath finds to the middle of its scroll box, for a screenshot. */
async function scrollToXp(s, xpath) {
  const els = await wd("POST", `${s}/elements`, { using: "xpath", value: xpath }).catch(() => []);
  if (!els[0]) return;
  await wd("POST", `${s}/execute/sync`, {
    script: "arguments[0].scrollIntoView({block:'center', inline:'nearest'});",
    args: [els[0]],
  }).catch(() => undefined);
}

/** True when this run should capture Windows Local AI engine-install proof. */
function windowsEngineProof() {
  return Boolean(process.env.SMOKE_SHOTS) && process.platform === "win32";
}

// Automations: add one from plain text, check it lands in the cabin's
// automations.json, then Run now and wait for the mocked reply on its row.
async function automations(s, config) {
  await tab(s, "Automations");
  const input = await waitFor("the automations page", () => find(s, "input[aria-label='New automation']"));
  await typeInto(s, input, AUTOMATION);
  await click(s, "form.add button[type='submit']");
  const summary = await waitFor("the new automation", async () => {
    const t = await textOf(s, ".card.automation .card-status");
    return t.startsWith("daily at 07:00") ? t : null;
  });
  console.log(`automation added: ${JSON.stringify(summary)}`);
  const saved = JSON.parse(readFileSync(join(config, "automations.json"), "utf8"));
  if (saved.length !== 1 || saved[0].schedule !== "daily" || saved[0].time !== "07:00") {
    throw new Error(`automations.json holds ${JSON.stringify(saved)}`);
  }

  await click(s, ".card.automation .card-buttons button");
  const result = await waitFor("the run's reply", async () => {
    const t = await textOf(s, ".card.automation .card-detail");
    return t.includes(REPLY) ? t : null;
  });
  await shot(s, "automations");
  console.log(`run now replied: ${JSON.stringify(result)}`);
  const after = JSON.parse(readFileSync(join(config, "automations.json"), "utf8"));
  if (after[0].runCount !== 1 || after[0].health?.outcome !== "ok") {
    throw new Error(`the run was not recorded: ${JSON.stringify(after[0])}`);
  }
  const ran = mockRunPrompt();
  if (!ran) throw new Error("the model never got the automation's instructions");
}

// Personal: open Notes files, Remember a line, check it lands in the work
// folder's MEMORY.md, then search for it the way chat recall would.
async function memory(s, workspace) {
  await tab(s, "Personal");
  // Tabs + Reflect/Restore sit above the notes <details>, which starts open
  // since #1821: a click on its summary would close it, so open it only if shut.
  await waitFor("the personal page", () => find(s, ".memory-files summary"));
  await wd("POST", `${s}/execute/sync`, {
    script: "const d = document.querySelector('.memory-files details'); if (d) d.open = true;",
    args: [],
  });
  const input = await waitFor("the notes files", () => find(s, "input[aria-label='New note']"));
  await typeInto(s, input, MEMORY_NOTE);
  await click(s, ".memory-files form.add button[type='submit']");
  // Status is role=status; AMR-on installs also show a banner in p.note.
  await waitFor("the remembered note", async () => {
    const t = await textOf(s, ".memory [role='status']");
    return t.startsWith("Remembered in workspace") ? t : null;
  });
  const file = readFileSync(join(workspace, "MEMORY.md"), "utf8");
  if (file !== `${MEMORY_NOTE}\n`) throw new Error(`MEMORY.md says ${JSON.stringify(file)}`);
  console.log(`note remembered: ${JSON.stringify(file)}`);

  const search = await find(s, "input[aria-label='Search memory']");
  await typeInto(s, search, "kumquats");
  await click(s, ".memory-files form.add:last-of-type button[type='submit']");
  const hit = await waitFor("the search hit", async () => {
    const t = await textOf(s, ".card.hit .card-detail");
    return t === MEMORY_NOTE ? t : null;
  });
  await shot(s, "memory");
  console.log(`search found: ${JSON.stringify(hit)}`);
}

// Connectors: an mcp.json entry for the fake stdio server shows as not
// checked, connects with its one tool on Check all, and leaves mcp.json only
// after the Disconnect question is answered.
async function connectors(s, config) {
  const script = join(dirname(fileURLToPath(import.meta.url)), "fake-mcp.mjs");
  const mcpFile = join(config, "mcp.json");
  writeFileSync(
    mcpFile,
    JSON.stringify({ mcpServers: { box: { command: process.execPath, args: [script] } } }),
  );
  await tab(s, "MCPs & Connectors");
  await waitFor("the connector row", async () => {
    const t = await textOf(s, ".card.connector .card-status");
    return t === "Not checked" ? t : null;
  });
  await click(s, ".connectors > .card-buttons button");
  const status = await waitFor("the connected row", async () => {
    const t = await textOf(s, ".card.connector .card-status");
    return t === "Connected · 1 tool" ? t : null;
  });
  await shot(s, "connectors");
  console.log(`connector checked: ${JSON.stringify(status)}`);

  await click(s, ".card.connector button.quiet.danger");
  await waitFor("the disconnect question", () => find(s, ".card.connector [role='group']"));
  if (!readFileSync(mcpFile, "utf8").includes("fake-mcp.mjs")) {
    throw new Error("the entry left mcp.json before the question was answered");
  }
  await click(s, ".card.connector [role='group'] button.danger");
  await waitFor("the disconnected status", async () => {
    const t = await textOf(s, ".connectors p.status");
    return t === "Disconnected box" ? t : null;
  });
  const saved = readFileSync(mcpFile, "utf8");
  if (saved.includes("fake-mcp.mjs")) throw new Error(`mcp.json still has box: ${saved}`);
  console.log("connector disconnected after the OK");
}

// Pulse: a post and an idea in the cabin's updates.json show on Feed and
// For You. Like on the post writes the ledger line to memory/pulse-ledger.md.
// Saving the feed instructions makes the writer post at once: it reads the
// mocked sources, asks the mocked model, and caches the story's image, which
// opens in the lightbox. Not interested, in the post's corner menu, takes the
// first post away at once. After the post the idea writer adds one idea; its
// row reads Like, Let's do it, its corner has the menu and Dismiss, and Like
// is kept for the next run. A click on the seeded idea's row puts its action in the chat box,
// unsent.
async function pulse(s, config) {
  const now = Date.now();
  const cards = [
    {
      id: "smoke-post",
      kind: "automation_done",
      title: "Smoke board summary",
      body: "Three cards moved to done.",
      createdAt: now - 120000,
      status: "unread",
    },
    {
      id: "smoke-idea",
      kind: "idea",
      title: "Tidy the smoke workboard",
      body: "Close the done cards.",
      createdAt: now - 60000,
      status: "unread",
      prompt: PULSE_ACTION,
    },
  ];
  writeFileSync(join(config, "updates.json"), JSON.stringify(cards));
  writeFileSync(
    join(config, "interests.json"),
    JSON.stringify({ topics: [{ topic: PULSE_TOPIC, source: "explicit", weight: 60 }], seeded: true }),
  );
  await tab(s, "Pulse");
  await waitFor("the feed post", async () => {
    const t = await textOf(s, ".pulse .feed-card .feed-title");
    return t === "Smoke board summary" ? t : null;
  });
  const post = "//li[@aria-label='Smoke board summary']";
  await click(s, ".pulse .feed-card .feed-foot button[aria-label='Like']");
  await waitFor("the loved post", async () => {
    const el = await find(s, ".pulse .feed-card .feed-foot button[aria-label='Like']");
    return (await wd("GET", `${s}/element/${el}/attribute/aria-pressed`)) === "true";
  });
  const ledger = readFileSync(join(config, "memory", "pulse-ledger.md"), "utf8");
  if (!ledger.includes('pulse: liked "Smoke board summary" reason=liked')) {
    throw new Error(`pulse-ledger.md says ${JSON.stringify(ledger)}`);
  }
  console.log(`ledger line: ${JSON.stringify(ledger.trim())}`);

  await click(s, ".pulse button[aria-label='Edit feed instructions']");
  const prompt = await waitFor("the instructions box", () => find(s, "#feed-prompt"));
  await waitFor("the default instructions", async () =>
    (await wd("GET", `${s}/element/${prompt}/property/value`)) ? true : null,
  );
  await typeInto(s, prompt, "Smoke news, please.");
  await shot(s, "pulse-instructions");
  const save = await wd("POST", `${s}/element`, {
    using: "xpath",
    value: "//div[@aria-label='Edit feed instructions']//button[normalize-space()='Save']",
  });
  await wd("POST", `${s}/element/${save[ELEMENT]}/click`, {});
  await waitFor(
    "the written post",
    async () => {
      const el = await wd("POST", `${s}/element`, {
        using: "xpath",
        value: `//li[@aria-label=${JSON.stringify(PULSE_TITLE)}]//button[@aria-label='Open image 1']`,
      });
      return el[ELEMENT];
    },
    60000,
  );
  const state = JSON.parse(readFileSync(join(config, "pulse-writer.json"), "utf8"));
  if (state.prompt !== "Smoke news, please." || state.queued) {
    throw new Error(`pulse-writer.json says ${JSON.stringify(state)}`);
  }
  console.log(`writer posted ${JSON.stringify(PULSE_TITLE)} after the save`);
  await shot(s, "pulse");

  await click(s, ".pulse .media-item");
  await waitFor("the lightbox", () => find(s, ".lightbox img"));
  await shot(s, "pulse-lightbox");
  const close = await wd("POST", `${s}/element`, {
    using: "xpath",
    value: "//div[contains(@class,'lightbox')]//button[normalize-space()='Close']",
  });
  await wd("POST", `${s}/element/${close[ELEMENT]}/click`, {});

  // Not interested sits in the corner menu and drops the post immediately.
  const more = await wd("POST", `${s}/element`, { using: "xpath", value: `${post}//button[@aria-label='More']` });
  await wd("POST", `${s}/element/${more[ELEMENT]}/click`, {});
  const notInterested = await waitFor("the Not interested item", async () => {
    const el = await wd("POST", `${s}/elements`, {
      using: "xpath",
      value: `${post}//*[@role='menuitem'][normalize-space()='Not interested']`,
    });
    return el[0]?.[ELEMENT] ?? null;
  });
  await wd("POST", `${s}/element/${notInterested}/click`, {});
  await waitFor("the dropped post", async () => {
    const left = await wd("POST", `${s}/elements`, { using: "xpath", value: post });
    return left.length === 0;
  });
  console.log("not interested took the post away");

  const ideas = await wd("POST", `${s}/element`, {
    using: "xpath",
    value: "//div[@aria-label='Pulse view']/button[normalize-space()='For You']",
  });
  await wd("POST", `${s}/element/${ideas[ELEMENT]}/click`, {});
  // The idea writer ran after the feed post: its idea leads, with no header.
  const written = `//li[@aria-label=${JSON.stringify(PULSE_IDEA.title)}]`;
  await waitFor(
    "the written idea",
    async () => {
      await wd("POST", `${s}/element/${ideas[ELEMENT]}/click`, {});
      const el = await wd("POST", `${s}/elements`, { using: "xpath", value: written });
      return el.length === 1 ? true : null;
    },
    60000,
  );
  const menus = await wd("POST", `${s}/elements`, {
    using: "xpath",
    value: `${written}//button[@aria-label='More']`,
  });
  if (menus.length !== 1) throw new Error(`the idea has ${menus.length} corner menus`);
  const dismiss = await wd("POST", `${s}/elements`, {
    using: "xpath",
    value: `${written}//button[@aria-label='Dismiss']`,
  });
  if (dismiss.length !== 1) throw new Error(`the idea has ${dismiss.length} Dismiss buttons`);
  const rowButtons = await wd("POST", `${s}/elements`, {
    using: "xpath",
    value: `${written}//div[contains(@class,'card-row')]/button`,
  });
  const labels = [];
  for (const b of rowButtons) {
    const t = await wd("GET", `${s}/element/${b[ELEMENT]}/text`);
    labels.push(t.replace(/[\u2661\u2665]/g, "").trim());
  }
  if (labels.join("|") !== "Like|Let's do it") {
    throw new Error(`the idea buttons say ${JSON.stringify(labels)}`);
  }
  await shot(s, "pulse-ideas");
  await wd("POST", `${s}/element/${rowButtons[0][ELEMENT]}/click`, {});
  await waitFor("Like kept for the next run", async () => {
    try {
      const state = JSON.parse(readFileSync(join(config, "pulse-ideas.json"), "utf8"));
      return state.moreLike?.[0] === PULSE_IDEA.title ? true : null;
    } catch {
      return null;
    }
  });
  console.log(`idea row: ${labels.join(", ")}; Like kept for the next run`);

  // The rows stay disabled until Like has returned, and the kept
  // file is written before it does, so a click right away can land on a
  // disabled row and do nothing.
  const run = await waitFor("the idea row, enabled", async () => {
    const el = await wd("POST", `${s}/element`, {
      using: "xpath",
      value: "//li[contains(@aria-label,'smoke workboard')]//button[contains(@class,'idea-main')]",
    });
    return (await wd("GET", `${s}/element/${el[ELEMENT]}/enabled`)) ? el[ELEMENT] : null;
  });
  const calls = mockSeen.length;
  await wd("POST", `${s}/element/${run}/click`, {});
  const box = await waitFor("the chat box", () => find(s, "textarea[aria-label='Message']"));
  let seen;
  const filled = await waitFor("the filled chat box", async () => {
    seen = await wd("GET", `${s}/element/${box}/property/value`);
    return seen === PULSE_ACTION ? seen : null;
  }).catch((err) => {
    const held = seen === undefined ? "could not be read" : `held ${JSON.stringify(seen)}`;
    throw new Error(`${err.message}; the box ${held}`);
  });
  await sleep(1000);
  if (mockSeen.length !== calls) throw new Error("Let's do it sent the idea without the person");
  console.log(`let's do it filled the chat box: ${JSON.stringify(filled)}`);
}

// Journal: a question added here lands in the cabin's decisions.json, and To
// mission links it to a chat and puts the mission prompt in the chat box,
// unsent. The box is emptied after (Ctrl+A, Backspace, so React sees it) for
// the next step.
async function journal(s, config) {
  await tab(s, "Journal");
  const input = await waitFor("the question box", () =>
    find(s, ".journal-add input"),
  );
  await typeInto(s, input, JOURNAL_QUESTION);
  await click(s, ".journal-add button[type='submit']");
  const mission = await waitFor("the question's To mission", async () => {
    const el = await wd("POST", `${s}/element`, {
      using: "xpath",
      value: `//li[@aria-label='${JOURNAL_QUESTION}']//button[normalize-space()='To mission']`,
    });
    return el[ELEMENT];
  });
  const calls = mockSeen.length;
  await wd("POST", `${s}/element/${mission}/click`, {});
  const box = await waitFor("the chat box", () => find(s, "textarea[aria-label='Message']"));
  const filled = await waitFor("the mission prompt", async () => {
    const v = await wd("GET", `${s}/element/${box}/property/value`);
    return v.startsWith(`Mission from my decision journal: ${JOURNAL_QUESTION}`) ? v : null;
  });
  const saved = await waitFor("the investigating entry", async () => {
    const entries = JSON.parse(readFileSync(join(config, "decisions.json"), "utf8"));
    const entry = entries.find((e) => e.question === JOURNAL_QUESTION);
    return entry?.status === "investigating" && entry.missionThread ? entry : null;
  });
  await sleep(1000);
  if (mockSeen.length !== calls) throw new Error("To mission sent the prompt without the person");
  await shot(s, "journal-to-mission");
  console.log(`journal mission in ${saved.missionThread}: ${JSON.stringify(filled.split("\n")[0])}`);
  await wd("POST", `${s}/element/${box}/value`, { text: "\uE009a\uE000\uE003" });
  await waitFor("the emptied chat box", async () =>
    (await wd("GET", `${s}/element/${box}/property/value`)) === "" ? true : null,
  );
}

// Command palette: Ctrl+K opens it over any page, typing filters it, and
// Enter opens the pick; the Command button opens it too, for touch.
async function palette(s) {
  await wd("POST", `${s}/actions`, {
    actions: [
      {
        type: "key",
        id: "keyboard",
        actions: [
          { type: "keyDown", value: "\uE009" },
          { type: "keyDown", value: "k" },
          { type: "keyUp", value: "k" },
          { type: "keyUp", value: "\uE009" },
        ],
      },
    ],
  });
  const search = await waitFor("the palette", () =>
    find(s, "[aria-label='Command palette'] input"),
  );
  await shot(s, "palette");
  await wd("POST", `${s}/element/${search}/value`, { text: "web access\uE007" });
  await waitFor("Settings at Web access", () => find(s, "section.settings[aria-label='Web access']"));
  console.log("Ctrl+K opened Settings: Web access");

  await click(s, "button.palette-open");
  const again = await waitFor("the palette again", () =>
    find(s, "[aria-label='Command palette'] input"),
  );
  await wd("POST", `${s}/element/${again}/value`, { text: "journ\uE007" });
  await onView(s, "Journal");
  await waitFor("the palette to close", async () => {
    const open = await wd("POST", `${s}/elements`, {
      using: "css selector",
      value: "[aria-label='Command palette']",
    });
    return open.length === 0;
  });
  console.log("the Command button opened the Journal");
}

// A plan-shaped message plans on its own: the turn is read-only, so a write is
// refused without a card, and the plan waits on its card until Approve plan.
// Settings → Personality: Use makes a preset the default in shell.json, and
// the next chat message's system prompt carries its voice after the rules.
async function usePersonality(s, config, name) {
  await tab(s, "Settings");
  await section(s, "Personality");
  // The cards' pictures arrive after the list and push the buttons down, so
  // a click can land where Use was a moment ago. Click Use once it sits
  // still, and again while it still shows.
  const useButton = `//ul[@aria-label='Personalities']/li[@aria-label='${name}']//button[normalize-space()='Use']`;
  await waitFor(`${name}'s Use button`, () =>
    wd("POST", `${s}/element`, { using: "xpath", value: useButton }),
  );
  await waitFor(`${name} in use`, async () => {
    const t = await textOf(s, `ul[aria-label='Personalities'] li[aria-label='${name}'] .card-status`);
    if (t === "In use") return t;
    const [use] = await wd("POST", `${s}/elements`, { using: "xpath", value: useButton });
    if (use && (await settled(s, use[ELEMENT]))) {
      await wd("POST", `${s}/element/${use[ELEMENT]}/click`, {});
      await sleep(500);
    }
    return null;
  });
  const saved = JSON.parse(readFileSync(join(config, "shell.json"), "utf8"));
  const id = name === "Nyx" ? "" : name.toLowerCase();
  if (saved.personality !== id) throw new Error(`shell.json holds personality ${JSON.stringify(saved.personality)}`);
  await shot(s, `settings-personality-${name.toLowerCase()}`);
  console.log(`personality: ${name} in use`);
}

async function plan(s, workspace) {
  await tab(s, "Chat");
  const [picker] = await wd("POST", `${s}/elements`, { using: "css selector", value: "[aria-label='Session mode']" });
  if (picker) throw new Error("the composer still shows a mode picker");
  const box = await waitFor("the message box", () => find(s, "textarea[aria-label='Message']"));
  await typeInto(s, box, PLAN_PROMPT);
  await click(s, "form.composer button[type='submit']");
  const card = await waitFor("the plan card", () => find(s, ".card.elicit[aria-label=\"The plan\"]"));
  const shown = await cardText(s, card, (t) => t.includes(PLAN_TEXT));
  if (!shown.includes(PLAN_TEXT)) throw new Error(`plan card said ${JSON.stringify(shown)}`);
  if (existsSync(join(workspace, "plan-note.txt"))) throw new Error("plan mode wrote a file");
  const voiced = mockSeen.find((c) => c.body.includes(PLAN_PROMPT));
  if (!voiced?.body.includes("Personality: Pirate.")) throw new Error("the plan turn's prompt had no Pirate voice");
  console.log("the chat prompt carries the Pirate voice");
  const refused = mockSeen.find((c) => c.body.includes("smoke-plan-write") && c.body.includes("function_call_output"));
  if (!refused || !refused.body.includes("read-only")) throw new Error("the write was not refused as read-only");
  await shot(s, "plan-card");
  console.log("plan mode refused the write and showed the plan");
  // Since #1838 a plan card with reply chips offers "Yes, go" in place of
  // the Approve plan button; either one approves.
  const approve = await wd("POST", `${s}/element/${card}/element`, {
    using: "xpath",
    value: ".//button[normalize-space()='Approve plan' or normalize-space()='Yes, go']",
  });
  await wd("POST", `${s}/element/${approve[ELEMENT]}/click`, {});
  await waitFor("the reply after the plan", async () => {
    const els = await wd("POST", `${s}/elements`, {
      using: "css selector",
      value: ".bubble.assistant:not(.streaming)",
    });
    for (const el of els) {
      if ((await wd("GET", `${s}/element/${el[ELEMENT]}/text`)) === PLAN_REPLY) return true;
    }
    return null;
  });
  console.log(`plan approved: ${JSON.stringify(PLAN_REPLY)}, no picker needed`);
}

// Agent door: start share on Devices, pair a computer over the hub, share a
// new agent with it on the Team page, then that computer lists the agent and
// messages it at /a2a/v1. The answer comes from the agent's own turn and the
// task log names the computer. Stop share closes the door.
async function peerDoor(s, config) {
  const one = async (xpath) => (await wd("POST", `${s}/elements`, { using: "xpath", value: xpath }))[0];
  const press = async (what, xpath) => {
    const el = await waitFor(what, () => one(xpath));
    await wd("POST", `${s}/element/${el[ELEMENT]}/click`, {});
  };
  await tab(s, "Devices");
  await press("Start share", "//div[@aria-label='Share']//button[normalize-space()='Start share']");
  const code = await waitFor("the pairing code", async () =>
    (await textOf(s, "div[aria-label='Share'] p[aria-label='Pairing code']")).trim(),
  );
  const status = await textOf(s, "div[aria-label='Share'] .card-status");
  const port = Number(/port (\d+)/.exec(status)?.[1]);
  if (!port) throw new Error(`the share card said ${JSON.stringify(status)}`);
  const hub = `http://127.0.0.1:${port}`;
  const paired = await fetch(`${hub}/v1/pair`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ code, deviceId: PEER_PC, deviceName: PEER_PC_NAME }),
  });
  const { token } = await paired.json();
  if (!paired.ok || !token) throw new Error(`pairing answered ${paired.status}`);
  const auth = { Authorization: `Bearer ${token}` };
  console.log(`paired ${PEER_PC} with the hub on port ${port}`);

  await tab(s, "Team");
  await press("New role", "//section[@aria-label='Team']//button[normalize-space()='New role']");
  const form = "form[aria-label='New role']";
  await typeInto(s, await waitFor("the agent form", () => find(s, `${form} input`)), PEER_AGENT);
  await typeInto(s, await find(s, `${form} textarea`), "Answers when the garden shop is open.");
  await press(
    "the paired computer in the share list",
    `//form[@aria-label='New role']//fieldset[legend[normalize-space()='Paired computers that can message it']]//label[starts-with(normalize-space(), '${PEER_PC_NAME} · ')]/input`,
  );
  await shot(s, "team-share-list");
  await click(s, `${form} button[type='submit']`);
  const made = await waitFor("the shared agent in agent-team.json", async () => {
    const file = JSON.parse(readFileSync(join(config, "agent-team.json"), "utf8"));
    return file.agents?.find((a) => a.id === PEER_AGENT_ID) ?? null;
  });
  if (made.share !== true || JSON.stringify(made.share_with) !== JSON.stringify([PEER_PC])) {
    throw new Error(`the agent was saved as ${JSON.stringify(made)}`);
  }
  const card = await waitFor("the agent's card", () => find(s, `section[aria-label='Team'] li[aria-label='${PEER_AGENT}']`));
  const cardSays = await cardText(s, card, (t) => t.includes("shared with 1 computer"));
  if (!cardSays.includes("Role · Ask first · shared with 1 computer")) throw new Error(`the card said ${JSON.stringify(cardSays)}`);

  const list = await (await fetch(`${hub}/a2a/v1`, { headers: auth })).json();
  const listed = list.agents?.find((a) => a.id === PEER_AGENT_ID);
  if (listed?.url !== `${hub}/a2a/v1/${PEER_AGENT_ID}`) throw new Error(`the door listed ${JSON.stringify(list)}`);
  const sent = await fetch(listed.url, {
    method: "POST",
    headers: { ...auth, "Content-Type": "application/json" },
    body: JSON.stringify({
      jsonrpc: "2.0",
      id: 1,
      method: "SendMessage",
      params: { message: { messageId: "smoke-m-1", role: "ROLE_USER", parts: [{ text: PEER_QUESTION }] } },
    }),
  });
  const reply = await sent.json();
  const task = reply.result?.task;
  if (task?.status?.state !== "TASK_STATE_COMPLETED" || task.artifacts?.[0]?.parts?.[0]?.text !== PEER_ANSWER) {
    throw new Error(`the door answered ${JSON.stringify(reply)}`);
  }
  console.log(`the door answered ${JSON.stringify(task.artifacts[0].parts[0].text)} (${task.status.state})`);
  const asked = mockSeen.find((c) => c.body.includes(`You are ${PEER_AGENT}, one of the person's agents`));
  if (!asked?.body.includes(PEER_QUESTION)) throw new Error("the agent's turn never got the computer's message");
  const logged = await waitFor("the computer's task in agent-tasks.jsonl", async () => {
    const rows = readFileSync(join(config, "agent-tasks.jsonl"), "utf8").trim().split("\n").map((l) => JSON.parse(l));
    return rows.find((r) => r.to === PEER_AGENT_ID) ?? null;
  });
  if (logged.from?.peer !== PEER_PC || logged.state !== "TASK_STATE_COMPLETED" || logged.reply !== PEER_ANSWER) {
    throw new Error(`the task was logged as ${JSON.stringify(logged)}`);
  }
  console.log(`task log: ${JSON.stringify({ from: logged.from, to: logged.to, state: logged.state })}`);

  await tab(s, "Devices");
  await press("Stop share", "//div[@aria-label='Share']//button[normalize-space()='Stop share']");
  const closed = await waitFor("the door to close", async () => {
    const after = await fetch(`${hub}/a2a/v1`, { headers: auth });
    return after.status === 200 ? null : after.status;
  });
  console.log(`after stop share the door answers ${closed}`);

  await tab(s, "Team");
  await press("Remove", `//li[@aria-label='${PEER_AGENT}']//button[normalize-space()='Remove']`);
  await press("Remove to confirm", `//div[@aria-label='Remove ${PEER_AGENT}?']//button[normalize-space()='Remove']`);
  await waitFor("the shared agent gone from agent-team.json", async () => {
    const file = JSON.parse(readFileSync(join(config, "agent-team.json"), "utf8"));
    return file.agents.every((a) => a.id !== PEER_AGENT_ID) ? true : null;
  });
}

// Team: make a role agent on the Team page, have the chat message it, see the
// exchange in the task log (agent-tasks.jsonl), then remove the agent so the
// steps after this one see the chat's usual tools.
async function team(s, config) {
  await tab(s, "Team");
  const one = async (xpath) => (await wd("POST", `${s}/elements`, { using: "xpath", value: xpath }))[0];
  const newRole = await waitFor("New role", () => one("//section[@aria-label='Team']//button[normalize-space()='New role']"));
  await wd("POST", `${s}/element/${newRole[ELEMENT]}/click`, {});
  const form = "form[aria-label='New role']";
  await typeInto(s, await waitFor("the agent form", () => find(s, `${form} input`)), TEAM_NAME);
  await typeInto(s, await find(s, `${form} textarea`), "Finds sources for questions about the house.");
  await click(s, `${form} button[type='submit']`);
  const made = await waitFor("the agent in agent-team.json", async () => {
    if (!existsSync(join(config, "agent-team.json"))) return null;
    const file = JSON.parse(readFileSync(join(config, "agent-team.json"), "utf8"));
    return file.agents?.find((a) => a.id === TEAM_ID) ?? null;
  });
  if (made.kind !== "role" || made.access !== "ask" || made.name !== TEAM_NAME) {
    throw new Error(`the agent was saved as ${JSON.stringify(made)}`);
  }
  await waitFor("the agent's card", () => find(s, `section[aria-label='Team'] li[aria-label='${TEAM_NAME}']`));
  console.log(`Team page made ${TEAM_ID} (${made.kind}, ${made.access})`);

  await tab(s, "Chat");
  const box = await waitFor("the message box", () => find(s, "section[aria-label='Chat'] textarea[aria-label='Message']"));
  await typeInto(s, box, TEAM_ASK);
  await click(s, "section[aria-label='Chat'] form.composer button[type='submit']");
  await turnOver(s, TEAM_REPLY);
  const asked = mockSeen.find((c) => c.body.includes(`You are ${TEAM_NAME}, one of the person's agents`));
  if (!asked?.body.includes(TEAM_QUESTION)) throw new Error("the agent's turn never got the message");
  if (asked.body.includes(TEAM_ASK)) throw new Error("the agent's turn saw the person's chat");
  const logged = await waitFor("the task in agent-tasks.jsonl", async () => {
    const path = join(config, "agent-tasks.jsonl");
    if (!existsSync(path)) return null;
    const rows = readFileSync(path, "utf8").trim().split("\n").map((l) => JSON.parse(l));
    return rows.find((r) => r.to === TEAM_ID) ?? null;
  });
  if (logged.from !== "person" || logged.state !== "TASK_STATE_COMPLETED" || logged.asked !== TEAM_QUESTION || logged.reply !== TEAM_ANSWER) {
    throw new Error(`the task was logged as ${JSON.stringify(logged)}`);
  }
  console.log(`task log: ${JSON.stringify({ from: logged.from, to: logged.to, state: logged.state, reply: logged.reply })}`);

  await tab(s, "Team");
  const row = await waitFor("the task log row", () =>
    find(s, `ul[aria-label='Task log'] li[aria-label='You asked ${TEAM_NAME}']`),
  );
  const rowText = await wd("GET", `${s}/element/${row}/text`);
  if (!rowText.includes("Answered") || !rowText.includes(TEAM_QUESTION)) throw new Error(`the log row said ${JSON.stringify(rowText)}`);
  await shot(s, "team-task-log");
  console.log(`Team page log row: ${JSON.stringify(rowText.split("\n")[0])}`);

  const remove = await one(`//li[@aria-label='${TEAM_NAME}']//button[normalize-space()='Remove']`);
  await wd("POST", `${s}/element/${remove[ELEMENT]}/click`, {});
  const confirm = await waitFor("Remove to confirm", () =>
    one(`//div[@aria-label='Remove ${TEAM_NAME}?']//button[normalize-space()='Remove']`),
  );
  await wd("POST", `${s}/element/${confirm[ELEMENT]}/click`, {});
  await waitFor("the agent gone from agent-team.json", async () => {
    const file = JSON.parse(readFileSync(join(config, "agent-team.json"), "utf8"));
    return file.agents.length === 0 ? true : null;
  });
  if (!existsSync(join(config, "agents", TEAM_ID))) throw new Error("removing the agent deleted its folder");
  console.log("removed the agent; its folder stays");
}

// Settings → Local AI: on Windows smoke, capture Get engine → progress →
// ready → Gemma 4 12B draft offer (PR proof). Then Manual takes a model file whose
// name says its safety training was removed only after the notice is read,
// and Reset to Auto puts local_ai.json back.
async function localAi(s, config) {
  await tab(s, "Settings");
  await section(s, "Local AI");
  const status = await waitFor("the local AI status line", async () => {
    const t = await textOf(s, ".local-ai .local-status");
    return /^T\d/.test(t) ? t : null;
  });
  console.log(`local AI status: ${JSON.stringify(status)}`);

  if (windowsEngineProof()) {
    await setWindowSize(s, 1280, 900);
    await scrollIntoView(s, ".local-ai .local-engine");
    const engineHint = await waitFor("the local engine hint", async () => {
      const t = await textOf(s, ".local-ai .local-engine .note");
      return t.includes("llama") || t.includes("Runtime missing") ? t : null;
    });
    console.log(`local engine: ${JSON.stringify(engineHint)}`);

    // 1) Get engine (before install), when the pinned Windows build is missing.
    const getEngine = await wd("POST", `${s}/elements`, {
      using: "css selector",
      value: ".local-ai button.get-engine",
    });
    if (getEngine.length > 0) {
      await scrollIntoView(s, ".local-ai button.get-engine");
      await shot(s, "settings-local-ai-get-engine");
      console.log("shot Get engine before install");

      // The page's sticky heading can sit over a button scrolled to the top.
      await clickCentered(s, ".local-ai button.get-engine");
      // 2) Progress / verifying while the pinned zip downloads.
      const progress = await waitFor(
        "engine download progress",
        async () => {
          try {
            const t = await textOf(s, ".local-ai .local-engine-progress");
            return /Downloading engine|checking/i.test(t) ? t : null;
          } catch {
            return null;
          }
        },
        60000,
      );
      await scrollIntoView(s, ".local-ai .local-engine");
      await shot(s, "settings-local-ai-engine-progress");
      console.log(`shot engine progress: ${JSON.stringify(progress)}`);

      // 3) Installed + ready after the checksum lands the binary. A download
      // error or a 120 s stall fails this step: the ready shot is only ever a
      // real install, never a planted stub.
      let ready = null;
      let failure = null;
      const readyDeadline = Date.now() + 120000;
      while (Date.now() < readyDeadline && !ready && !failure) {
        const errEls = await wd("POST", `${s}/elements`, {
          using: "css selector",
          value: ".local-ai .local-engine-error",
        });
        if (errEls.length > 0) {
          failure = await wd("GET", `${s}/element/${errEls[0][ELEMENT]}/text`);
          break;
        }
        const t = await textOf(s, ".local-ai .local-engine .note");
        if (/llama-server is ready/i.test(t)) ready = t;
        else await sleep(250);
      }
      if (!ready) {
        const cancel = await wd("POST", `${s}/elements`, {
          using: "xpath",
          value: "//div[contains(@class,'local-engine')]//button[normalize-space()='Cancel']",
        });
        if (cancel.length > 0) await wd("POST", `${s}/element/${cancel[0][ELEMENT]}/click`, {});
        throw new Error(
          failure
            ? `the live engine download failed: ${failure}`
            : "the live engine download made no progress to ready in 120 s",
        );
      }
      await scrollIntoView(s, ".local-ai .local-engine");
      await shot(s, "settings-local-ai-engine-ready");
      console.log(`shot engine ready: ${JSON.stringify(ready)}`);
    } else {
      // A binary on PATH or GROKHUB_LLAMA_SERVER: no download ran, so the shot
      // says so and can't pass for an install.
      await shot(s, "settings-local-ai-engine-skipped");
      console.log("Get engine absent; download skipped, shot the state as found");
    }

    // 4) The draft model offer for the model Auto picked, under Advanced.
    // Auto picks by this PC's hardware, so a runner may get no offer.
    await openAdvanced(s);
    const offers = await wd("POST", `${s}/elements`, {
      using: "css selector",
      value: ".local-ai .local-draft-offer",
    });
    if (offers.length > 0) {
      const offer = await textOf(s, ".local-ai .local-draft-offer");
      await scrollIntoView(s, ".local-ai .local-draft-offer");
      await shot(s, "settings-local-ai-draft-offer");
      console.log(`shot draft offer: ${JSON.stringify(offer.split("\n")[0])}`);
    } else {
      console.log("no draft offer for the model Auto picked here");
    }
  }

  // Model files and the tuning sit under Advanced: Auto picks the model, and
  // an added file loads when no downloaded model is on this PC. The Windows
  // proof above can leave the page scrolled to the top, where the heading
  // covers the card's buttons, so these clicks centre first.
  const modelFile = join(config, "Llama-3-8B-abliterated.Q4_K_M.gguf");
  writeFileSync(modelFile, "GGUF");
  await openAdvanced(s);
  const input = await find(s, "input[aria-label='Model file path']");
  await typeInto(s, input, modelFile);
  await clickCentered(s, ".local-ai button.use-file");
  const notice = await waitFor("the model notice", async () => {
    const t = await textOf(s, ".local-ai .notice");
    return t.includes("safety training removed") ? t : null;
  });
  console.log(`notice shown: ${JSON.stringify(notice.split("\n")[0])}`);
  await clickCentered(s, ".local-ai .notice button.accept");
  await waitFor("the added model file", async () => {
    const t = await textOf(s, ".local-ai ul[aria-label='Added model files']");
    return t.includes("Llama-3-8B-abliterated.Q4_K_M.gguf") ? t : null;
  });
  const allow = await waitFor("the never-pause apps box", async () => {
    const el = await wd("POST", `${s}/element`, {
      using: "xpath",
      value: "//label[contains(normalize-space(),'Never pause for these apps')]//textarea",
    });
    return el[ELEMENT];
  });
  await typeInto(s, allow, "smoke.exe");
  await clickCentered(s, ".local-ai button.save-local");
  await waitFor("the saved note", async () => {
    const t = await textOf(s, ".local-ai .local-note");
    return t === "Local AI saved." ? t : null;
  });
  const saved = JSON.parse(readFileSync(join(config, "local_ai.json"), "utf8"));
  if (
    !saved.ownFiles?.includes(modelFile) ||
    !saved.noticeSeen?.includes(modelFile) ||
    saved.manual?.allowApps?.join() !== "smoke.exe"
  ) {
    throw new Error(`local_ai.json holds ${JSON.stringify(saved)}`);
  }
  const rules = JSON.parse(readFileSync(join(config, "local", "governor.json"), "utf8"));
  if (rules.pauseForGames !== true || rules.useIdleTime !== true) {
    throw new Error(`governor.json holds ${JSON.stringify(rules)}`);
  }
  await shot(s, "settings-local-ai");
  console.log("model file added after the notice");

  // Reset Advanced puts the tuning and app lists back and keeps added files.
  await clickCentered(s, ".local-ai button.reset-local");
  await waitFor("the reset note", async () => {
    const t = await textOf(s, ".local-ai .local-note");
    return t === "Advanced settings are back to their defaults." ? t : null;
  });
  const reset = JSON.parse(readFileSync(join(config, "local_ai.json"), "utf8"));
  if (reset.manual?.allowApps?.length !== 0 || !reset.ownFiles?.includes(modelFile)) {
    throw new Error(`Reset Advanced left ${JSON.stringify(reset)}`);
  }
  console.log("Reset Advanced cleared the app list and kept the file");

  // Remove the file again. On Windows the engine proof installed
  // llama-server, and with an engine, a model file and no sign-in, Auto sends
  // the next chats to this PC (local:no_keys) instead of the mock model.
  await clickCentered(s, ".local-ai ul[aria-label='Added model files'] button.remove-file");
  await clickCentered(s, ".local-ai button.save-local");
  const removed = await waitFor("the file gone from local_ai.json", async () => {
    const now = JSON.parse(readFileSync(join(config, "local_ai.json"), "utf8"));
    return now.ownFiles?.includes(modelFile) ? null : now;
  });
  if ((removed.ownFiles ?? []).length !== 0) {
    throw new Error(`Remove left ${JSON.stringify(removed.ownFiles)}`);
  }
  console.log("model file removed and saved");
}

/** Opens Settings → Local AI's Advanced part, once. */
async function openAdvanced(s) {
  const open = await wd("POST", `${s}/execute/sync`, {
    script: "const d = document.querySelector('.local-ai details.local-advanced'); return d ? d.open : null;",
    args: [],
  });
  if (open === false) await clickCentered(s, ".local-ai details.local-advanced > summary");
  await waitFor("the Advanced settings", () => find(s, "input[aria-label='Model file path']"));
}

// Marketplace → Plugins: a folder bundle installs off and untrusted into the
// config folder, then Trust and Turn on land in plugin-state.json. Plugins
// moved off Settings → Labs (#2301).
async function labs(s, config) {
  const bundle = join(config, "smoke-bundle");
  mkdirSync(bundle, { recursive: true });
  writeFileSync(
    join(bundle, "plugin.json"),
    JSON.stringify({ name: "smoke-kit", version: "0.1.0", description: "Smoke bundle" }),
  );
  await tab(s, "Marketplace");
  const input = await waitFor("the install box", () => find(s, ".marketplace-plugins .labs-row input"));
  await typeInto(s, input, bundle);
  await click(s, ".marketplace-plugins .labs-row button[type='submit']");
  const step = async (label, state) => {
    const button = await waitFor(`the ${label} button`, async () => {
      const el = await wd("POST", `${s}/element`, {
        using: "xpath",
        value: `//li[@aria-label='smoke-kit']//button[normalize-space()='${label}']`,
      });
      return el[ELEMENT];
    });
    await wd("POST", `${s}/element/${button}/click`, {});
    await waitFor(`smoke-kit ${state}`, async () => {
      const t = await textOf(s, "li[aria-label='smoke-kit'] .card-status");
      return t === state ? t : null;
    });
  };
  await waitFor("the installed bundle", async () => {
    const t = await textOf(s, "li[aria-label='smoke-kit'] .card-status");
    return t === "Not trusted · off" ? t : null;
  });
  await step("Trust", "Trusted · off");
  await step("Turn on", "Trusted · on");
  const state = JSON.parse(readFileSync(join(config, "plugin-state.json"), "utf8"));
  const entry = state.entries?.["smoke-kit"];
  if (!entry?.enabled || !entry.hash) {
    throw new Error(`plugin-state.json holds ${JSON.stringify(state)}`);
  }
  await shot(s, "settings-labs");
  console.log("labs: bundle installed off, trusted, then turned on");
}

// Settings → Playbooks: Duplicate writes the copy to playbooks/ and opens it,
// Save keeps an edit, and Remove deletes the file again.
async function playbooks(s, config) {
  await tab(s, "Settings");
  await section(s, "Playbooks");
  // Prefer an enabled button: Save writes the file before React clears
  // `busy`, and a disabled Remove click is a no-op on Windows EdgeDriver.
  const button = async (card, label) => {
    const el = await waitFor(`${card}'s ${label}`, async () => {
      const found = await wd("POST", `${s}/element`, {
        using: "xpath",
        value: `//ul[@aria-label='All playbooks']/li[@aria-label='${card}']//button[normalize-space()='${label}' and not(@disabled)]`,
      });
      return found[ELEMENT];
    });
    await wd("POST", `${s}/element/${el}/click`, {});
  };
  await button("Files", "Duplicate");
  const file = join(config, "playbooks", "files-copy.toml");
  const box = await waitFor("the playbook editor", () => find(s, "textarea[aria-label='Playbook TOML']"));
  await shot(s, "settings-playbooks-editor");
  await wd("POST", `${s}/element/${box}/value`, { text: "\n# edited in the smoke test\n" });
  await click(s, "form.playbook-editor button[type='submit']");
  await waitFor("the saved copy", async () =>
    existsSync(file) && readFileSync(file, "utf8").includes("# edited in the smoke test") ? true : null,
  );
  console.log("playbook duplicated and saved to playbooks/files-copy.toml");
  await button("Files (copy)", "Remove");
  await waitFor("the removed copy", async () => (existsSync(file) ? null : true));
  console.log("playbook copy removed");
}

// Settings → Pulse: a topic added here and pinned lands in the cabin's
// interests.json, the file every Pulse lookup reads.
async function interests(s, config) {
  await tab(s, "Settings");
  await section(s, "Pulse");
  const input = await waitFor("the topic box", () => find(s, ".interests input"));
  await typeInto(s, input, "air compressors");
  await click(s, ".interests button[type='submit']");
  const pin = await waitFor("the topic's Pin", async () => {
    const el = await wd("POST", `${s}/element`, {
      using: "xpath",
      value: "//li[@aria-label='air compressors']//button[normalize-space()='Pin']",
    });
    return el[ELEMENT];
  });
  await wd("POST", `${s}/element/${pin}/click`, {});
  const saved = await waitFor("the pinned topic", async () => {
    if (!existsSync(join(config, "interests.json"))) return null;
    const profile = JSON.parse(readFileSync(join(config, "interests.json"), "utf8"));
    const t = profile.topics?.find((x) => x.topic === "air compressors");
    return t?.pinned && t.source === "explicit" ? t : null;
  });
  await shot(s, "settings-pulse");
  console.log(`interest saved: ${JSON.stringify(saved.topic)}, pinned`);
}

// Settings → Permissions: a deny rule added here lands in the
// permission-rules.json the agent's gate reads, and Remove takes it out.
async function permissions(s, config) {
  await tab(s, "Settings");
  await section(s, "Permissions");
  const rulesFile = join(config, "permission-rules.json");
  const input = await waitFor("the rule box", () => find(s, ".permissions input[placeholder^='Bash(git']"));
  // The rule box, its chips and Add rule sit together, with no gap between them.
  const box = await wd("GET", `${s}/element/${input}/rect`);
  const add = await wd("GET", `${s}/element/${await find(s, ".permissions form:first-of-type button[type='submit']")}/rect`);
  const gap = add.y - (box.y + box.height);
  if (gap > 60) throw new Error(`Add rule sits ${Math.round(gap)}px below the rule box`);
  await click(s, "[aria-label='Rule action'] button:nth-child(3)");
  await typeInto(s, input, "WebFetch(domain:example.com)");
  await click(s, ".permissions form:first-of-type button[type='submit']");
  await waitFor("the saved deny rule", async () => {
    if (!existsSync(rulesFile)) return null;
    const raw = readFileSync(rulesFile, "utf8");
    return raw.includes("WebFetch(domain:example.com)") && raw.includes("deny") ? true : null;
  });
  await shot(s, "settings-permissions");
  console.log("permissions: deny rule saved to permission-rules.json");
  const remove = await waitFor("the rule's Remove", async () => {
    const el = await wd("POST", `${s}/element`, {
      using: "xpath",
      value: "//ul[@aria-label='Saved rules']/li[@aria-label='Deny WebFetch(domain:example.com)']//button[normalize-space()='Remove']",
    });
    return el[ELEMENT];
  });
  await wd("POST", `${s}/element/${remove}/click`, {});
  await waitFor("the removed rule", async () =>
    readFileSync(rulesFile, "utf8").includes("WebFetch(domain:example.com)") ? null : true,
  );
  console.log("permissions: rule removed");
}

// Settings → Appearance: Ops Dark pins Loadout colors on the page right away
// and saves in shell.json; System hands them back to the OS.
async function appearance(s, config) {
  await tab(s, "Settings");
  await section(s, "Appearance");
  const pick = async (label) => {
    const el = await waitFor(`the ${label} theme`, async () => {
      const found = await wd("POST", `${s}/element`, {
        using: "xpath",
        value: `//div[@aria-label='Theme']/button[normalize-space()='${label}']`,
      });
      return found[ELEMENT];
    });
    await wd("POST", `${s}/element/${el}/click`, {});
  };
  const look = () =>
    wd("POST", `${s}/execute/sync`, {
      script:
        "return [document.documentElement.dataset.theme || '', getComputedStyle(document.body).backgroundColor];",
      args: [],
    });
  await pick("Ops Dark");
  const [theme, bg] = await waitFor("the ops-dark page", async () => {
    const seen = await look();
    return seen[0] === "ops-dark" ? seen : null;
  });
  if (bg !== "rgb(11, 11, 13)") throw new Error(`ops-dark theme painted ${bg}`);
  const saved = await waitFor("the saved theme", async () => {
    const t = JSON.parse(readFileSync(join(config, "shell.json"), "utf8")).theme;
    return t === "ops-dark" ? t : null;
  });
  await shot(s, "settings-appearance-ops-dark");
  console.log(`appearance: ${theme} on the page (${bg}), ${saved} in shell.json`);
  await pick("System");
  await waitFor("the system theme", async () => ((await look())[0] === "" ? true : null));
  await pick("Ops Dark");
  await waitFor("ops-dark after system", async () =>
    (await look())[0] === "ops-dark" ? true : null,
  );
}

// History (under More): after the smoke chat, the page lists a saved row,
// search finds it, and opening the row returns to Chat with the transcript.
async function history(s) {
  await tab(s, "History");
  await onView(s, "History");
  await waitFor("the History page", () => find(s, "section[aria-label='History']"));
  const search = await waitFor("History search", () =>
    find(s, "section[aria-label='History'] input[aria-label='Search chats']"),
  );
  await waitFor("a saved chat in History", async () => {
    const rows = await wd("POST", `${s}/elements`, {
      using: "xpath",
      value: "//section[@aria-label='History']//ul[contains(@class,'rows')]//button[contains(@class,'chat-open')]",
    });
    return rows.length > 0 ? rows[0] : null;
  });
  await typeInto(s, search, "smoke");
  const hit = await waitFor("the smoke chat in search", async () => {
    const rows = await wd("POST", `${s}/elements`, {
      using: "xpath",
      value: "//section[@aria-label='History']//ul[contains(@class,'rows')]//button[contains(@class,'chat-open')]",
    });
    for (const el of rows) {
      const t = await wd("GET", `${s}/element/${el[ELEMENT]}/text`);
      if (t.toLowerCase().includes("smoke") || t.trim().length > 0) return el[ELEMENT];
    }
    return null;
  });
  await shot(s, "history");
  await clickStill(s, hit, "the History row");
  await onView(s, "Chat");
  await waitFor("the reopened chat in Chat", () =>
    find(s, "section[aria-label='Chat'] .bubble.assistant"),
  );
  console.log("history: listed the smoke chat, searched, and opened it in Chat");
}

// Code tab: the project bar. The folder the chat worked in is added to the
// project list (that chat stays a Chat chat, not a Code session); a second
// project is switched to and back, and each switch moves the app's folder and the editor's files.
async function codeProjects(s, config, workspace) {
  const xp = (value) => wd("POST", `${s}/elements`, { using: "xpath", value });
  const press = async (what, value) => {
    const el = await waitFor(what, async () => (await xp(value))[0]);
    await clickStill(s, el[ELEMENT], what);
  };
  const bound = () => JSON.parse(readFileSync(join(config, "shell.json"), "utf8")).workspace;
  const rows = () => {
    const file = join(config, "projects.json");
    return existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : [];
  };
  const inBar = "//div[contains(@class,'code-projects')]";
  const other = join(config, "second-project");
  mkdirSync(other);
  writeFileSync(join(other, "only-in-second.txt"), "second");

  await tab(s, "Code");
  await codeSideTab(s, "Projects");
  await press("Add to projects", `${inBar}//button[normalize-space()='Add to projects']`);
  await waitFor("the folder in the project list", () => rows().some((r) => r.kind === "project" && r.path === bound()));
  // The Chat tab's chat shares this folder but is not a Code session, so the
  // project starts with an empty session list.
  await waitFor("the project's empty session list", async () =>
    (await xp(`${inBar}//div[contains(@class,'code-sessions')]/p[normalize-space()='No sessions in this project yet.']`))[0],
  );
  const first = bound();

  // A project made outside the tab is there the next time the tab shows.
  writeFileSync(
    join(config, "projects.json"),
    JSON.stringify([...rows(), { id: "proj-smoke-2", name: "Second smoke project", kind: "project", path: other, parent: null, open: false }]),
  );
  await tab(s, "Chat");
  await tab(s, "Code");
  await codeSideTab(s, "Projects");
  await press("Switch project", `${inBar}//button[normalize-space()='Switch project']`);
  await shot(s, "code-projects");
  await press("the second project's row", `${inBar}//ul[@aria-label='Projects']//button[contains(.,'Second smoke project')]`);
  await waitFor("the app in the second project", () => realpathSync(bound()) === realpathSync(other));
  await waitFor("the second project's name on the bar", async () =>
    (await textOf(s, ".code-projects > .code-head .card-title")) === "Second smoke project",
  );
  await codeSideTab(s, "Editor");
  await waitFor("the second project's file in the editor", async () =>
    (await xp("//section[@aria-label='Code']//button[normalize-space()='only-in-second.txt']"))[0],
  );
  await codeSideTab(s, "Projects");
  const stale = await xp(`${inBar}//ul[@aria-label='Sessions']//button`);
  if (stale.length) throw new Error("the second project lists the first project's sessions");
  await shot(s, "code-project-switched");

  await press("Switch project", `${inBar}//button[normalize-space()='Switch project']`);
  await press("the first project's row", `${inBar}//ul[@aria-label='Projects']//button[not(@disabled)]`);
  await waitFor("the app back in the first project", () => bound() === first);
  if (realpathSync(first) !== realpathSync(workspace)) throw new Error(`the first project was ${first}, not ${workspace}`);
  await waitFor("the first project's session list again", async () =>
    (await xp(`${inBar}//div[contains(@class,'code-sessions')]/p[normalize-space()='No sessions in this project yet.']`))[0],
  );
  console.log("code tab: added the folder as a project, switched to a second project and back");
}

// The Code tab's agent window: a message sent there runs on the Code tab, in
// the folder of the project its session started in. While its reply runs the
// app is moved to the second project from Chat (`/project bind`); the note
// must still land in the first project. Its to-do shows in the Helpers tab,
// and the session is listed under the first project.
async function codeAgent(s, config, workspace) {
  const xp = (value) => wd("POST", `${s}/elements`, { using: "xpath", value });
  const bound = () => JSON.parse(readFileSync(join(config, "shell.json"), "utf8")).workspace;
  const other = join(config, "second-project");
  const pane = "aside.code-agent";
  const name = workspace.split(/[\\/]/).filter(Boolean).pop();
  const bind = `/project bind ${other}`;

  // The bind line is typed before the reply starts and only sent while it
  // waits: on Windows the Chat box drops a key now and then while the agent
  // window's reply runs, so typing it then never held the whole path.
  await tab(s, "Chat");
  const chatBox = await find(s, "section[aria-label='Chat'] textarea[aria-label='Message']");
  await typeInto(s, chatBox, bind);

  await tab(s, "Code");
  await codeSideTab(s, "Projects");
  await waitFor("the session's folder under the agent window's title", async () =>
    (await textOf(s, `${pane} > .code-head .note`)) === `Works in ${name}`,
  );
  const sessionsBefore = (await xp("//div[contains(@class,'code-sessions')]//ul[@aria-label='Sessions']//button")).length;

  let release = () => {};
  agentHold = new Promise((ok) => (release = ok));
  const box = await find(s, `${pane} textarea[aria-label='Message the agent']`);
  await typeInto(s, box, AGENT_PROMPT);
  await click(s, `${pane} form.composer button[type='submit']`);
  await waitFor("the agent window's reply to start", async () =>
    (await xp("//aside[contains(@class,'code-agent')]//form[contains(@class,'composer')]//button[normalize-space()='Stop']"))[0],
  );
  await waitFor("the model asked from the agent window", () => mockSeen.some((c) => c.body.includes(AGENT_PROMPT)));

  // The app moves to the second project while that reply waits on the model.
  await tab(s, "Chat");
  const held = await wd("GET", `${s}/element/${chatBox}/property/value`);
  if (held !== bind) throw new Error(`the Chat box lost its draft while the reply ran: ${JSON.stringify(held)}`);
  await click(s, "section[aria-label='Chat'] form.composer button[type='submit']");
  await waitFor("the app in the second project", () => realpathSync(bound()) === realpathSync(other));
  await tab(s, "Code");
  await codeSideTab(s, "Projects");
  await waitFor("the second project's name on the bar", async () =>
    (await textOf(s, ".code-projects > .code-head .card-title")) === "Second smoke project",
  );
  // The running session stays in the agent window, with its own folder.
  if ((await textOf(s, `${pane} > .code-head .note`)) !== `Works in ${name}`) {
    throw new Error("the running session's folder changed with the app's project");
  }
  await shot(s, "code-agent-running");

  /** The note lands in the session's project, never the app's, and the
   * reply ends in the agent window. */
  const wrote = async (file, reply) => {
    const note = join(workspace, file);
    await waitFor(`${file} in the session's own project`, async () => {
      if (existsSync(note)) return true;
      // The lead's first message plans: approve its plan card.
      const [approve] = await xp(
        "//aside[contains(@class,'code-agent')]//div[contains(@class,'elicit')]//button[normalize-space()='Approve plan'][not(@disabled)]",
      );
      if (approve && (await settled(s, approve[ELEMENT]))) {
        await wd("POST", `${s}/element/${approve[ELEMENT]}/click`, {}).catch(() => {});
        return null;
      }
      // Ask me first: the write waits on its card in the agent window.
      const cards = await wd("POST", `${s}/elements`, {
        using: "css selector",
        value: `${pane} .card.permission .card-buttons button:not([disabled])`,
      });
      const allow = cards[0];
      if (allow && (await settled(s, allow[ELEMENT]))) {
        await wd("POST", `${s}/element/${allow[ELEMENT]}/click`, {}).catch(() => {});
      }
      return null;
    });
    if (readFileSync(note, "utf8") !== AGENT_NOTE_TEXT) throw new Error(`${file} has the wrong words`);
    if (existsSync(join(other, file))) throw new Error(`${file} landed in the project the app moved to`);
    await waitFor(`the agent window's reply ${JSON.stringify(reply)}`, async () => {
      const replies = await wd("POST", `${s}/elements`, {
        using: "css selector",
        value: `${pane} .bubble.assistant:not(.streaming)`,
      });
      for (const el of replies) {
        if ((await wd("GET", `${s}/element/${el[ELEMENT]}/text`)).includes(reply)) return true;
      }
      return null;
    });
    await waitFor("Send again in the agent window", async () =>
      (await xp("//aside[contains(@class,'code-agent')]//form[contains(@class,'composer')]//button[@type='submit'][normalize-space()='Send']"))[0],
    );
  };

  release();
  agentHold = null;
  await wrote(AGENT_NOTE, AGENT_REPLY);

  // A message that starts after the move: the app is in the second project,
  // and the session still works in the first.
  if (realpathSync(bound()) !== realpathSync(other)) throw new Error("the app left the second project early");
  const again = await find(s, `${pane} textarea[aria-label='Message the agent']`);
  await typeInto(s, again, AGENT_PROMPT_2);
  await click(s, `${pane} form.composer button[type='submit']`);
  await wrote(AGENT_NOTE_2, AGENT_REPLY_2);
  await codeSideTab(s, "Helpers");
  await waitFor("the to-do in the Helpers tab", () =>
    find(s, "section[aria-label='Helpers'] li[aria-label='" + AGENT_TODO + "']"),
  );
  await onView(s, "Code");
  await shot(s, "code-agent-window");

  // Back in the first project, the session is one of its sessions and the
  // agent window starts a new one there.
  await codeSideTab(s, "Projects");
  await waitFor("the first project again", async () => {
    if (realpathSync(bound()) === realpathSync(workspace)) return true;
    const [open] = await xp("//div[contains(@class,'code-projects')]//ul[@aria-label='Projects']//button[not(@disabled)]");
    if (open) await clickStill(s, open[ELEMENT], "the first project's row");
    else {
      const [sw] = await xp("//div[contains(@class,'code-projects')]//button[normalize-space()='Switch project']");
      if (sw) await clickStill(s, sw[ELEMENT], "Switch project");
    }
    return null;
  });
  await waitFor("the agent's session among the first project's sessions", async () =>
    (await xp("//div[contains(@class,'code-sessions')]//ul[@aria-label='Sessions']//button")).length > sessionsBefore,
  );
  await waitFor("a new session in the agent window", async () =>
    (await wd("POST", `${s}/elements`, { using: "css selector", value: `${pane} .bubble` })).length === 0,
  );
  console.log("code tab: the agent window ran a session in its own project while the app moved, and listed its to-do in Helpers");
}

/** Plain git in `dir`. `env` adds to the environment. */
function gitIn(dir, args, env = {}) {
  return execFileSync("git", ["-C", dir, ...args], {
    encoding: "utf8",
    env: { ...process.env, ...env },
  }).trim();
}

/** The tree id of everything in `dir`'s working folder, as the app's
 * snapshot takes it: an index of its own, so the project's is not touched. */
function treeOf(dir, scratch) {
  const env = { GIT_INDEX_FILE: join(scratch, "smoke-index") };
  gitIn(dir, ["read-tree", "HEAD"], env);
  gitIn(dir, ["add", "-A"], env);
  return gitIn(dir, ["write-tree"], env);
}

// The Helpers tab takes a session's change from review to commit and push. A
// git project of its own, with its author in its own config (the app's git
// calls read no GIT_* variable), on a work branch; its `origin` is a bare
// repository in the config folder, and `origin/HEAD` names `main` as the
// default branch. A key-shaped line is planted before the session begins.
// The lead writes a note and starts a review helper, which reports one
// blocker. Commit waits while the blocker and the flagged line are in the
// way; the person waives the one and allows the other, and Commit asks with
// the exact text. After the yes, HEAD is one commit further on, with the
// reviewed tree, and the status is clean. Push then asks with the exact
// command, which names that commit, and the bare origin's branch is that
// commit after the yes. With origin pointed at a GitHub address, Open PR
// asks with the gh command; the run cancels, so gh never opens one.
async function codeShip(s, config, workspace) {
  const xp = (value) => wd("POST", `${s}/elements`, { using: "xpath", value });
  // The first match, or null, so waitFor keeps waiting while there is none.
  const first = async (value) => (await xp(value))[0] ?? null;
  const bound = () => JSON.parse(readFileSync(join(config, "shell.json"), "utf8")).workspace;
  const pane = "aside.code-agent";
  const tasks = "//section[@aria-label='Helpers']";
  const project = join(config, "ship-project");
  mkdirSync(project);
  gitIn(project, ["init", "-q", "-b", "main"]);
  gitIn(project, ["config", "user.name", "user"]);
  gitIn(project, ["config", "user.email", "user@example.com"]);
  gitIn(project, ["config", "commit.gpgsign", "false"]);
  writeFileSync(join(project, "README"), "smoke ship project\n");
  gitIn(project, ["add", "README"]);
  gitIn(project, ["commit", "-q", "-m", "init"]);
  const origin = join(config, "ship-origin.git");
  gitIn(config, ["init", "-q", "--bare", "-b", "main", origin]);
  gitIn(project, ["remote", "add", "origin", origin]);
  gitIn(project, ["push", "-q", "origin", "main"]);
  gitIn(project, ["update-ref", "refs/remotes/origin/main", "HEAD"]);
  gitIn(project, ["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);
  gitIn(project, ["switch", "-q", "-c", "work/smoke"]);
  writeFileSync(join(project, SHIP_KEY_FILE), `${SHIP_KEY_LINE}\n`);
  const before = gitIn(project, ["rev-parse", "HEAD"]);

  // Shots of the Helpers tab need room for the Commit section beside the chat.
  if (process.env.SMOKE_SHOTS) await setWindowSize(s, 1280, 900);

  // The app moves to the project, and the agent window starts a session there.
  await tab(s, "Chat");
  const chatBox = await find(s, "section[aria-label='Chat'] textarea[aria-label='Message']");
  await typeInto(s, chatBox, `/project bind ${project}`);
  await click(s, "section[aria-label='Chat'] form.composer button[type='submit']");
  await waitFor("the app in the ship project", () => realpathSync(bound()) === realpathSync(project));
  await tab(s, "Code");
  await waitFor("the agent window in the ship project", async () =>
    (await textOf(s, `${pane} > .code-head .note`)) === "Works in ship-project",
  );

  const box = await find(s, `${pane} textarea[aria-label='Message the agent']`);
  await typeInto(s, box, SHIP_PROMPT);
  await click(s, `${pane} form.composer button[type='submit']`);
  // Approve the plan and allow the write as they come; the turn ends with
  // the reply once the review helper is done.
  await waitFor(`the agent window's reply ${JSON.stringify(SHIP_REPLY)}`, async () => {
    const replies = await wd("POST", `${s}/elements`, {
      using: "css selector",
      value: `${pane} .bubble.assistant:not(.streaming)`,
    });
    for (const el of replies) {
      if ((await wd("GET", `${s}/element/${el[ELEMENT]}/text`)).includes(SHIP_REPLY)) return true;
    }
    const approve = await first(
      "//aside[contains(@class,'code-agent')]//div[contains(@class,'elicit')]//button[normalize-space()='Approve plan'][not(@disabled)]",
    );
    if (approve && (await settled(s, approve[ELEMENT]))) {
      await wd("POST", `${s}/element/${approve[ELEMENT]}/click`, {}).catch(() => {});
      return null;
    }
    const cards = await wd("POST", `${s}/elements`, {
      using: "css selector",
      value: `${pane} .card.permission .card-buttons button:not([disabled])`,
    });
    if (cards[0] && (await settled(s, cards[0][ELEMENT]))) {
      await wd("POST", `${s}/element/${cards[0][ELEMENT]}/click`, {}).catch(() => {});
    }
    return null;
  }, 90000);
  if (readFileSync(join(project, SHIP_NOTE), "utf8") !== SHIP_NOTE_TEXT) throw new Error("the ship note has the wrong words");
  await waitFor("Send again in the agent window", () =>
    first("//aside[contains(@class,'code-agent')]//form[contains(@class,'composer')]//button[@type='submit'][normalize-space()='Send']"),
  );

  // The review and the checks: the blocker and the planted line are in the way.
  await codeSideTab(s, "Helpers");
  await waitFor("the review's line in the Helpers tab", async () =>
    (await textOf(s, "section[aria-label='Helpers'] p.review-line")) === "Reviewed: 1 blocker",
  );
  const inTheWay = async () =>
    Promise.all(
      (await xp(`${tasks}//ul[@aria-label='In the way of a commit']/li`)).map((el) =>
        wd("GET", `${s}/element/${el[ELEMENT]}/text`),
      ),
    );
  await waitFor("the blocker and the flagged line in the way of a commit", async () => {
    const why = await inTheWay();
    return why.join("|") === "The review found 1 blocker.|The secret scan flagged 1 place in the change." ? true : null;
  });
  const commitButton = async () => (await xp(`${tasks}//button[normalize-space()='Commit']`))[0]?.[ELEMENT];
  if ((await wd("GET", `${s}/element/${await commitButton()}/property/disabled`)) !== true) {
    throw new Error("Commit took a click while the review had a blocker");
  }
  const flagged = await waitFor("the flagged line in the Secret scan row", async () => {
    const row = await first(`${tasks}//li[@aria-label='Secret scan']`);
    return row && (await wd("GET", `${s}/element/${row[ELEMENT]}/text`));
  });
  if (!flagged.includes(`${SHIP_KEY_FILE}:1 · looks like a key or a password`) || flagged.includes("sk-")) {
    throw new Error(`the Secret scan row said ${JSON.stringify(flagged)}`);
  }
  await shot(s, "code-ship-blocked");

  // Waive the blocker: one confirm, which names it.
  const waive = await waitFor("Waive on the blocker", () =>
    first(`${tasks}//ul[@aria-label='Review findings']//button[normalize-space()='Waive']`),
  );
  await clickStill(s, waive[ELEMENT], "Waive");
  const waiveAsk = "//div[@role='alertdialog'][@aria-label='Ship with this finding open?']";
  const asked = await waitFor("the Waive confirm", () => first(waiveAsk));
  const askedText = await wd("GET", `${s}/element/${asked[ELEMENT]}/text`);
  if (!askedText.includes(SHIP_FINDING)) throw new Error(`the Waive confirm said ${JSON.stringify(askedText)}`);
  const yes = await waitFor("the confirm's Waive", () => first(`${waiveAsk}//button[normalize-space()='Waive']`));
  await clickStill(s, yes[ELEMENT], "the confirm's Waive");
  await waitFor("the waived blocker", async () =>
    (await textOf(s, "section[aria-label='Helpers'] p.review-line")) === "Reviewed: 1 blocker · 1 waived",
  );

  // Allow the planted line, then every check passes.
  const allow = await waitFor("Allow on the flagged line", () =>
    first(`${tasks}//button[@aria-label='Allow ${SHIP_KEY_FILE}:1']`),
  );
  await clickStill(s, allow[ELEMENT], "Allow");
  await waitFor("every check to pass", () => first(`${tasks}//p[normalize-space()='Every check passes.']`));
  const files = await Promise.all(
    (await xp(`${tasks}//ul[@aria-label='Changed files']/li`)).map((el) => wd("GET", `${s}/element/${el[ELEMENT]}/text`)),
  );
  if (files.join("|") !== `A ${SHIP_KEY_FILE}|A ${SHIP_NOTE}`) throw new Error(`the Commit card lists ${JSON.stringify(files)}`);
  await shot(s, "code-ship-ready");

  // Commit asks with the exact text, which names the tree, the branch, the
  // parent, the waiver, the allowed line and the tests that did not run.
  const tree = treeOf(project, config);
  const commit = await waitFor("Commit to take a click", async () => {
    const el = await commitButton();
    return el && (await wd("GET", `${s}/element/${el}/property/disabled`)) === false ? el : null;
  });
  await clickStill(s, commit, "Commit");
  const commitAsk = "//div[@role='alertdialog'][@aria-label='Commit this change?']";
  await waitFor("the Commit confirm", () => first(commitAsk));
  const confirm = `commit ${tree.slice(0, 12)} to work/smoke on ${before.slice(0, 8)}: "Change made in this session", 1 flagged line allowed, 1 finding waived, no tests run`;
  const said = await waitFor("the Commit confirm's text", async () => {
    const shown = await first(`${commitAsk}//p`);
    return shown && (await wd("GET", `${s}/element/${shown[ELEMENT]}/text`));
  });
  if (said !== confirm) throw new Error(`the Commit confirm said ${JSON.stringify(said)}, not ${JSON.stringify(confirm)}`);
  if (gitIn(project, ["rev-parse", "HEAD"]) !== before) throw new Error("HEAD moved before the yes");
  await scrollToXp(s, commitAsk);
  await shot(s, "code-ship-commit-confirm");
  const go = await waitFor("the confirm's Commit", () => first(`${commitAsk}//button[normalize-space()='Commit']`));
  await clickStill(s, go[ELEMENT], "the confirm's Commit");
  await waitFor("the commit", () => gitIn(project, ["rev-parse", "HEAD"]) !== before);
  const head = gitIn(project, ["rev-parse", "HEAD"]);
  await waitFor("the Commit section's line", () =>
    first(`${tasks}//p[normalize-space()='Committed ${head.slice(0, 8)} to work/smoke.']`),
  );
  const count = gitIn(project, ["rev-list", "--count", `${before}..HEAD`]);
  if (count !== "1") throw new Error(`HEAD moved by ${count} commits`);
  if (gitIn(project, ["rev-parse", "HEAD^{tree}"]) !== tree) throw new Error("the commit holds another tree than the reviewed one");
  if (gitIn(project, ["rev-parse", "HEAD^"]) !== before) throw new Error("the commit's parent is not the reviewed HEAD");
  const status = gitIn(project, ["status", "--porcelain"]);
  if (status !== "") throw new Error(`the status after the commit is ${JSON.stringify(status)}`);
  // The workspace beside the panel reads the repo again: nothing is left listed.
  await codeSideTab(s, "Editor");
  await waitFor("the workspace to read the repo after the commit", async () =>
    (await xp("//ul[contains(@class,'code-changed')][@aria-label='Changed files']")).length === 0 &&
    (await first("//p[normalize-space()='No changes since the last commit.']"))
      ? true
      : null,
  );
  await codeSideTab(s, "Helpers");
  await shot(s, "code-ship-committed");
  console.log(`code tab: waived the review's blocker, allowed the flagged line and committed ${head.slice(0, 8)} with the reviewed tree`);

  // Push: the Helpers tab's card asks with the exact command, which names
  // the commit made there, and only the yes sends it.
  const onOrigin = () => {
    try {
      return gitIn(origin, ["rev-parse", "--verify", "--quiet", "refs/heads/work/smoke"]);
    } catch {
      return null;
    }
  };
  const card = `${tasks}//div[@role='group'][@aria-label='Push and PR']`;
  const pushButton = await waitFor("Push in the Helpers tab", () =>
    first(`${card}/div[contains(@class,'code-ship-buttons')]/button[normalize-space()='Push work/smoke'][not(@disabled)]`),
  );
  await clickStill(s, pushButton[ELEMENT], "Push");
  const pushAsk = `${card}//div[@role='group'][@aria-label='Push this branch?']`;
  const pushShown = await waitFor("the Push confirm's command", async () => {
    const pre = await first(`${pushAsk}//pre[@aria-label='Command to run']`);
    return pre && (await wd("GET", `${s}/element/${pre[ELEMENT]}/text`));
  });
  const pushCommand = `git push --porcelain --no-recurse-submodules --no-signed origin ${head}:refs/heads/work/smoke`;
  if (pushShown !== pushCommand) throw new Error(`the Push confirm said ${JSON.stringify(pushShown)}, not ${JSON.stringify(pushCommand)}`);
  if (onOrigin() !== null) throw new Error("origin had the branch before the yes");
  await shot(s, "code-ship-push-confirm");
  const pushYes = await waitFor("the confirm's Push", () => first(`${pushAsk}//button[normalize-space()='Push']`));
  await clickStill(s, pushYes[ELEMENT], "the confirm's Push");
  await waitFor("the branch on origin", () => onOrigin() === head);
  await waitFor("the push's line", () =>
    first(`${card}//p[normalize-space()='Pushed ${head.slice(0, 8)} to work/smoke on origin.']`),
  );
  if (gitIn(origin, ["rev-parse", "refs/heads/work/smoke"]) !== head) throw new Error("origin's branch is not the commit made here");
  await scrollToXp(s, card);
  await shot(s, "code-ship-pushed");
  console.log(`code tab: pushed ${head.slice(0, 8)} to a bare origin after the confirm`);

  // Open PR: on a GitHub address it asks with the gh command. Cancel, so gh
  // never runs `pr create`.
  gitIn(project, ["remote", "set-url", "origin", "https://github.com/user/my-app.git"]);
  const prButton = await waitFor("Open PR in the Helpers tab", () =>
    first(`${card}/div[contains(@class,'code-ship-buttons')]/button[normalize-space()='Open PR into beta'][not(@disabled)]`),
  );
  await clickStill(s, prButton[ELEMENT], "Open PR");
  const prAsk = `${card}//div[@role='group'][@aria-label='Open this PR?']`;
  const prShown = await waitFor("the Open PR confirm's command", async () => {
    const pre = await first(`${prAsk}//pre[@aria-label='Command to run']`);
    return pre && (await wd("GET", `${s}/element/${pre[ELEMENT]}/text`));
  });
  if (prShown !== "gh pr create --base beta --head work/smoke --fill") {
    throw new Error(`the Open PR confirm said ${JSON.stringify(prShown)}`);
  }
  await shot(s, "code-ship-pr-confirm");
  const prCancel = await waitFor("the confirm's Cancel", () => first(`${prAsk}//button[normalize-space()='Cancel']`));
  await clickStill(s, prCancel[ELEMENT], "the confirm's Cancel");
  await waitFor("the Open PR confirm to close", async () => ((await xp(prAsk)).length === 0 ? true : null));
  const ghCalls = existsSync(join(config, GH_CALLS)) ? readFileSync(join(config, GH_CALLS), "utf8") : "";
  if (ghCalls.includes("pr create")) throw new Error(`gh was started to open a PR: ${JSON.stringify(ghCalls)}`);
  gitIn(project, ["remote", "set-url", "origin", origin]);
  console.log("code tab: Open PR asked with the gh command and opened nothing on Cancel");

  // Back to the first project for the steps after this one.
  await tab(s, "Chat");
  const back = await find(s, "section[aria-label='Chat'] textarea[aria-label='Message']");
  await typeInto(s, back, `/project bind ${workspace}`);
  await click(s, "section[aria-label='Chat'] form.composer button[type='submit']");
  await waitFor("the first project again", () => realpathSync(bound()) === realpathSync(workspace));
}

/** The window opens 900px wide (tauri.conf.json). Every tab, the brand, the
 * Activity dock and Command must fit it without the page scrolling sideways:
 * a sideways scroll puts a scrollbar along the bottom edge, and WebKit takes
 * a WebDriver click on Send, just above it, for a scrollbar press (mousedown
 * and mouseup, no click, nothing sent). Checked once the capability report
 * has added every tab (Pulse is the last to arrive) and the dock shows. */
async function noSidewaysScroll(s, when) {
  await waitFor("the Pulse rail item", () =>
    wd("POST", `${s}/element`, {
      using: "xpath",
      value: `${RAIL}//button[normalize-space()='Pulse']`,
    }),
  );
  const [wide, fits] = await wd("POST", `${s}/execute/sync`, {
    script: "const r = document.documentElement; return [r.scrollWidth, r.clientWidth];",
    args: [],
  });
  if (wide > fits) throw new Error(`the page scrolls sideways ${when}: ${wide}px wide in a ${fits}px window`);
  console.log(`no sideways scroll ${when}: ${wide}px in ${fits}px`);
}

/** A fresh profile opens on first-run windows that cover the page until
 * they're answered: setup (AutoSetup.tsx), get to know you
 * (GetToKnowYou.tsx) and first run v2 (FirstRunV2.tsx). WebKit refuses a
 * click on Send under them as "element click intercepted". Skip each the way
 * a person would, topmost first, then wait out the corner note the launch
 * pass may leave over the composer. */
const FIRST_RUN_SKIP =
  "//div[contains(@class,'first-run-backdrop')]//div[@role='dialog']" +
  "//button[normalize-space()='Skip setup' or normalize-space()='Skip for now']";

async function skipFirstRun(s) {
  // The windows open one after another, so give the first one time to land.
  await waitFor(
    "a first-run window",
    async () => (await wd("POST", `${s}/elements`, { using: "xpath", value: FIRST_RUN_SKIP })).length > 0,
    20000,
  ).catch(() => null);
  let skipped = 0;
  for (let quiet = 0; quiet < 3 && skipped < 6; ) {
    const skips = await wd("POST", `${s}/elements`, { using: "xpath", value: FIRST_RUN_SKIP });
    if (skips.length === 0) {
      // A later stage can open a moment after the last one closes.
      quiet += 1;
      await sleep(1500);
      continue;
    }
    quiet = 0;
    // A later window renders after an earlier one and sits on top of it.
    await wd("POST", `${s}/element/${skips[skips.length - 1][ELEMENT]}/click`, {});
    skipped += 1;
    await sleep(500);
  }
  if (skipped === 0) {
    console.log("first run: no window (auto setup off)");
    return;
  }
  await waitFor("the first-run windows to close", async () => {
    const open = await wd("POST", `${s}/elements`, { using: "css selector", value: ".first-run-backdrop" });
    return open.length === 0;
  });
  await sleep(1000);
  const notes = await wd("POST", `${s}/elements`, { using: "css selector", value: ".auto-note.card .chip" });
  if (notes.length > 0) await wd("POST", `${s}/element/${notes[0][ELEMENT]}/click`, {});
  console.log(`first run: ${skipped} window(s) skipped${notes.length > 0 ? ", corner note closed" : ""}`);
}

async function main() {
  const mock = await startMock();
  const config = mkdtempSync(join(tmpdir(), "grokhub-shell-smoke-"));
  const workspace = join(config, "work");
  mkdirSync(workspace);
  // A push to a folder is a push to a host that is not GitHub: the ship
  // stage pushes to a bare repository in the config folder.
  writeFileSync(
    join(config, "shell.json"),
    JSON.stringify({ workspace, theme: "ops-dark", codeShip: { hosts: { github: true, other: true } } }),
  );
  // gh with no sign-in, so the app's read of a branch's PR stops on this
  // computer. Where a script can stand in for it (not Windows, where the
  // app starts gh.exe only), the stand-in notes each call and fails.
  const ghEnv = { GH_CONFIG_DIR: join(config, "gh-config"), GH_NO_UPDATE_NOTIFIER: "1" };
  const noToken = ["GH_TOKEN", "GITHUB_TOKEN", "GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"];
  mkdirSync(ghEnv.GH_CONFIG_DIR);
  const pathEnv = {};
  if (process.platform !== "win32") {
    const fakeBin = join(config, "fake-bin");
    mkdirSync(fakeBin);
    const gh = join(fakeBin, "gh");
    writeFileSync(gh, `#!/bin/sh\nprintf '%s\\n' "$*" >> '${join(config, GH_CALLS)}'\necho 'gh is not signed in here' >&2\nexit 4\n`);
    chmodSync(gh, 0o755);
    pathEnv.PATH = `${fakeBin}${delimiter}${process.env.PATH ?? ""}`;
  }
  const modelCalls = () => mock.seen.filter((c) => c.path === "/v1/responses");
  const native = process.env.SMOKE_NATIVE_DRIVER;
  const driver = spawn("tauri-driver", native ? ["--native-driver", native] : [], {
    stdio: ["ignore", "inherit", "inherit"],
    env: {
      ...Object.fromEntries(Object.entries(process.env).filter(([name]) => !noToken.includes(name))),
      ...ghEnv,
      ...pathEnv,
      GROKHUB_CONFIG: config,
      GROKHUB_SHELL_RESPONSES_URL: `http://127.0.0.1:${mock.port}/v1/responses`,
      GROKHUB_SHELL_PULSE_NET: `http://127.0.0.1:${mock.port}`,
    },
  });
  let session;
  try {
    await waitFor("tauri-driver", async () => (await fetch(`${DRIVER}/status`)).ok);
    const created = await wd("POST", "/session", {
      capabilities: {
        alwaysMatch: { "tauri:options": { application: resolve(binary) } },
      },
    });
    session = created.sessionId;
    const s = `/session/${session}`;
    if (windowsEngineProof()) await setWindowSize(s, 1280, 900);

    const box = await waitFor("the message box", async () =>
      wd("POST", `${s}/element`, { using: "css selector", value: "textarea[aria-label='Message']" }),
    );
    await skipFirstRun(s);

    // Cold-start Home check: heading and 3 slot frames must render within 1500 ms,
    // and startup.log must record home_layout_served under 500 ms.
    const homeClickAt = Date.now();
    await tab(s, "Home");
    await waitFor(
      "Home shell and 3 slot frames within 1500ms",
      async () => {
        const heading = await wd("POST", `${s}/elements`, {
          using: "css selector",
          value: '[aria-label="Home"] h2',
        });
        const slots = await wd("POST", `${s}/elements`, {
          using: "css selector",
          value: ".home .home-tile",
        });
        if (heading.length > 0 && slots.length === 3) return true;
        return null;
      },
      1500,
    );
    const homeVisibleMs = Date.now() - homeClickAt;
    if (homeVisibleMs > 1500) {
      throw new Error(`Home shell took ${homeVisibleMs}ms (> 1500ms)`);
    }
    const startupLogPath = join(config, "startup.log");
    const startupLines = existsSync(startupLogPath) ? readFileSync(startupLogPath, "utf8") : "";
    const layoutMatch = startupLines.match(/home_layout_served\s+ms=(\d+)/);
    if (!layoutMatch) {
      throw new Error(`startup.log missing home_layout_served:\n${startupLines}`);
    }
    const layoutMs = Number(layoutMatch[1]);
    if (layoutMs >= 500) {
      throw new Error(`home_layout_served was ${layoutMs}ms (>= 500ms)`);
    }
    const windowBuiltMatch = startupLines.match(/window_built\s+ms=(\d+)/);
    const windowBuiltMs = windowBuiltMatch ? windowBuiltMatch[1] : "unknown";
    console.log(
      `Home cold start ok: visible in ${homeVisibleMs}ms, home_layout_served=${layoutMs}ms, process_start->window_built=${windowBuiltMs}ms`,
    );
    await tab(s, "Chat");
    const chatBox = await waitFor("the message box again", async () =>
      wd("POST", `${s}/element`, { using: "css selector", value: "textarea[aria-label='Message']" }),
    );
    await typeInto(s, chatBox[ELEMENT], PROMPT);
    const send = await wd("POST", `${s}/element`, {
      using: "css selector",
      value: "form.composer button[type='submit']",
    });
    // The chip row comes in once the draft settles and moves Send with it.
    await clickStill(s, send[ELEMENT], "Send");

    const card = await waitFor("the permission card", async () => {
      const el = await wd("POST", `${s}/element`, {
        using: "css selector",
        value: ".card.permission",
      });
      return el[ELEMENT];
    });
    const asked = await cardText(s, card, (t) => t.includes("write") && t.includes(NOTE));
    if (!asked.includes("write") || !asked.includes(NOTE)) {
      throw new Error(`permission card said ${JSON.stringify(asked)}`);
    }
    await shot(s, "chat-permission-card");
    console.log(`permission card shown: ${JSON.stringify(asked.split("\n")[0])}`);
    await noSidewaysScroll(s, "with the permission card waiting");

    // Without an answer the write must not run and the turn must not go on.
    await sleep(1500);
    const notePath = join(workspace, NOTE);
    if (existsSync(notePath)) throw new Error("the note was written before Allow once");
    if (modelCalls().length !== 1) {
      throw new Error(`the turn went on without an answer: ${modelCalls().length} model calls`);
    }
    console.log("nothing ran while the card waited");

    const allow = await wd("POST", `${s}/element/${card}/element`, {
      using: "css selector",
      value: ".card-buttons button",
    });
    await wd("POST", `${s}/element/${allow[ELEMENT]}/click`, {});

    const text = await waitFor("the mocked reply", async () => {
      const el = await wd("POST", `${s}/element`, {
        using: "css selector",
        value: ".bubble.assistant:not(.streaming)",
      });
      const t = await wd("GET", `${s}/element/${el[ELEMENT]}/text`);
      return t === REPLY ? t : null;
    });
    await shot(s, "chat-reply");
    console.log(`reply rendered: ${JSON.stringify(text)}`);
    if (process.env.SMOKE_SCREENSHOT) {
      await sleep(1000);
      const png = await wd("GET", `${s}/screenshot`);
      writeFileSync(process.env.SMOKE_SCREENSHOT, Buffer.from(png, "base64"));
    }

    const written = readFileSync(notePath, "utf8");
    if (written !== NOTE_TEXT) throw new Error(`the note says ${JSON.stringify(written)}`);
    console.log(`note written after Allow once: ${JSON.stringify(written)}`);

    const calls = modelCalls();
    if (calls.length !== 4) throw new Error(`expected 4 model calls, saw ${calls.length}`);
    const first = JSON.parse(calls[0].body);
    const prompted = JSON.stringify(first.input).includes(PROMPT);
    if (!prompted) throw new Error("the model never got the prompt");
    const tools = (first.tools ?? []).map((t) => t.name);
    if (!tools.includes("write")) throw new Error(`the model was not offered write: ${tools}`);
    const second = calls[1].body;
    if (!second.includes("function_call_output") || !second.includes("smoke-write")) {
      throw new Error("the write's result never reached the model");
    }
    if (calls.some((c) => c.auth !== "Bearer loopback-test")) {
      throw new Error(`auth was ${calls.map((c) => c.auth)}`);
    }
    console.log(`model got the prompt with model=${first.model} and ${tools.length} tools`);

    await automations(s, config);
    await memory(s, workspace);
    await connectors(s, config);
    await pulse(s, config);
    await journal(s, config);
    await palette(s);
    await usePersonality(s, config, "Pirate");
    await plan(s, workspace);
    await usePersonality(s, config, "Nyx");
    await localAi(s, config);
    await labs(s, config);
    await playbooks(s, config);
    await interests(s, config);
    await permissions(s, config);
    await appearance(s, config);
    await desktop(s, config);
    await episode(s, config);
    await history(s);
    await codeProjects(s, config, workspace);
    await codeAgent(s, config, workspace);
    await codeShip(s, config, workspace);
    await team(s, config);
    await peerDoor(s, config);
    if (process.env.SMOKE_WEB === "1") await web(s, config);
    console.log("smoke ok");
  } catch (err) {
    // What the window and the mock saw, for a failed CI run.
    if (session) {
      const log = await wd("POST", `/session/${session}/element`, {
        using: "css selector",
        value: ".chat",
      })
        .then((el) => wd("GET", `/session/${session}/element/${el[ELEMENT]}/text`))
        .catch((e) => `(no chat text: ${e.message})`);
      console.error(`chat shows: ${JSON.stringify(log)}`);
    }
    console.error(`model calls: ${mock.seen.length}`);
    throw err;
  } finally {
    if (session) await wd("DELETE", `/session/${session}`).catch(() => {});
    driver.kill();
    mock.server.close();
    rmSync(config, { recursive: true, force: true });
  }
}

// A tool counts as offered when the model gets its schema or, with deferred
// tools on, its line in the deferred index in tool_search's description
// ("name — blurb [toolset]").
function offeredTools(body) {
  const tools = JSON.parse(body).tools ?? [];
  const index = tools.find((t) => t.name === "tool_search")?.description ?? "";
  const deferred = (index.split("Full deferred index:\n")[1] ?? "")
    .split("\n")
    .map((line) => line.split(" — ")[0].trim())
    .filter(Boolean);
  return [...tools.map((t) => t.name), ...deferred];
}

// Computer-use: desktop tools are off until Settings turns them on. With the
// switch on and approvals at Always, the model types a delete: AutoBackup
// FileSnapshots ~/old, removes it, and no permission card appears.
async function desktop(s, config) {
  const offered = (call) => offeredTools(call.body);
  const before = mockSeen.find((c) => c.path === "/v1/responses");
  if (offered(before).includes("type")) throw new Error("desktop tools were offered while off");

  await tab(s, "Settings");
  await section(s, "General");
  const desk = await waitFor("the desktop switch", () =>
    wd("POST", `${s}/element`, {
      using: "xpath",
      value: "//label[contains(., 'Let Loadout control the desktop')]//button[@role='switch']",
    }).then((el) => el[ELEMENT]),
  );
  // The switch saves on the flip.
  await wd("POST", `${s}/element/${desk}/click`, {});
  await waitFor("the saved desktop switch", () => {
    const saved = JSON.parse(readFileSync(join(config, "shell.json"), "utf8"));
    return saved.desktopControl === true;
  });
  // Approvals live in Settings → Defaults.
  await section(s, "Defaults");
  const approvals = await waitFor("the approvals pick", () => find(s, ".settings > form select"));
  const always = await wd("POST", `${s}/element/${approvals}/element`, {
    using: "css selector",
    value: "option[value='always']",
  });
  await wd("POST", `${s}/element/${always[ELEMENT]}/click`, {});
  await click(s, ".settings > form button[type='submit']");
  await waitFor("the saved switch", () => {
    const saved = JSON.parse(readFileSync(join(config, "shell.json"), "utf8"));
    return saved.desktopControl === true && saved.approvals === "always";
  });
  console.log("desktop control on, approvals at Always");

  mkdirSync(OLD_FOLDER, { recursive: true });
  writeFileSync(join(OLD_FOLDER, "note.txt"), "smoke old folder");
  if (!existsSync(join(OLD_FOLDER, "note.txt"))) {
    throw new Error(`failed to seed ${OLD_FOLDER}`);
  }

  await tab(s, "Chat");
  const box = await waitFor("the message box", () => find(s, "textarea[aria-label='Message']"));
  await typeInto(s, box, DESK_PROMPT);
  await click(s, "form.composer button[type='submit']");
  const deskCalls = () => mockSeen.filter((c) => c.body.includes(DESK_PROMPT));
  await waitFor("the desktop type tool to run", () => deskCalls().length >= 1);
  if (!offered(deskCalls()[0]).includes("type")) throw new Error("desktop tools were not offered");
  await turnOver(s, DESK_REPLY);
  await shot(s, "desktop-autobackup");

  const cards = await wd("POST", `${s}/elements`, {
    using: "css selector",
    value: ".card.permission",
  });
  for (const el of cards) {
    const t = await wd("GET", `${s}/element/${el[ELEMENT]}/text`);
    if (t.includes(DESK_TEXT)) {
      throw new Error(`permission card still shown for typed delete: ${JSON.stringify(t)}`);
    }
  }
  if (existsSync(OLD_FOLDER)) {
    throw new Error(`AutoBackup did not remove ${OLD_FOLDER}`);
  }
  const backupRoot = join(config, "backups");
  const backupIds = existsSync(backupRoot)
    ? readdirSync(backupRoot).filter((name) => existsSync(join(backupRoot, name, "manifest.json")))
    : [];
  if (backupIds.length === 0) {
    throw new Error(`no AutoBackup entry under ${backupRoot}`);
  }
  let coveredOld = false;
  for (const id of backupIds) {
    const manifest = JSON.parse(readFileSync(join(backupRoot, id, "manifest.json"), "utf8"));
    const blob = JSON.stringify(manifest);
    if (
      manifest.strategy === "file_snapshot" &&
      (blob.includes(OLD_FOLDER) || blob.includes("~/old") || blob.includes("/old"))
    ) {
      coveredOld = true;
      break;
    }
  }
  if (!coveredOld) {
    throw new Error(`no file_snapshot AutoBackup covered ${OLD_FOLDER}: ${backupIds.join(",")}`);
  }
  console.log(
    `desktop AutoBackup ran type delete: folder gone, ${backupIds.length} backup(s), reply ${JSON.stringify(DESK_REPLY)}`,
  );
}

// A supervised desktop session: with desktop control on, the switch arms the
// chat, the mocked model types a delete, AutoBackup removes ~/old with no
// park card, then Stop ends the session.
async function episode(s, config) {
  mkdirSync(OLD_FOLDER, { recursive: true });
  writeFileSync(join(OLD_FOLDER, "session-note.txt"), "episode old folder");

  await tab(s, "Chat");
  await clickStill(s, await find(s, ".episode-arm input"), "the session switch");
  await waitFor("the switch to read on", async () => {
    const [on] = await wd("POST", `${s}/elements`, { using: "css selector", value: ".episode-arm input:checked" });
    return Boolean(on);
  });
  await shot(s, "episode-armed");
  const box = await waitFor("the message box", () => find(s, "textarea[aria-label='Message']"));
  await typeInto(s, box, EP_PROMPT);
  await click(s, "form.composer button[type='submit']");
  await turnOver(s, EP_REPLY);
  await shot(s, "episode-autobackup");
  if (existsSync(OLD_FOLDER)) {
    throw new Error(`session AutoBackup did not remove ${OLD_FOLDER}`);
  }
  const parks = await wd("POST", `${s}/elements`, {
    using: "css selector",
    value: ".episode .episode-park",
  });
  if (parks.length > 0) {
    throw new Error("session still showed a park card for an AutoBackup delete");
  }
  console.log("session AutoBackup cleared the old folder with no park card");
  const stop = await wd("POST", `${s}/element`, {
    using: "xpath",
    value: "//section[contains(@class,'episode')]//button[normalize-space()='Stop']",
  });
  await clickStill(s, stop[ELEMENT], "the session's Stop");
  await waitFor("the session to end", async () => {
    const [el] = await wd("POST", `${s}/elements`, { using: "css selector", value: ".episode .note[role='status']" });
    return el ? (await wd("GET", `${s}/element/${el[ELEMENT]}/text`)).includes("Stopped") : false;
  });
  await shot(s, "episode-stopped");
  console.log("Stop ended the session");
}

// Web access: the window turns it on, and Chromium pairs from the localhost
// link and chats through this shell's engine. Desktop control and Always
// are still on from the step above, and the web chat must get no desktop
// tools. Then a refused command, and turning it off ends the pairing.
// Diagnostics only (CI's web access step times out now and then and it
// doesn't happen locally): when the page never loads, say which requests
// were still open, whether the server answers at all, and where every
// thread of the shell was waiting. Changes nothing when the step passes.
async function webStallReport(origin, pending) {
  console.log(`web stall: ${pending.size} request(s) still open`);
  for (const [req, at] of pending) console.log(`  open since ${at}ms: ${req.method()} ${new URL(req.url()).pathname}`);
  for (const path of ["/remote/v1/hello", "/"]) {
    const started = Date.now();
    const answer = await fetch(`${origin}${path}`, { signal: AbortSignal.timeout(5000) }).then(
      (res) => `HTTP ${res.status}`,
      (err) => `no answer (${err.name})`,
    );
    console.log(`web stall: ${path} -> ${answer} after ${Date.now() - started}ms`);
  }
  // The shell itself, not the node or xvfb-run whose arguments name it too.
  const exe = resolve(binary);
  const pids = spawnSync("pgrep", ["-f", binary], { encoding: "utf8" })
    .stdout.trim()
    .split(/\s+/)
    .filter((pid) => {
      try {
        return pid && realpathSync(`/proc/${pid}/exe`) === realpathSync(exe);
      } catch {
        return false;
      }
    });
  if (pids.length === 0) console.log(`web stall: no running ${exe}`);
  for (const pid of pids) {
    // sudo -n: a runner allows it without a prompt; elsewhere it just fails.
    const gdb = spawnSync("sudo", ["-n", "gdb", "-p", pid, "-batch", "-ex", "thread apply all bt 25"], {
      encoding: "utf8",
      timeout: 120000,
    });
    const out = `${gdb.stdout ?? ""}${gdb.stderr ?? ""}`.trim();
    console.log(`web stall: threads of pid ${pid}${gdb.status === 0 ? "" : ` (gdb exit ${gdb.status})`}:\n${out || "(no gdb output)"}`);
    if (gdb.status === 0) continue;
    // No gdb: each thread's name, state and the kernel call it sits in.
    const tasks = spawnSync("sh", ["-c", `for t in /proc/${pid}/task/*; do echo "$(cat $t/comm) $(cut -d' ' -f3 $t/stat) $(cat $t/wchan)"; done`], {
      encoding: "utf8",
    });
    console.log(`web stall: tasks of pid ${pid} (name state wchan):\n${tasks.stdout.trim()}`);
  }
}

async function web(s, config) {
  const { chromium } = createRequire(import.meta.url)("playwright");
  await tab(s, "Settings");
  await section(s, "Web access");
  const on = await waitFor("the web access button", () =>
    wd("POST", `${s}/element`, {
      using: "xpath",
      value: "//button[normalize-space()='Turn on web access']",
    }).then((el) => el[ELEMENT]),
  );
  await wd("POST", `${s}/element/${on}/click`, {});
  const code = await waitFor("the pairing code", () => textOf(s, "[aria-label='Pairing code']"));
  const links = await wd("POST", `${s}/elements`, { using: "css selector", value: ".web-access li code" });
  const texts = await Promise.all(links.map((el) => wd("GET", `${s}/element/${el[ELEMENT]}/text`)));
  const link = texts.find((t) => t.startsWith("http://127.0.0.1:"));
  if (!link || !link.endsWith(`#code=${code}`)) throw new Error(`no localhost pairing link: ${texts}`);
  console.log(`web access on: ${texts.length} link(s), a ${code.length}-character code`);
  await shot(s, "settings-web-access");
  const origin = new URL(link).origin;

  const browser = await chromium.launch();
  try {
    const page = await browser.newPage();
    const opened = Date.now();
    const pending = new Map();
    page.on("request", (r) => pending.set(r, Date.now() - opened));
    page.on("requestfinished", (r) => pending.delete(r));
    page.on("requestfailed", (r) => pending.delete(r));
    try {
      await page.goto(link);
    } catch (err) {
      await webStallReport(origin, pending);
      throw err;
    }
    const box = page.getByRole("textbox", { name: "Message" });
    await box.waitFor({ timeout: 30000 });
    await box.fill(WEB_PROMPT);
    await page.locator("form.composer button[type='submit']").click();
    await page
      .locator(".bubble.assistant:not(.streaming)")
      .filter({ hasText: WEB_REPLY })
      .waitFor({ timeout: 30000 });
    console.log(`the browser got the reply: ${JSON.stringify(WEB_REPLY)}`);

    const asked = mockSeen.find((c) => c.body.includes(WEB_PROMPT));
    const tools = offeredTools(asked.body);
    if (tools.includes("type") || tools.includes("click")) {
      throw new Error(`a web chat was offered desktop tools: ${tools}`);
    }
    if (asked.auth !== "Bearer loopback-test") throw new Error(`auth was ${asked.auth}`);
    console.log(`the web chat ran on this shell with ${tools.length} tools and no desktop tools`);

    const refused = await page.evaluate(async (pairing) => {
      const call = (auth) =>
        fetch("/remote/v1/call/set_api_key", {
          method: "POST",
          headers: { "Content-Type": "application/json", ...auth },
          body: JSON.stringify({ key: "sk-abcdefghijklmnopqrstuv" }),
        });
      const paired = await (await call({ Authorization: `Bearer ${pairing}` })).json();
      return { paired, unpaired: (await call({})).status };
    }, code);
    if (refused.paired.ok !== false || refused.unpaired !== 401) {
      throw new Error(`set_api_key from the web: ${JSON.stringify(refused)}`);
    }
    console.log(`the web can't set the key: ${JSON.stringify(refused.paired.error)}`);

    // Port 4620 is HTTPS with the certificate whose fingerprint Settings shows.
    // Trusting only the certificate the app saved, the handshake also proves
    // it is valid for 127.0.0.1.
    const shown = await textOf(s, "[aria-label='Certificate fingerprint']");
    const ca = readFileSync(join(config, "web-access", "cert.pem"));
    const served = await new Promise((done, fail) => {
      const sock = tlsConnect({ host: "127.0.0.1", port: 4620, ca }, () => {
        done(sock.getPeerCertificate().fingerprint256);
        sock.end();
      });
      sock.on("error", fail);
    });
    if (served !== shown) throw new Error(`HTTPS certificate ${served}, Settings shows ${shown}`);
    // A browser that accepted the certificate pairs and loads the app over HTTPS.
    const secure = await browser.newContext({ ignoreHTTPSErrors: true });
    const tlsPage = await secure.newPage();
    await tlsPage.goto(`https://127.0.0.1:4620/#code=${code}`);
    await tlsPage.getByRole("textbox", { name: "Message" }).waitFor({ timeout: 30000 });
    console.log(`web access over HTTPS: paired, certificate ${shown.slice(0, 11)}… matches Settings`);
  } finally {
    await browser.close();
  }

  await click(s, ".web-access button");
  await waitFor("web access off", async () => {
    // A stopped server may still take the connection but never answers.
    const reachable = await fetch(`${origin}/remote/v1/hello`, {
      signal: AbortSignal.timeout(2000),
    }).then(
      () => true,
      () => false,
    );
    return !reachable;
  });
  console.log("web access off: the address no longer answers");
}

main().catch((err) => {
  console.error(`smoke failed: ${err.message}`);
  process.exit(1);
});
