#!/usr/bin/env node
// Marketplace scroll check. Fills every tab with more cards than fit, turns
// the mouse wheel over the page, and fails unless the last card ends fully
// inside the page with room below it and exactly one element scrolls. A second
// pass opens every view in a short window and fails on content that is cut off
// below with nothing to scroll, or cut off sideways.
//
//   npm run marketplace-scroll --prefix ui
//
// SHOTS_OUT picks where the PNGs go; ORIGIN reuses a running dev server;
// CHROMIUM_PATH names a browser other than the one Playwright installs.

import { spawn } from "node:child_process";
import { mkdirSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { NAV_VIEWS, navButton } from "./layout-sweep.mjs";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");
const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "test-results", "marketplace-scroll"));
const PORT = Number(process.env.SHOTS_PORT || 5197);
const ORIGIN = process.env.ORIGIN || `http://127.0.0.1:${PORT}`;
const CARDS = 90;
const MIN_ROOM_BELOW = 16;

const SIZES = [
  { width: 1100, height: 720 },
  { width: 1920, height: 1080 },
  { width: 3440, height: 1440 },
  { width: 390, height: 844 },
];
const TABS = ["Plugins", "Skills", "Connectors"];
/** Every page in the rail, plus the Library list that has its own layout. */
const VIEWS = [
  ...NAV_VIEWS,
  { id: "library-artifacts", label: "Library", press: "Artifacts" },
  { id: "print-lab", label: "Print Lab" },
];

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Page-side: swaps the stub's lists for long ones. */
function fillLists(count) {
  const tauri = window.__TAURI_INTERNALS__;
  const orig = tauri.invoke;
  const many = (make) => Array.from({ length: count }, (_, i) => make(i + 1));
  const skills = many((i) => ({
    name: `skill-${i}`,
    description: "Sample skill that keeps notes and branches tidy.",
    trigger: `Use skill ${i}.`,
    source: "user",
    folder: `/home/user/skills/skill-${i}`,
    on: true,
  }));
  const connectors = many((i) => ({
    name: `connector-${i}`,
    status: "connected",
    tools: 0,
    error: "",
    detail: `https://example.com/mcp/${i}`,
    account: "",
    needsSignIn: false,
    tokenSignIn: false,
    browserSignIn: false,
    keyHint: null,
    canDisconnect: false,
    enabled: true,
    toolRows: [],
  }));
  const artifacts = many((i) => ({
    id: `artifact-${i}`,
    kind: "link",
    name: `Sample link ${i}`,
    path: `https://example.com/${i}`,
    chatId: "chat-1",
    chatTitle: "Sample chat",
    created: i,
  }));
  tauri.invoke = async (cmd, args) => {
    if (cmd === "list_chat_artifacts") return artifacts;
    if (/^print_lab_(trash|models|blender_previews)$/.test(cmd)) return [];
    if (cmd === "get_skills") return { rows: skills };
    if (cmd === "list_connectors") return connectors;
    const reply = await orig(cmd, args);
    if (cmd === "get_capabilities") return { ...reply, printLab: true };
    if (cmd !== "fetch_plugin_market") return reply;
    return {
      ...reply,
      entries: many((i) => ({
        name: `plugin-${i}`,
        version: "1.0.0",
        description: "Sample plugin that connects a service to chat.",
        source: `https://example.com/plugin-${i}.git`,
        category: "sample",
        homepage: "",
        keywords: [],
        sha: "8b2c4a6491fd388f63f5ec84e8a9e78def592e4f",
        domains: [],
      })),
    };
  };
}

