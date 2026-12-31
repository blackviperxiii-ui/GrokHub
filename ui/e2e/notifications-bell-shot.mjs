#!/usr/bin/env node
// Layout proof for the Notifications bell and the toast stack.
//
// Boots the stubbed shell in Chromium, raises real notices through the same
// events the desktop sends, and at each window size checks that toasts sit in
// the bottom-right corner clear of the bell and the composer's Send button,
// and that opening the bell or the Activity list leaves nothing floating over
// it. Then it fills the bell with twelve entries and checks its size, its one
// scrolling list, which rows leave the number, the keyboard, and axe with
// contrast. Every size runs in the dark and the light theme. Writes a PNG per step and metrics.json; exits nonzero when a check fails.
//
//   node e2e/notifications-bell-shot.mjs
//   SHOTS_OUT=/tmp/bell node e2e/notifications-bell-shot.mjs
//   CHROMIUM_PATH=/usr/bin/chromium node e2e/notifications-bell-shot.mjs
//   SHOTS_SCALE=2 node e2e/notifications-bell-shot.mjs   (sharper PNGs)

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { initScript } from "./mock-tauri.mjs";

const require = createRequire(import.meta.url);
const { chromium } = require("playwright");
const AXE = require.resolve("axe-core/axe.min.js");

const ROOT = resolve(fileURLToPath(new URL("..", import.meta.url)));
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "e2e/shots/notifications-bell"));
const PORT = Number(process.env.SHOTS_PORT || 5183);
const SCALE = Number(process.env.SHOTS_SCALE || 1);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE_BIN = join(ROOT, "node_modules", "vite", "bin", "vite.js");

const VIEWPORTS = [
  { name: "laptop-1280x720", width: 1280, height: 720 },
  { name: "fhd-1920x1080", width: 1920, height: 1080 },
  { name: "qhd-2560x1440", width: 2560, height: 1440 },
  { name: "ultrawide-3440x1440", width: 3440, height: 1440 },
];

const THEMES = ["ops-dark", "light"];

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

async function viteAnswers() {
  try {
    return (await fetch(ORIGIN)).ok;
  } catch {
    return false;
  }
}

async function startVite() {
  if (!existsSync(VITE_BIN)) throw new Error(`vite binary missing at ${VITE_BIN}; run npm ci --prefix ui first`);
  const child = spawn(process.execPath, [VITE_BIN, "--host", "127.0.0.1", "--port", String(PORT), "--strictPort"], {
    cwd: ROOT,
    stdio: "ignore",
    env: { ...process.env, BROWSER: "none" },
  });
  for (let i = 0; i < 240; i++) {
    if (child.exitCode !== null) throw new Error(`vite exited ${child.exitCode}`);
    if (await viteAnswers()) return child;
    await sleep(250);
  }
  child.kill("SIGTERM");
  throw new Error(`vite did not become ready at ${ORIGIN}`);
}

/** Sends a shell event to the page, the way the desktop would. */
function emit(page, event, payload) {
  return page.evaluate(
    ([name, data]) => {
      // The stub never drops a listener, so dev mode's second mount leaves a
      // stale one behind: only the newest is the app's.
      const id = window.__GROKHUB_LISTENERS__?.[name]?.at(-1);
      if (id !== undefined) window.__TAURI_INTERNALS__.runCallback(id, { event: name, id, payload: data });
    },
    [event, payload],
  );
}

/** Where an element is on screen, or null when it is not there. */
async function rect(page, selector) {
  const box = await page.locator(selector).first().boundingBox().catch(() => null);
  return box && { x: box.x, y: box.y, right: box.x + box.width, bottom: box.y + box.height };
}

function overlaps(a, b) {
  return Boolean(a && b && a.x < b.right && b.x < a.right && a.y < b.bottom && b.y < a.bottom);
}

/** Every row, top to bottom: its words, its dot, and how much of it the list shows. */
function bellRows(page) {
  return page.locator(".notice-list").evaluate((list) => {
    const frame = list.getBoundingClientRect();
    return [...list.querySelectorAll("[data-notice-id]")].map((row) => {
      const box = row.getBoundingClientRect();
      const inside = Math.min(box.bottom, frame.bottom) - Math.max(box.top, frame.top);
      return {
        title: row.querySelector(".notice-title").textContent,
        unread: row.classList.contains("unread"),
        focused: row === document.activeElement,
        shown: Math.max(0, inside) / box.height,
      };
    });
  });
}

