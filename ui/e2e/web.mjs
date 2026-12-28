// Web app smoke test (cross-platform Phase 5): a mocked desktop serves the
// built UI (ui/dist) and the remote API on one origin, the way GrokHub on
// your computer will. Chromium opens the pairing link, lands on Home with every
// tile filled, opens Chat from the rail, sends a chat, answers
// a tool that runs with no approval card, and gets the reply. Pulse shows a post
// with its image and takes a Love; an idea's menu holds its three actions and
// a click on its row puts the action in the chat box. Then it checks the pairing code is in no
// browser store and a reload asks to pair again.
//
//   npm run build --prefix ui && node ui/e2e/web.mjs
//
// The protocol is in docs/cross-platform/README.md (Phase 5).

import { createReadStream, existsSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { extname, join, normalize, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const { chromium } = createRequire(import.meta.url)("playwright");

const PORT = 4620;
const ORIGIN = `http://127.0.0.1:${PORT}`;
// An obvious fake; the real desktop makes a random one.
const CODE = "pair-abcdefghijklmnop";
const PROMPT = "web smoke: say hello";
const REPLY = "Hello from the web smoke test";
const TOOL = "write_file";
const POST_TITLE = "Web smoke: Pulse reaches the browser";
const IDEA_TITLE = "Web smoke weekly digest";
const IDEA_ACTION = "every Friday at 5, gather the week's web smoke news";
// A 1x1 PNG, the cached image the desktop hands back as a data URL.
const IMAGE =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYPj/HwADAgH/eL9GtQAAAABJRU5ErkJggg==";
const DIST = resolve(fileURLToPath(new URL("../dist", import.meta.url)));
const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".css": "text/css",
  ".svg": "image/svg+xml",
  ".png": "image/png",
};

const STATE = {
  calls: [],
  streams: new Set(),
  loved: false,
  acts: [],
};

function pulsePage() {
  return {
    feed: [
      {
        id: "web-post",
        source: "pulse:writer",
        title: POST_TITLE,
        summary: "Pulse now works from [the browser](https://example.com/web).",
        because: "",
        icon: "🚀",
        why: "You asked for GrokHub news.",
        images: ["0123456789abcdef.png"],
        createdAt: Date.now() - 60000,
        ago: "1m ago",
        link: "https://example.com/web",
        model: "",
        loved: STATE.loved,
      },
    ],
    ideas: [
      {
        label: "",
        ideas: [
          {
            id: "web-idea",
            title: IDEA_TITLE,
            icon: "🛠️",
            summary: "I can gather the week's web smoke news into one digest.",
            kind: "Automate",
            action: IDEA_ACTION,
          },
        ],
      },
    ],
  };
}

const XP = {
  level: 3,
  title: "Rookie",
  xp: 1240,
  nextLevelXp: 1600,
  frac: 0.4,
  today: 20,
  week: { days: [true, false, false, false, false, false, false], today: 0, active: 1, target: 3, inARow: 1, played: 2, freezes: 0 },
};

function view(state, big, caption, rest = {}) {
  return {
    kind: "view",
    view: {
      state,
      tag: null,
      text: { big, caption, detail: null, tone: state === "ready" ? "normal" : "quiet" },
      rows: [],
      progress: null,
      buttons: [],
      tap: null,
      updatedMs: null,
      ...rest,
    },
  };
}

const UP_NEXT = view("unsupported", "—", "Shows on the PC that runs Nyx Agent");

// The default Command Center layout as `get_home_layout` sends it to a paired
// browser (src-tauri/src/home.rs). PC Rig is still warming there; its reading
// comes from `get_home_slot`, as on a cold start.
const HOME_SLOTS = [
  ["large", "large", "workboard", "Workboard", 60, view("ready", "2 open", "1 in progress · 3 done")],
  ["medium-1", "medium", "decisions", "Decisions", 30, view("ready", "All clear", "Nothing waits on you")],
  ["medium-2", "medium", "pc_loadout", "PC Rig", 5, view("warming", "…", "Reading this PC…")],
  ["small-1", "small", "objectives", "Objectives", 30, { kind: "objectives", today: [], xp: XP }],
  ["small-2", "small", "recent_chats", "Recent Chats", 30, { kind: "recentChats", chats: [] }],
  ["small-3", "small", "automations", "Automations", 60, { kind: "automations", active: 0, next: [] }],
  ["small-4", "small", "up_next", "Up Next", 300, UP_NEXT],
].map(([slot, size, module, name, refreshSecs, tile]) => ({ slot, size, module, name, purpose: "", refreshSecs, tile }));

// The slow tiles Home reads one at a time after the layout.
const HOME_TILES = {
  pc_loadout: view("ready", "Web smoke GPU", "All good"),
  up_next: UP_NEXT,
};

// What each tile says once Home has settled.
const HOME_TEXT = {
  Workboard: "2 open",
  Decisions: "All clear",
  "PC Rig": "Web smoke GPU",
  Objectives: "No objectives for today.",
  "Recent Chats": "No chats yet.",
  Automations: "Nothing scheduled.",
  "Up Next": "Shows on the PC that runs Nyx Agent",
};

function homePage() {
  return {
    preset: "command_center",
    xpBar: true,
    slots: HOME_SLOTS,
    xp: XP,
    glance: { memories: 0, proposed: 0, connectors: 0, connected: 0, failing: 0 },
    phone: null,
    dynamicTiles: true,
  };
}

function settings() {
  return {
    model: "grok-4.7",
    closeToTray: true,
    hasApiKey: true,
    workspace: "",
    workspacePath: "/home/user/GrokHub",
    approvals: "ask",
    desktopControl: false,
    version: "3.1.0",
  };
}

function emit(event, payload) {
  const frame = `data: ${JSON.stringify({ event, payload })}\n\n`;
  for (const res of STATE.streams) res.write(frame);
}

function chat(conversationId, event) {
  emit("chat://event", { conversationId, event });
}

/** One turn: the host asks for a yes, the chat draws no card and the tool runs, then a reply in two parts. */
async function sendChat({ conversationId, text }) {
  if (text !== PROMPT) return { ok: false, error: `unexpected prompt: ${text}` };
  chat(conversationId, {
    kind: "permission",
    id: "call-1",
    title: TOOL,
    action: "notes.txt",
    reason: "It changes a file.",
  });
  chat(conversationId, {
    kind: "tool",
    id: "call-1",
    title: TOOL,
    status: "done",
    detail: "",
  });
  chat(conversationId, { kind: "text", text: REPLY.slice(0, 9) });
  chat(conversationId, { kind: "text", text: REPLY.slice(9) });
  chat(conversationId, { kind: "done", stop: "end_turn" });
  return { ok: true, value: "end_turn" };
}

const COMMANDS = {
  get_settings: () => ({ ok: true, value: settings() }),
  get_home_layout: () => ({ ok: true, value: homePage() }),
  // Chat's side column reads the same page.
  get_home: () => ({ ok: true, value: homePage() }),
  get_home_slot: ({ module }) =>
    HOME_TILES[module]
      ? { ok: true, value: HOME_TILES[module] }
      : { ok: false, error: `unexpected Home tile: ${module}` },
  quick_chips: () => ({ ok: true, value: [] }),
  get_behavior: () => ({
    ok: true,
    value: {
      closeToTray: true,
      behavior: { autocomplete: false, quietStart: "", quietEnd: "", dailyTokenBudget: 0, pauseOverBudget: false },
      budgets: [{ value: 0, label: "Off" }],
    },
  }),
  get_privacy: () => ({
    ok: true,
    value: {
      offlineOnly: false,
      localReady: false,
      sent: "0 calls sent off-device this week",
      hosts: [],
      encrypted: true,
      encryptedNote: "Personal memory and the logs are sealed with your keyring.",
      dataFolder: "/home/user/.config/GrokHub",
      canOpenFolder: true,
    },
  }),
  get_background: () => ({
    ok: true,
    value: { runner: "Nyx Agent runs automations on their schedule while it is open or in the tray.", nextDue: null, quiet: "No quiet hours", budget: "Daily token budget: Off", rows: [] },
  }),
  send_chat: sendChat,
  cancel_chat: () => ({ ok: true, value: null }),
  close_chat: () => ({ ok: true, value: null }),
  list_automations: () => ({ ok: true, value: [] }),
  get_memory: () => ({
    ok: true,
    value: {
      global: "",
      workspace: "",
      globalPath: "",
      workspacePath: "",
      amr: false,
      writesOn: false,
      rows: [],
    },
  }),
  list_connectors: () => ({ ok: true, value: [] }),
  get_pulse: () => ({ ok: true, value: pulsePage() }),
  pulse_act: ({ id, act }) => {
    if (id === "web-post" && act === "love") STATE.loved = true;
    else if (!(id === "web-idea" && act === "accept")) return { ok: false, error: `unexpected act: ${act}` };
    STATE.acts.push(`${id}:${act}`);
    return { ok: true, value: pulsePage() };
  },
  pulse_image: ({ name }) =>
    name === "0123456789abcdef.png" ? { ok: true, value: IMAGE } : { ok: false, error: "no such image" },
};

function json(res, status, body) {
  const text = JSON.stringify(body);
  res.writeHead(status, {
    "Content-Type": "application/json",
    "Content-Length": Buffer.byteLength(text),
    "Cache-Control": "no-store",
  });
  res.end(text);
}

function authorized(req) {
  return req.headers.authorization === `Bearer ${CODE}`;
}

function serveFile(req, res) {
  const path = decodeURIComponent(new URL(req.url, ORIGIN).pathname);
  let file = normalize(join(DIST, path));
  if (!file.startsWith(DIST + sep) && file !== DIST) return json(res, 404, {});
  if (!existsSync(file) || statSync(file).isDirectory()) file = join(DIST, "index.html");
  res.writeHead(200, { "Content-Type": TYPES[extname(file)] ?? "application/octet-stream" });
  createReadStream(file).pipe(res);
}

function startDesktop() {
  const server = createServer((req, res) => {
    const { pathname } = new URL(req.url, ORIGIN);
    if (pathname === "/remote/v1/hello") return json(res, 200, { kind: "grokhub-remote", version: 1 });
    if (pathname === "/remote/v1/events") {
      if (!authorized(req)) return json(res, 401, { ok: false, error: "pair first" });
      res.writeHead(200, { "Content-Type": "text/event-stream", "Cache-Control": "no-store" });
      res.write(": open\n\n");
      STATE.streams.add(res);
      req.on("close", () => STATE.streams.delete(res));
      return;
    }
    const called = /^\/remote\/v1\/call\/([a-z_]+)$/.exec(pathname);
    if (called) {
      STATE.calls.push({ command: called[1], auth: req.headers.authorization, method: req.method });
      if (req.method !== "POST") return json(res, 405, { ok: false, error: "POST only" });
      if (!authorized(req)) return json(res, 401, { ok: false, error: "pair first" });
      let body = "";
      req.on("data", (chunk) => (body += chunk));
      req.on("end", async () => {
        const run = COMMANDS[called[1]];
        if (!run) return json(res, 200, { ok: false, error: `not on the web: ${called[1]}` });
        json(res, 200, await run(JSON.parse(body || "{}")));
      });
      return;
    }
    serveFile(req, res);
  });
  return new Promise((ok) => server.listen(PORT, "127.0.0.1", () => ok(server)));
}

function check(ok, message) {
  if (!ok) throw new Error(message);
}

async function main() {
  check(existsSync(join(DIST, "index.html")), "build the UI first: npm run build --prefix ui");
  const server = await startDesktop();
  console.log(`mock desktop at ${ORIGIN}`);
  const browser = await chromium.launch();
  try {
    const context = await browser.newContext();
    const page = await context.newPage();
    page.on("console", (msg) => {
      if (msg.type() === "error") console.log(`browser: ${msg.text()}`);
    });

    await page.goto(`${ORIGIN}/#code=${CODE}`);
    // The web app opens on Home. Every tile must fill, with no error anywhere.
    const home = page.getByLabel("Home", { exact: true }).and(page.locator(".home"));
    await home.getByRole("heading", { name: "Home", exact: true }).waitFor({ timeout: 30000 });
    for (const [name, text] of Object.entries(HOME_TEXT)) {
      const tile = home.getByRole("gridcell", { name, exact: true });
      await tile.filter({ hasText: text }).waitFor({ timeout: 10000 });
    }
    const tiles = await home.getByRole("gridcell").count();
    check(tiles === HOME_SLOTS.length, `Home shows ${tiles} tiles, not ${HOME_SLOTS.length}`);
    const errors = await home.locator(".status--error, [data-tile-state='error'], [data-tile-state='degraded']").allTextContents();
    check(errors.length === 0, `Home shows an error: ${errors.join(" | ")}`);
    const homeText = await home.innerText();
    check(!/not on the web|Can't connect/.test(homeText), `Home shows an error: ${homeText}`);
    console.log(`home: ${tiles} tiles filled, no error`);
    check(!page.url().includes("code="), `the pairing code stayed in the address: ${page.url()}`);
    const tabs = await page.locator("nav.rail button").allTextContents();
    console.log(`paired; rail=${tabs.join(",")}`);
    check(tabs.includes("Pulse"), "the web app hid Pulse");

    await page.locator("nav.rail button", { hasText: /^Chat$/ }).click();
    const box = page.getByRole("textbox", { name: "Message" });
    await box.waitFor({ timeout: 30000 });

    await box.fill(PROMPT);
    await page.locator("form.composer button[type='submit']").click();
    const reply = page.locator(".bubble.assistant:not(.streaming)");
    await reply.filter({ hasText: REPLY }).waitFor({ timeout: 30000 });
    console.log(`reply: ${await reply.first().textContent()}`);
    check(
      (await page.getByRole("group", { name: `Approve ${TOOL}` }).count()) === 0,
      "the chat drew an approval card",
    );

    // A phone-width browser: the conversation and the composer fit the screen.
    await page.setViewportSize({ width: 360, height: 740 });
    const wide = await page.evaluate(() => ({
      page: document.documentElement.scrollWidth,
      screen: document.documentElement.clientWidth,
    }));
    check(wide.page <= wide.screen, `the chat is wider than a phone: ${JSON.stringify(wide)}`);
    // The grouped rail stays a side column. Send must stay clickable.
    await page.locator("nav.rail .rail-section").first().waitFor({ timeout: 10000 });
    const covered = await page.evaluate(() => {
      const send = document.querySelector("form.composer button[type='submit']");
      const r = send.getBoundingClientRect();
      const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return send.contains(hit) ? "" : (hit?.outerHTML.slice(0, 80) ?? "nothing");
    });
    check(covered === "", `the views bar covers Send on a phone: ${covered}`);
    // One row: no rail item spills out of the bar over the page.
    const spill = await page.evaluate(() => {
      const bar = document.querySelector(".rail").getBoundingClientRect();
      return [...document.querySelectorAll("nav.rail button")]
        .map((b) => b.getBoundingClientRect())
        // A button the layout hides has no box.
        .filter((r) => r.width > 0 && r.height > 0)
        .filter((r) => r.top < bar.top - 1 || r.bottom > bar.bottom + 1).length;
    });
    check(spill === 0, `${spill} tab(s) spill out of the phone's views bar`);
    await page.setViewportSize({ width: 1280, height: 720 });

    await page.locator("nav.rail button", { hasText: "Pulse" }).click();
    const post = page.getByRole("listitem", { name: POST_TITLE });
    await post.getByRole("button", { name: "Open image 1" }).waitFor({ timeout: 30000 });
    await post.getByRole("button", { name: "Like", exact: true }).click();
    await post.locator("button[aria-label='Like'][aria-pressed='true']").waitFor({ timeout: 30000 });
    check(STATE.loved, "Like never reached the desktop");
    console.log("pulse: post with its image shown, Like sent");

    await page.getByRole("button", { name: "For You", exact: true }).click();
    const idea = page.getByRole("listitem", { name: IDEA_TITLE });
    await idea.locator(".card-row button").first().waitFor({ timeout: 30000 });
    check((await idea.getByRole("button", { name: "More", exact: true }).count()) === 1, "the idea has no corner menu");
    check((await idea.getByRole("button", { name: "Dismiss", exact: true }).count()) === 1, "the idea has no Dismiss");
    const buttons = (await idea.locator(".card-row button").allTextContents()).map((t) =>
      t.replace(/[\u2661\u2665]/g, "").trim(),
    );
    check(
      buttons.join("|") === "Like|Let's do it",
      `the idea buttons say ${JSON.stringify(buttons)}`,
    );
    await idea.getByRole("button", { name: new RegExp(IDEA_TITLE) }).click();
    await page.getByRole("textbox", { name: "Message" }).waitFor({ timeout: 30000 });
    const typed = await page.getByRole("textbox", { name: "Message" }).inputValue();
    check(typed === IDEA_ACTION, `the chat box says ${JSON.stringify(typed)}`);
    check(STATE.acts.includes("web-idea:accept"), "Let's do it never reached the desktop");
    console.log(`pulse: idea buttons ${buttons.join(", ")}; the row filled the chat box`);

    // Every view renders on what the desktop sends; a missing field here
    // once blanked the whole page.
    // Connectors and Automations sit inside More on the grouped rail; Personal sits in You.
    const more = page.locator("nav.rail button.rail-more[aria-expanded='false']");
    if (await more.count()) await more.click();
    await page.locator("nav.rail button", { hasText: "Connectors" }).click();
    await page.getByRole("button", { name: "Chat", exact: true }).waitFor({ timeout: 10000 });
    for (const view of ["Automations", "Personal"]) {
      await page.locator("nav.rail button", { hasText: view }).click();
      await page.getByRole("button", { name: "Chat", exact: true }).waitFor({ timeout: 10000 });
    }
    await page.getByLabel("Add something about you").waitFor({ timeout: 10000 });
    check((await page.getByRole("button", { name: "Wipe everything" }).count()) === 0, "the web app offered Wipe");
    console.log("automations, personal and connectors render");

    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await page.getByText("Change settings and the API key there.").waitFor();
    check((await page.getByLabel("API key").count()) === 0, "the web app offered to set the key");
    await page.getByText("0 calls sent off-device this week").waitFor();
    await page.getByText("No automation is on, so nothing is due.").waitFor();
    check(
      (await page.locator("section.settings").getByRole("switch").count()) === 0 &&
        (await page.getByRole("button", { name: "Open data folder" }).count()) === 0,
      "the web app offered to change Privacy & data",
    );
    console.log("settings: Defaults, Behavior, Privacy & data and Background read-only");

    const stores = await page.evaluate(async () => ({
      local: localStorage.length,
      session: sessionStorage.length,
      cookie: document.cookie,
      idb: (await indexedDB.databases()).length,
    }));
    console.log(`browser stores: ${JSON.stringify(stores)}`);
    check(
      stores.local === 0 && stores.session === 0 && stores.cookie === "" && stores.idb === 0,
      "the web app kept something in browser storage",
    );
    check((await context.cookies()).length === 0, "the web app set a cookie");

    const commands = STATE.calls.map((c) => c.command);
    for (const want of ["get_settings", "get_home_layout", "get_home_slot", "send_chat", "get_pulse", "pulse_act", "pulse_image"]) {
      check(commands.includes(want), `the desktop never got ${want} (${commands.join(", ")})`);
    }
    check(
      STATE.calls.every((c) => c.auth === `Bearer ${CODE}` && c.method === "POST"),
      "a command went without the pairing code",
    );
    console.log(`the desktop got ${STATE.calls.length} command(s): ${[...new Set(commands)].join(", ")}`);

    await page.reload();
    await page.getByLabel("Pairing code").waitFor({ timeout: 30000 });
    console.log("a reload asks to pair again");
    console.log("web smoke ok");
  } finally {
    await browser.close();
    for (const res of STATE.streams) res.end();
    server.close();
  }
}

main().catch((err) => {
  console.error(err.message);
  process.exit(1);
});
