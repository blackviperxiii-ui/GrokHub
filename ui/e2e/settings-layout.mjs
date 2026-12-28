#!/usr/bin/env node
// Every Settings section at laptop, 1080p, 1440p, ultrawide and narrow sizes:
// the nav sits left of the page, groups fill the page, one thing scrolls, and
// the last control can be reached.
//
//   node ui/e2e/settings-layout.mjs
//   SHOTS_OUT=/tmp/settings SHOT_SECTIONS="General,Behavior" node ui/e2e/settings-layout.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";
import { navButton } from "./layout-sweep.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = process.env.SHOTS_OUT ? resolve(process.env.SHOTS_OUT) : null;
const PORT = Number(process.env.SHOTS_PORT || 5203);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const THEME = process.env.SHOTS_THEME || "ops-dark";
const ONLY = process.env.SHOT_SECTIONS?.split(",").map((s) => s.trim());

const SIZES = [
  [390, 844],
  [640, 900],
  [900, 640],
  [1366, 768],
  [1920, 1080],
  [2560, 1440],
  [3440, 1440],
  [5120, 1440],
];
const EXPECTED_SECTIONS = 20;
/** Filled-in answers for cards that otherwise stay on "Loading…". */
const LONG_FOLDER = "/home/user/projects/a-long-folder-name/with-another-long-folder-name/inside";
const REPLIES = {
  get_pc_helpers: {
    focusHelp: true,
    windDown: false,
    autoSleepMin: 30,
    sleepChoices: [{ minutes: 0, label: "Never" }, { minutes: 30, label: "30 minutes" }],
    sleepBlind: false,
    rhythm: true,
    rhythmGames: false,
    rhythmMinutes: 120,
    rhythmSummary: "Most active in the evening.",
  },
  get_pc_files: {
    downloadsTidy: true,
    modelDrop: true,
    modelsFolder: LONG_FOLDER,
    backupNudge: true,
    importantFolders: [LONG_FOLDER, "/home/user/Documents"],
    resumeCode: true,
    codeFolders: [LONG_FOLDER],
    netLog: true,
    netDrops: 2,
    netByHour: Array.from({ length: 24 }, (_, hour) => hour % 3),
    netDown: false,
    netLastSpeedMbps: 480,
    printAlerts: true,
    printCamera: true,
    printers: [],
  },
  get_hub_mode: {
    enabled: false,
    notice: "",
    defaultOffer: "primary",
    fabrics: [],
    commissionable: 0,
    borderRouters: [],
    homeAssistant: false,
    rcpDongles: [],
    serviceInstalled: false,
    note: "",
  },
  get_voice_route: { mode: "auto", redactPii: true },
  get_storage: {
    filesLine: `Your files are in ${LONG_FOLDER}`,
    canReset: true,
    folders: [{ key: "exports", line: `Exports: ${LONG_FOLDER}/exports` }],
    models: { key: "models", line: `Local models: ${LONG_FOLDER}/models` },
    waiting: `Files are waiting in ${LONG_FOLDER}`,
    moves: [`${LONG_FOLDER} → /home/user/Documents`],
  },
};
/** Browser tabs measuring at once. */
const TABS = 3;

async function startVite() {
  const child = spawn(
    process.execPath,
    [join(ROOT, "node_modules", "vite", "bin", "vite.js"), "--host", "127.0.0.1", "--port", String(PORT), "--strictPort"],
    { cwd: ROOT, stdio: "ignore", env: { ...process.env, BROWSER: "none" } },
  );
  for (let i = 0; i < 120; i += 1) {
    if (child.exitCode !== null) throw new Error(`vite exited ${child.exitCode}`);
    const up = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) }).then((r) => r.ok, () => false);
    if (up) return child;
    await new Promise((r) => setTimeout(r, 500));
  }
  child.kill("SIGTERM");
  throw new Error(`vite did not start at ${ORIGIN}`);
}