/** The bell's number, 0 when it has none. */
async function badgeCount(page) {
  const badge = page.locator(".notice-badge");
  return (await badge.count()) === 0 ? 0 : Number(await badge.innerText());
}

/** Twelve unread entries in a fresh window: size, scrolling, seen, keyboard, axe. */
async function fullBell(browser, size, theme, check) {
  const at = `${size.name} ${theme}`;
  const context = await browser.newContext({
    viewport: { width: size.width, height: size.height },
    deviceScaleFactor: SCALE,
  });
  const page = await context.newPage();
  await page.addInitScript(initScript(theme));
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await page.getByRole("button", { name: /^Notifications/ }).waitFor({ timeout: 30_000 });
  for (let i = 1; i <= 9; i++) {
    const result = i % 4 === 0 ? { error: "disk is full" } : { text: `${i} new posts` };
    await emit(page, "automations://ran", { id: `run-${i}`, name: `Morning digest ${i}`, result });
  }
  await emit(page, "update://available", { available: "9.9.9" });
  await emit(page, "workboard://auto-resume", { text: "Auto-resume stopped for the day after 3 tries." });
  await emit(page, "print-lab://notice", {
    key: "printer:failed",
    alert: "failed",
    priority: "critical",
    printer: "voron",
    title: "voron print failed",
    body: "42% · benchy.gcode",
  });
  await sleep(300);
  const total = await badgeCount(page);
  // By keyboard, the way the tooltip says.
  await page.evaluate(() => document.activeElement?.blur());
  await page.keyboard.press("Control+Shift+B");
  await page.getByRole("dialog", { name: "Notifications" }).waitFor({ timeout: 5_000 });
  await sleep(400);

  const box = await rect(page, ".notice-menu");
  const width = box.right - box.x;
  const height = box.bottom - box.y;
  const wide = Math.min(Math.max(320, size.width * 0.28), 460);
  check(at, `the panel is ${wide}px wide (is ${width})`, Math.abs(width - wide) <= 1);
  check(at, "the panel is no taller than 72% of the window or 640px", height <= Math.min(size.height * 0.72, 640) + 1);
  const first = await bellRows(page);
  const onScreen = first.filter((row) => row.shown >= 0.5).length;
  const left = await badgeCount(page);
  check(at, "twelve entries, all still dotted", first.length === 12 && total === 12 && first.every((row) => row.unread));
  check(at, "some entries are below the fold", onScreen < 12);
  check(at, `the number is the ${12 - onScreen} rows not on screen (is ${left})`, left === 12 - onScreen);
  check(at, "the newest row has the keyboard", first[0].focused);
  await page.screenshot({ path: join(OUT, `${size.name}-${theme}-4-full-bell.png`) });

  const scrollers = await page.locator(".notice-menu").evaluate((menu) =>
    [menu, ...menu.querySelectorAll("*")]
      .filter((el) => /auto|scroll/.test(getComputedStyle(el).overflowY) && el.scrollHeight > el.clientHeight)
      .map((el) => el.className),
  );
  check(at, `only the list scrolls (${scrollers})`, scrollers.join() === "notice-list");
  const sideways = await page.locator(".notice-list").evaluate((el) => el.scrollWidth > el.clientWidth);
  check(at, "nothing scrolls sideways", !sideways);

  await page.addScriptTag({ path: AXE });
  const broken = await page.evaluate(async () => {
    const found = await window.axe.run(".notice-bell");
    return found.violations.flatMap((v) => v.nodes.map((n) => `${v.id} ${n.target}`));
  });
  check(at, `axe finds nothing, contrast included (${broken})`, broken.length === 0);

  // To the last row: it is reached in full, and now every row has been seen.
  await page.keyboard.press("End");
  await sleep(300);
  await page.locator(".notice-list").evaluate((el) => el.scrollTo(0, 0));
  await sleep(200);
  for (let i = 0; i < 12; i++) {
    await page.locator("[data-notice-id]").nth(i).scrollIntoViewIfNeeded();
    await sleep(60);
  }
  const last = await bellRows(page);
  check(at, "the last row can be read in full", last[11].shown > 0.98);
  check(at, "scrolled through, the number is gone and the dots stay", (await badgeCount(page)) === 0 && last.every((r) => r.unread));

  await page.keyboard.press("Home");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Delete");
  await sleep(200);
  const after = await bellRows(page);
  check(at, "Delete takes the second row away and the next one gets the keyboard", after.length === 11 && after[1].focused && after[1].title === first[2].title);
  await page.keyboard.press("u");
  await page.getByRole("tab", { name: "Needs attention" }).click();
  await sleep(200);
  const attention = await bellRows(page);
  check(at, "Needs attention lists the unread failures", attention.length === 3 && attention.every((row) => row.unread));
  await page.screenshot({ path: join(OUT, `${size.name}-${theme}-5-needs-attention.png`) });
  // A message several lists tall is seen as soon as it fills the panel.
  await page.getByRole("tab", { name: "All" }).click();
  await page.keyboard.press("Escape");
  await emit(page, "automations://ran", { id: "long", name: "Long report", result: { error: "the disk is full again ".repeat(400) } });
  await sleep(200);
  const before = await badgeCount(page);
  await page.getByRole("button", { name: /^Notifications/ }).click();
  await sleep(400);
  const tall = await page.locator("[data-notice-id]").first().evaluate((row) => row.offsetHeight / row.parentElement.clientHeight);
  check(at, `a row ${tall.toFixed(1)} lists tall leaves the number (${before} to ${await badgeCount(page)})`, before === 1 && (await badgeCount(page)) === 0);
  await page.getByRole("tab", { name: "Needs attention" }).click();
  await page.getByRole("button", { name: "Mark all read" }).click();
  check(at, "Mark all read empties the tab", (await page.locator(".notice-empty").count()) === 1);
  await page.screenshot({ path: join(OUT, `${size.name}-${theme}-6-empty-tab.png`) });
  await context.close();
  return { size: size.name, theme, width, height, onScreen };
}

