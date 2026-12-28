#!/usr/bin/env node
// Checks the card grids on Objectives, Updates & Drivers, Journal and History
// in a real browser with full pages of data, and saves a picture of each.
//
//   node e2e/workspace-grids.mjs
//   SHOTS_OUT=<dir> SHOTS_THEME=light node e2e/workspace-grids.mjs
//
// At every size: nothing overflows sideways, the page is the only scroll box
// and reaches its last item, cards fill the width in the expected columns, and
// cards sharing a row share a height and an action line.

import { spawn } from "node:child_process";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { chromium } from "playwright";
import { navButton } from "./layout-sweep.mjs";
import { initScript } from "./mock-tauri.mjs";

const root = resolve(import.meta.dirname, "..");
const out = resolve(process.env.SHOTS_OUT || join(root, "e2e/shots/workspace-grids"));
const port = Number(process.env.SHOTS_PORT || 5197);
const theme = process.env.SHOTS_THEME || "ops-dark";
const origin = `http://127.0.0.1:${port}`;

const SIZES = [
  { name: "narrow", width: 640, height: 900 },
  { name: "laptop", width: 1366, height: 768 },
  { name: "1080p", width: 1920, height: 1080 },
  { name: "1440p", width: 2560, height: 1440 },
  { name: "ultrawide", width: 3440, height: 1440 },
];

/** Each view's grids: the narrowest a card may get before the grid drops a
 * column, the most columns it goes to, or the page widths its columns step at. */
const VIEWS = [
  {
    id: "objectives",
    label: "Objectives",
    grids: [
      { selector: ".objectives-grid", steps: [760, 1160] },
      { selector: ".goal-cards", min: 360 },
    ],
  },
  { id: "updates", label: "Updates & Drivers", grids: [{ selector: ".updates-page .rows", min: 340, most: 4 }] },
  { id: "journal", label: "Journal", grids: [{ selector: ".journal .rows", min: 360 }] },
  { id: "history", label: "History", grids: [{ selector: ".history .rows", min: 340 }] },
];