/** Page-side: where the page's last box ends, and what scrolls. */
function measureTab() {
  const shell = document.querySelector(".marketplace.page-shell");
  const panel = shell.querySelector('[role="tabpanel"]');
  const cards = panel.querySelectorAll(".card");
  const page = shell.getBoundingClientRect();
  const room = (el) => Math.round(page.bottom - el.getBoundingClientRect().bottom);
  const scrolls = (el) =>
    /auto|scroll/.test(getComputedStyle(el).overflowY) && el.scrollHeight > el.clientHeight + 1;
  return {
    cards: cards.length,
    roomBelowPanel: room(panel),
    roomBelowLastCard: cards.length ? room(cards[cards.length - 1]) : null,
    pageInsideWindow: page.bottom <= window.innerHeight + 1,
    scrollers: [shell, ...shell.querySelectorAll("*")]
      .filter((el) => scrolls(el) && !el.matches("pre, textarea"))
      .map((el) => el.className || el.tagName),
    nestedScrollBoxes: [...panel.querySelectorAll(".page-shell")].filter((el) =>
      /auto|scroll/.test(getComputedStyle(el).overflowY),
    ).length,
    scrollTop: Math.round(shell.scrollTop),
    sidewaysOverflow: shell.scrollWidth - shell.clientWidth,
  };
}

/** Page-side: controls and text cut off below, with no scroller to reach them. */
function trappedContent() {
  const views = document.querySelector(".views");
  const trapped = [];
  for (const el of views.querySelectorAll("button, input, select, textarea, a[href], p, h2, h3, li")) {
    const box = el.getBoundingClientRect();
    if (box.width < 2 || box.height < 2) continue;
    if (!el.checkVisibility({ checkVisibilityCSS: true, checkOpacity: true })) continue;
    let reachable = false;
    for (let up = el.parentElement; up && up !== document.documentElement; up = up.parentElement) {
      const overflow = getComputedStyle(up).overflowY;
      if (/auto|scroll/.test(overflow) && up.scrollHeight > up.clientHeight + 1) {
        reachable = true;
        break;
      }
    }
    if (!reachable && box.bottom > window.innerHeight + 1) {
      trapped.push((el.getAttribute("aria-label") || el.textContent || el.tagName).trim().slice(0, 40));
    }
  }
  const full = [...views.querySelectorAll("*")].filter(
    (el) =>
      /auto|scroll/.test(getComputedStyle(el).overflowY) &&
      el.scrollHeight > el.clientHeight + 1 &&
      el.clientHeight > views.clientHeight * 0.6 &&
      el.checkVisibility(),
  );
  const doubled = full.filter((el) => full.some((outer) => outer !== el && outer.contains(el)));
  // Setting only overflow-y also makes the box scroll sideways, which hides
  // anything that wraps or runs out to its right.
  const sideways = [...views.querySelectorAll("*")].filter(
    (el) =>
      /auto|scroll/.test(getComputedStyle(el).overflowY) &&
      el.scrollWidth > el.clientWidth + 1 &&
      !el.matches("pre, textarea") &&
      el.checkVisibility(),
  );
  const names = (els) => els.map((el) => el.className || el.tagName);
  return { trapped, doubled: names(doubled), sideways: names(sideways) };
}

async function openApp(browser, origin, viewport) {
  const page = await browser.newPage({ viewport });
  const errors = [];
  page.on("pageerror", (err) => errors.push(err.message));
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(fillLists, CARDS);
  await page.goto(origin, { waitUntil: "networkidle", timeout: 60_000 });
  await page.keyboard.press("Escape");
  return { page, errors };
}

/** Turns the wheel over the page until it stops moving. */
async function wheelToEnd(page) {
  const { x, y } = await page.evaluate(() => {
    const box = document.querySelector(".marketplace.page-shell").getBoundingClientRect();
    return { x: box.left + box.width / 2, y: (Math.max(box.top, 0) + Math.min(box.bottom, innerHeight)) / 2 };
  });
  await page.mouse.move(x, y);
  let still = 0;
  let last = -1;
  while (still < 5) {
    await page.mouse.wheel(0, 900);
    await sleep(40);
    const top = await page.evaluate(() => document.querySelector(".marketplace.page-shell").scrollTop);
    still = top === last ? still + 1 : 0;
    last = top;
  }
}