async function run() {
  mkdirSync(OUT, { recursive: true });
  const vite = await startVite();
  const failures = [];
  const metrics = [];
  const bells = [];
  const check = (size, what, ok) => {
    if (!ok) failures.push(`${size}: ${what}`);
  };
  let browser;
  try {
    // CHROMIUM_PATH picks a system Chromium when Playwright's own is not installed.
    browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
    for (const size of VIEWPORTS) bells.push(...(await Promise.all(THEMES.map((theme) => fullBell(browser, size, theme, check)))));
    for (const size of VIEWPORTS) {
      const context = await browser.newContext({
        viewport: { width: size.width, height: size.height },
        deviceScaleFactor: SCALE,
      });
      const page = await context.newPage();
      await page.addInitScript(initScript("ops-dark"));
      await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
      await page.getByRole("button", { name: /^Notifications/ }).waitFor({ timeout: 30_000 });
      const rail = page.getByRole("navigation");
      await rail.getByRole("button", { name: "Home", exact: true }).first().click();

      // A finished run, a failed run (critical: it stays), and an update that
      // goes to the bell without a toast, twice over.
      await emit(page, "automations://ran", { id: "digest", name: "Morning digest", result: { text: "3 new posts" } });
      await emit(page, "automations://ran", { id: "backup", name: "Nightly backup", result: { error: "disk is full" } });
      await emit(page, "update://available", { available: "9.9.9" });
      await emit(page, "update://available", { available: "9.9.9" });
      await page.locator(".toast-stack .toast").nth(1).waitFor({ timeout: 10_000 });
      await sleep(300);

      const view = { x: 0, y: 0, right: size.width, bottom: size.height };
      const stack = await rect(page, ".toast-stack");
      const bell = await rect(page, ".notice-toggle");
      const toasts = await page.locator(".toast-stack .toast").count();
      const badge = await page.locator(".notice-badge").innerText();
      await page.screenshot({ path: join(OUT, `${size.name}-1-toasts.png`) });
      check(size.name, "two toasts show (finished run, failed run)", toasts === 2);
      check(size.name, "the bell counts three unread, the update once", badge === "3");
      check(size.name, "the toast stack is 16px from the right edge", stack && Math.round(size.width - stack.right) === 16);
      check(size.name, "the toast stack is 16px from the bottom edge", stack && Math.round(size.height - stack.bottom) === 16);
      check(size.name, "the toast stack is 360 to 400px wide", stack && stack.right - stack.x >= 360 && stack.right - stack.x <= 400);
      check(size.name, "toasts stay clear of the bell", !overlaps(stack, bell));

      // In Chat the message box can reach that corner: the failed run's toast
      // (it stays until dismissed) must not sit on the box or its Send button.
      await rail.getByRole("button", { name: "Chat", exact: true }).first().click();
      await page.locator(".composer textarea").first().waitFor({ timeout: 15_000 });
      await sleep(600);
      const chatStack = await rect(page, ".toast-stack");
      const composer = await rect(page, ".composer");
      const send = await rect(page, ".composer button[type=submit], .composer .send, button[aria-label='Send']");
      await page.screenshot({ path: join(OUT, `${size.name}-1b-toasts-in-chat.png`) });
      check(size.name, "a toast is still showing in Chat", Boolean(chatStack));
      check(size.name, "the Send button was found", Boolean(send));
      check(size.name, "toasts stay clear of the composer's Send button", !overlaps(chatStack, send));
      check(size.name, "toasts stay clear of the message box", !overlaps(chatStack, composer));
      check(size.name, "toasts in Chat stay clear of the bell", !overlaps(chatStack, bell));

      // Opening the bell: its menu is the only thing floating.
      await page.getByRole("button", { name: /^Notifications/ }).click();
      const menu = page.getByRole("dialog", { name: "Notifications" });
      await menu.waitFor({ timeout: 5_000 });
      const menuBox = await rect(page, ".notice-menu");
      const floating = await page.locator(".toast-stack, .proactive-conversation, .creative-prompt").count();
      const updates = await menu.getByText("Version 9.9.9 is ready to install.", { exact: false }).count();
      await page.screenshot({ path: join(OUT, `${size.name}-2-bell-open.png`) });
      check(size.name, "no toast or banner while the bell is open", floating === 0);
      check(size.name, "the update is one entry in the bell", updates === 1);
      check(
        size.name,
        "the bell's menu fits the window",
        menuBox && menuBox.x >= view.x && menuBox.right <= view.right && menuBox.bottom <= view.bottom,
      );
      check(size.name, "the bell's menu hangs below the bell", menuBox && bell && menuBox.y >= bell.bottom);
      check(size.name, "the newest entry takes the keyboard", await menu.getByRole("listitem").first().evaluate((el) => el === document.activeElement));

      // Closed again: the old toasts do not come back; a new failure shows.
      await page.keyboard.press("Escape");
      await sleep(200);
      const afterClose = await page.locator(".toast-stack .toast").count();
      const bellFocused = await page.evaluate(() => document.activeElement?.classList.contains("notice-toggle"));
      await emit(page, "automations://ran", { id: "sync", name: "Photo sync", result: { error: "sign-in expired" } });
      await page.locator(".toast-stack .toast").first().waitFor({ timeout: 10_000 });
      const fresh = await page.locator(".toast-stack .toast").count();
      check(size.name, "Escape hands the keyboard back to the bell", bellFocused === true);
      check(size.name, "toasts dropped by the bell do not return", afterClose === 0);
      check(size.name, "a notice after the bell closed raises one toast", fresh === 1);

      // The Activity list hides toasts while it is open and gives them back.
      await page.getByRole("button", { name: /^Activity/ }).click();
      const list = await rect(page, ".activity-list");
      const underActivity = await page.locator(".toast-stack, .proactive-conversation, .creative-prompt").count();
      await page.screenshot({ path: join(OUT, `${size.name}-3-activity-open.png`) });
      await page.keyboard.press("Escape");
      await sleep(200);
      const back = await page.locator(".toast-stack .toast").count();
      check(size.name, "the Activity list opened", Boolean(list));
      check(size.name, "no toast or banner while the Activity list is open", underActivity === 0);
      check(size.name, "the toast returns when the Activity list closes", back === 1);

      metrics.push({ size: size.name, stack, chatStack, bell, composer, send, menu: menuBox, activityList: list, toasts, badge });
      await context.close();
    }
  } finally {
    await browser?.close();
    vite.kill("SIGTERM");
  }
  writeFileSync(join(OUT, "metrics.json"), JSON.stringify({ metrics, bells, failures }, null, 2));
  for (const row of metrics) {
    const gap = (box) => (box ? `right ${row.size.split("-").at(-1).split("x")[0] - box.right}px bottom ${row.size.split("x").at(-1) - box.bottom}px` : "missing");
    console.log(`${row.size}: toasts on Home ${gap(row.stack)}; in Chat ${gap(row.chatStack)}, Send top ${row.send?.y}`);
  }
  for (const b of bells) console.log(`${b.size} ${b.theme}: panel ${b.width}x${b.height}px, ${b.onScreen} of 12 rows on screen`);
  if (failures.length > 0) {
    console.error(`FAILED (${failures.length})\n  ${failures.join("\n  ")}`);
    process.exit(1);
  }
  console.log(`ok: ${VIEWPORTS.length} sizes, shots in ${OUT}`);
}

await run();