/** Runs in the page before the app: answers the four views' reads with full data. */
function fillViews() {
  const day = 86_400_000;
  const now = Date.now();
  const goal = (id, title, detail, frac, plusOne = false) => ({ id, title, detail, frac, plusOne });
  const goals = {
    today: [{ ...goal("g1", "Elden Ring · Finish", "3 of 5 shardbearers", 0.6), prompt: "Pick up Elden Ring tonight?" }],
    mine: [
      goal("g1", "Elden Ring · Finish", "3 of 5 shardbearers", 0.6),
      goal("g2", "Old School RuneScape · 99 Fishing", "93 / 99 · 6 levels to 99", 0.94, true),
      goal("g3", "Read twelve books this year", "7 / 12", 0.58, true),
    ],
    suggested: [goal("s1", "Hades II · First clear", "", 0)],
    season: { label: "Oct to Dec 2026", done: 2, trophies: [{ ...goal("t1", "Balatro · Gold stake", "", 1), doneOn: "Nov 2" }], badges: ["Jul to Sep 2026"], badgeLine: "1 more goal for the Oct to Dec 2026 badge" },
  };
  const mission = {
    conversationId: "shot-chat", title: "Ship the release", status: "active", done: 1, total: 4, canAccept: true, accepted: false,
    steps: [
      { id: "1", text: "Write the release notes", status: "verified" },
      { id: "2", text: "Run the full test suite on Windows, macOS and Linux and read every failure", status: "attempted" },
      { id: "3", text: "Tag the build", status: "planned" },
      { id: "4", text: "Announce it", status: "planned" },
    ],
  };
  const xp = { level: 4, title: "Regular", xp: 1240, nextLevelXp: 2000, frac: 0.62, today: 40, week: { days: [true, true, false, true, false, false, false], today: 3, active: 3, target: 3, inARow: 5, played: 0, freezes: 2 } };
  const items = (n) => Array.from({ length: n }, (_, i) => ({ name: `package-${i + 1}`, from: `1.${i}.0`, to: `1.${i}.1` }));
  const updates = {
    headline: "18 updates waiting",
    driver: "Graphics driver 580.95.05",
    groups: [
      { kind: "loadout", title: "Nyx Agent", line: "Version 2.12.1 is ready to download", items: [], offer: { offer: "updateThisApp", label: "Update Nyx Agent", held: null } },
      { kind: "steam", title: "Steam games", line: "3 games have updates", items: items(3), offer: { offer: "openSteamDownloads", label: "Open Steam downloads", held: null } },
      { kind: "system", title: "System packages", line: "14 packages can update", items: items(14), offer: { offer: "updateSystem", label: "Update system", held: "Waits until your game closes." } },
      { kind: "drivers", title: "Drivers", line: "Your graphics driver is up to date", items: [], offer: null },
    ],
  };
  const question = (id, text, status, options, leaning = null) => ({
    id, question: text, status, active: true, options: options.map((label, i) => ({ id: `${id}-${i}`, label })),
    leaning, chosen: null, mission: null, boardId: null,
  });
  const journal = {
    active: [
      question("q1", "Should we ship the beta this week?", "Ready to decide", ["Ship it", "Wait a week"], "q1-0"),
      question("q2", "Which database should the sync service use, given that it has to work offline and merge later?", "Investigating", ["SQLite", "Postgres", "A plain folder of files that any tool can read"]),
      question("q3", "Move the weekly review to Friday?", "Open", []),
      question("q4", "Replace the desk lamp?", "Deferred", ["Yes", "No"]),
      question("q5", "Learn Rust or Go next?", "Open", ["Rust", "Go"]),
    ],
    history: [
      { ...question("h1", "Rename the app?", "Decided", ["Yes", "No"]), chosen: "No", mission: "shot-chat" },
      { ...question("h2", "Buy a second monitor?", "Abandoned", ["Yes", "No"]) },
      { ...question("h3", "Host the docs ourselves?", "Decided", ["Yes", "No"]), chosen: "Yes" },
    ],
  };
  const titles = ["Hangout", "Plan the garden beds for spring", "Why does the nightly build fail only on Windows when the path has a space in it?", "Trip ideas", "Fix the printer profile", "Budget for January"];
  const chats = Array.from({ length: 16 }, (_, i) => ({
    id: `c${i}`, title: titles[i % titles.length], created: now - i * day, updated: now - i * day * 0.6, pinned: i < 2, ...(i === 3 ? { project: "my-app" } : {}),
  }));
  const readOnly = ["Refactor the parser", "Old notes", "Try the new shell"].map((title, i) => ({ id: `r${i}`, title, updated: now - (i + 20) * day, source: i === 1 ? "cabin" : "cli" }));
  const lines = Array.from({ length: 24 }, (_, i) => ({ role: i % 2 ? "assistant" : "user", text: i % 2 ? "The parser reads each line twice. Read it once and pass the tokens along, and the second pass goes away. ".repeat(2) : "Why is the parser slow on large files?" }));
  const answers = {
    get_goals: () => goals,
    get_mission: () => ({ mission, xp }),
    updates_page: () => updates,
    get_journal: () => journal,
    list_chats: () => chats,
    list_read_only_chats: () => readOnly,
    view_read_only_chat: ({ id }) => ({ id, title: "Refactor the parser", lines, earlier: 12 }),
  };
  const invoke = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
  window.__TAURI_INTERNALS__.invoke = async (cmd, args) => (answers[cmd] ? answers[cmd](args || {}) : invoke(cmd, args || {}));
}