/** Runs in the page. Returns the broken rules and the measured geometry. */
function measure() {
  const issues = [];
  const root = document.querySelector(".settings-page");
  const body = root.querySelector(".settings-body");
  const side = root.querySelector(".settings-side");
  const pane = root.querySelector(".settings-pane");
  const list = root.querySelector(".settings");
  const box = (el) => el.getBoundingClientRect();
  const wide = box(root).width > 720;

  if (root.querySelector(".page-error-actions")) issues.push("the section crashed");
  if (document.documentElement.scrollWidth > window.innerWidth + 1) issues.push("the window scrolls sideways");
  if (body.scrollWidth > body.clientWidth + 1) issues.push(`settings scroll sideways: ${body.scrollWidth} > ${body.clientWidth}`);

  const right = Math.max(0, ...[...list.children].map((el) => box(el).right));
  // The browser view has no section list.
  const single = !side || side.hasAttribute("data-single");
  if (wide && !single) {
    if (box(side).left > box(pane).left) issues.push("the section list is right of the page");
    const gap = box(list).left - box(side).right;
    if (gap < 0 || gap > 64) issues.push(`the section list is ${Math.round(gap)}px from the page`);
  }
  if (wide && box(list).width < Math.min(1360, box(pane).width) - 40) {
    issues.push(`the page uses ${Math.round(box(list).width)}px of ${Math.round(box(pane).width)}px`);
  }

  // Text cut off or pushed outside its group. The model tabs are a strip that scrolls.
  for (const el of list.querySelectorAll("button, input, select, p, h2, h3, label, .card, .settings-group")) {
    if (!el.checkVisibility() || el.closest("pre, .local-library-tabs")) continue;
    if (box(el).width > 1 && box(el).right > box(list).right + 1) {
      issues.push(`${el.tagName}.${el.className} "${el.textContent.trim().slice(0, 30)}" sticks out ${Math.round(box(el).right - box(list).right)}px`);
      break;
    }
  }

  // Cards sit side by side once two fit, and a switch ends at its card's edge.
  for (const grid of list.querySelectorAll(".settings-cards")) {
    const cards = [...grid.children].filter((el) => box(el).height > 0);
    if (cards.length > 1 && box(grid).width >= 1140 && box(cards[1]).top > box(cards[0]).top + 1) {
      issues.push(`one column of cards at ${Math.round(box(grid).width)}px`);
    }
    for (const row of grid.querySelectorAll(".toggle-row")) {
      const card = row.closest(".settings-stack > *, .settings-cards > *");
      const short = box(card).right - box(row).right;
      if (box(row).width > 0 && short > 40) issues.push(`"${row.textContent}" stops ${Math.round(short)}px short of its card`);
    }
  }

  // On a phone each value sits under its label.
  const label = list.querySelector(".settings-cards dl > dt");
  if (window.innerWidth <= 480 && label && box(label.nextElementSibling).top < box(label).bottom) {
    issues.push(`"${label.textContent}" shares a row with its value`);
  }

  // One scrollbar: the page or the body, never both.
  const scrolls = [...document.querySelectorAll(".views, .views > div, .settings-page, .settings-body, .settings-pane")].filter(
    (el) => /auto|scroll/.test(getComputedStyle(el).overflowY) && el.scrollHeight > el.clientHeight + 1,
  );
  if (scrolls.length > 1) issues.push(`double scrollbars: ${scrolls.map((el) => el.className).join(" + ")}`);

  const last = [...list.querySelectorAll("button, input, select, p, summary")].filter((el) => el.checkVisibility()).at(-1);
  if (last) {
    last.scrollIntoView({ block: "end" });
    if (box(last).bottom > window.innerHeight + 1) issues.push("the last control can't be scrolled to");
    for (const el of scrolls) el.scrollTop = 0;
  }
  const geo = { side: side && Math.round(box(side).left), list: [Math.round(box(list).left), Math.round(right)], tall: Math.round(box(list).height) };
  return { issues, geo };
}

const tabsNav = (page) => page.getByRole("navigation", { name: "Settings categories" }).getByRole("button");
const sectionsNav = (page) => page.getByRole("navigation", { name: "Settings sections" }).getByRole("button");

/** A tab on Settings with every section available, or the short page a paired browser gets. */
async function openSettings(browser, remote = false) {
  const page = await browser.newPage({ viewport: { width: 1920, height: 1080 } });
  await page.addInitScript(initScript(THEME));
  await page.addInitScript(({ remote, replies }) => {
    localStorage.setItem("nyx-show-developer-settings", "1");
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd in replies) return replies[cmd];
      const reply = await invoke(cmd, args);
      return cmd === "get_capabilities" ? { ...reply, autoSetup: true, remote } : reply;
    };
  }, { remote, replies: REPLIES });
  await page.goto(ORIGIN);
  await (await navButton(page, "Settings")).click();
  await page.locator(".settings-page .settings").waitFor();
  return page;
}

async function listSections(page) {
  const found = [];
  for (let tab = 0; tab < (await tabsNav(page).count()); tab += 1) {
    await tabsNav(page).nth(tab).click();
    for (const name of await sectionsNav(page).allTextContents()) found.push({ tab, name });
  }
  return found;
}

async function checkSection(page, { tab, name }) {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await tabsNav(page).nth(tab).click();
  await sectionsNav(page).and(page.getByRole("button", { name, exact: true })).click();
  return checkSizes(page, name);
}

async function checkSizes(page, name) {
  const rows = [];
  await page.waitForTimeout(500);
  for (const [width, height] of SIZES) {
    await page.setViewportSize({ width, height });
    await page.waitForTimeout(80);
    rows.push({ name, size: `${width}x${height}`, ...(await page.evaluate(measure)) });
    if (OUT) await page.screenshot({ path: join(OUT, `${name.replace(/\W+/g, "-").toLowerCase()}-${width}.png`) });
  }
  return rows;
}

if (OUT) mkdirSync(OUT, { recursive: true });
const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined });
const vite = await startVite();
let failed = 0;
try {
  const first = await openSettings(browser);
  const all = await listSections(first);
  if (all.length !== EXPECTED_SECTIONS) {
    failed += 1;
    console.log(`FAIL saw ${all.length} sections, expected ${EXPECTED_SECTIONS}: ${all.map((s) => s.name).join(", ")}`);
  }
  const queue = all.filter((s) => !ONLY || ONLY.includes(s.name));
  const pages = [first, ...(await Promise.all(Array.from({ length: TABS - 1 }, () => openSettings(browser))))];
  const rows = [];
  await Promise.all(
    pages.map(async (page) => {
      for (let next = queue.shift(); next; next = queue.shift()) rows.push(...(await checkSection(page, next)));
    }),
  );
  if (!ONLY) rows.push(...(await checkSizes(await openSettings(browser, true), "From a browser")));
  for (const { name, size, geo, issues } of rows) {
    if (issues.length > 0) failed += 1;
    console.log(`${issues.length ? "FAIL" : "ok  "} ${name} ${size} ${JSON.stringify(geo)} ${issues.join("; ")}`);
  }
  console.log(`${rows.length} checked, ${failed} failed`);
} finally {
  await browser.close();
  vite.kill("SIGTERM");
}
process.exit(failed > 0 ? 1 : 0);