async function checkTabs(browser, origin, outDir, failures) {
  await Promise.all(
    SIZES.map(async (size) => {
      const { page, errors } = await openApp(browser, origin, size);
      await (await navButton(page, "Marketplace")).click();
      for (const tab of TABS) {
        const at = `${tab} @ ${size.width}x${size.height}`;
        await page.getByRole("tab", { name: tab, exact: true }).click();
        await page.waitForFunction(
          (n) => document.querySelectorAll('.marketplace [role="tabpanel"] .card').length >= n,
          CARDS,
          { timeout: 15_000 },
        );
        await wheelToEnd(page);
        const got = await page.evaluate(measureTab);
        console.log(`${at} ${JSON.stringify(got)}`);
        await page.screenshot({ path: join(outDir, `${tab.toLowerCase()}-${size.width}x${size.height}.png`) });
        if (got.scrollTop <= 0) failures.push(`${at}: the wheel did not scroll the page`);
        if (!got.pageInsideWindow) failures.push(`${at}: the page runs past the window`);
        if (got.roomBelowPanel < MIN_ROOM_BELOW) failures.push(`${at}: ${got.roomBelowPanel}px below the last row`);
        if (got.scrollers.length !== 1) failures.push(`${at}: scrollers ${JSON.stringify(got.scrollers)}`);
        if (got.nestedScrollBoxes > 0) failures.push(`${at}: the tab's own page is a second scroll box`);
        if (got.sidewaysOverflow > 0) failures.push(`${at}: ${got.sidewaysOverflow}px wider than the page`);
      }
      failures.push(...errors.map((e) => `${size.width}x${size.height}: page error ${e}`));
      await page.close();
    }),
  );
}

async function checkSiblings(browser, origin, failures) {
  const { page, errors } = await openApp(browser, origin, { width: 1100, height: 520 });
  for (const view of VIEWS) {
    await (await navButton(page, view.label)).click();
    if (view.press) await page.getByRole("button", { name: view.press, exact: true }).click();
    await sleep(350);
    const { trapped, doubled, sideways } = await page.evaluate(trappedContent);
    console.log(view.id, JSON.stringify({ trapped: trapped.length, doubled, sideways }));
    if (trapped.length) failures.push(`${view.id}: cut off with no scroll: ${trapped.slice(0, 3).join(" | ")}`);
    if (doubled.length) failures.push(`${view.id}: nested full-page scrollers ${JSON.stringify(doubled)}`);
    if (sideways.length) failures.push(`${view.id}: cut off sideways ${JSON.stringify(sideways)}`);
  }
  failures.push(...errors.map((e) => `views: page error ${e}`));
  await page.close();
}

/** Runs both checks and returns what failed, one line each. */
export async function runMarketplaceScroll({ origin, outDir, browser }) {
  mkdirSync(outDir, { recursive: true });
  const failures = [];
  await Promise.all([checkTabs(browser, origin, outDir, failures), checkSiblings(browser, origin, failures)]);
  return failures;
}

async function serverUp() {
  try {
    return (await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) })).ok;
  } catch {
    return false;
  }
}

async function main() {
  const vite = (await serverUp())
    ? null
    : spawn(
        process.execPath,
        [join(ROOT, "node_modules/vite/bin/vite.js"), "--host", "127.0.0.1", "--port", String(PORT), "--strictPort"],
        { cwd: ROOT, stdio: "ignore" },
      );
  let browser;
  try {
    for (let i = 0; i < 120 && !(await serverUp()); i += 1) await sleep(500);
    browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined });
    const failures = await runMarketplaceScroll({ origin: ORIGIN, outDir: OUT, browser });
    for (const failure of failures) console.error(`FAIL ${failure}`);
    if (failures.length) process.exitCode = 1;
    else console.log("marketplace-scroll: every tab reaches its last row");
  } finally {
    await browser?.close();
    vite?.kill("SIGTERM");
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) await main();