/** Runs in the page: what the layout got wrong, and each grid's column count. */
function measure({ grids, id }) {
  const issues = [];
  const page = document.querySelector(`.page-shell.${id === "updates" ? "updates-page" : id}`);
  if (page.scrollWidth > page.clientWidth + 1) issues.push(`page overflows sideways: ${page.scrollWidth} > ${page.clientWidth}`);
  for (const el of page.querySelectorAll("*")) {
    const cs = getComputedStyle(el);
    if (/auto|scroll/.test(cs.overflowY) && el.scrollHeight > el.clientHeight + 1) issues.push(`nested scroll box: ${el.className || el.tagName}`);
  }
  page.scrollTop = page.scrollHeight;
  const last = Array.from(page.children).filter((el) => el.getBoundingClientRect().height > 0).at(-1);
  const end = last.getBoundingClientRect().bottom;
  if (end > page.getBoundingClientRect().bottom + 1) issues.push(`last item ends ${Math.round(end)}px, below the page`);
  page.scrollTop = 0;

  const columns = [];
  for (const { selector, min, most = Infinity, steps } of grids) {
    const found = Array.from(document.querySelectorAll(selector)).filter((el) => el.checkVisibility());
    if (found.length === 0) issues.push(`${selector}: not on the page`);
    for (const grid of found) {
      const cs = getComputedStyle(grid);
      const width = grid.clientWidth;
      const gap = parseFloat(cs.columnGap) || 0;
      const want = steps
        ? 1 + steps.filter((step) => width >= step).length
        : Math.min(most, Math.max(1, Math.floor((width + gap) / (min + gap))));
      const got = cs.display === "grid" ? cs.gridTemplateColumns.split(" ").length : 1;
      columns.push(got);
      if (got !== want) issues.push(`${selector}: ${got} columns at ${width}px, want ${want}`);
      const rows = new Map();
      for (const card of grid.children) {
        // A card set beside two stacked ones shares no single row with them.
        if (getComputedStyle(card).gridRowStart.startsWith("span")) continue;
        const box = card.getBoundingClientRect();
        const row = rows.get(Math.round(box.top)) ?? [];
        row.push({ card, box });
        rows.set(Math.round(box.top), row);
      }
      for (const row of rows.values()) {
        const heights = row.map((c) => c.box.height);
        if (Math.max(...heights) - Math.min(...heights) > 1) issues.push(`${selector}: uneven cards ${heights.map(Math.round).join(", ")}`);
        // How far each card's last row of buttons ends above the card's own end.
        const feet = row
          .map(({ card, box }) => {
            const foot = card.querySelector(":scope > .card-buttons:last-child, :scope > .updates-foot > .card-buttons:last-child");
            return foot ? box.bottom - foot.getBoundingClientRect().bottom : null;
          })
          .filter((gapBelow) => gapBelow !== null);
        if (feet.length > 1 && Math.max(...feet) - Math.min(...feet) > 1) issues.push(`${selector}: action rows end ${feet.map(Math.round).join(", ")}px above the card end`);
      }
    }
  }
  return { issues, columns };
}

mkdirSync(out, { recursive: true });
const server = spawn(process.execPath, [join(root, "node_modules/vite/bin/vite.js"), "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
  cwd: root, stdio: "ignore", env: { ...process.env, BROWSER: "none" },
});
let browser;
let failed = 0;
try {
  for (let attempts = 0; ; attempts++) {
    if (await fetch(origin).then((res) => res.ok, () => false)) break;
    if (attempts === 59) throw new Error("Vite did not start");
    await new Promise((done) => setTimeout(done, 500));
  }
  browser = await chromium.launch({ headless: true });
  await Promise.all(SIZES.map(async (size) => {
    const page = await browser.newPage({ viewport: { width: size.width, height: size.height } });
    await page.addInitScript(initScript(theme));
    await page.addInitScript(fillViews);
    await page.goto(origin, { waitUntil: "networkidle" });
    await page.keyboard.press("Escape");
    for (const view of VIEWS) {
      await (await navButton(page, view.label)).click();
      await page.locator(`section[aria-label="${view.label}"] .card`).first().waitFor();
      if (view.id === "journal") await page.locator(".journal-history > summary").click();
      const check = async (state) => {
        // Entrance animations end first, so the picture shows the settled page.
        await page.evaluate(() =>
          Promise.all(document.getAnimations().filter((a) => a.effect?.getComputedTiming().endTime !== Infinity).map((a) => a.finished.catch(() => {}))),
        );
        const { issues, columns } = await page.evaluate(measure, view);
        failed += issues.length;
        console.log(`${issues.length ? "FAIL" : "ok  "} ${size.name} ${size.width}x${size.height} ${state}: columns ${columns.join(", ")}`);
        for (const issue of new Set(issues)) console.log(`       ${issue}`);
        await page.screenshot({ path: join(out, `${state}-${size.name}.png`) });
      };
      await check(view.id);
      if (view.id === "history") {
        await page.getByRole("button", { name: "View Refactor the parser" }).or(page.getByTitle("View Refactor the parser")).first().click();
        await page.locator(".readonly-view").waitFor();
        await check("history-transcript");
      }
    }
    await page.close();
  }));
} finally {
  await browser?.close();
  server.kill("SIGTERM");
}
if (failed > 0) {
  console.error(`workspace-grids: ${failed} problems`);
  process.exitCode = 1;
}
