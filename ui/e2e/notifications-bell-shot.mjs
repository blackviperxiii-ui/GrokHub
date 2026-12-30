#!/usr/bin/env node
// Layout proof for the Notifications bell and the toast stack.
//
// Boots the stubbed shell in Chromium, raises real notices through the same
// events the desktop sends, and at each window size checks that toasts sit in
// the bottom-right corner clear of the bell and the composer's Send button,
// and that opening the bell or the Activity list leaves nothing floating over
// it. Writes a PNG per step and metrics.json; exits nonzero when a check fails.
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

const { chromium } = createRequire(import.meta.url)("playwright");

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

async function run() {
  mkdirSync(OUT, { recursive: true });
  const vite = await startVite();
  const failures = [];
  const metrics = [];
  const check = (size, what, ok) => {
    if (!ok) failures.push(`${size}: ${what}`);
  };
  let browser;
  try {
    // CHROMIUM_PATH picks a system Chromium when Playwright's own is not installed.
    browser = await chromium.launch(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {});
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
      check(size.name, "the menu takes the keyboard", await menu.evaluate((el) => el === document.activeElement));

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
  writeFileSync(join(OUT, "metrics.json"), JSON.stringify({ metrics, failures }, null, 2));
  for (const row of metrics) {
    const gap = (box) => (box ? `right ${row.size.split("-").at(-1).split("x")[0] - box.right}px bottom ${row.size.split("x").at(-1) - box.bottom}px` : "missing");
    console.log(`${row.size}: toasts on Home ${gap(row.stack)}; in Chat ${gap(row.chatStack)}, Send top ${row.send?.y}`);
  }
  if (failures.length > 0) {
    console.error(`FAILED (${failures.length})\n  ${failures.join("\n  ")}`);
    process.exit(1);
  }
  console.log(`ok: ${VIEWPORTS.length} sizes, shots in ${OUT}`);
}

await run();
