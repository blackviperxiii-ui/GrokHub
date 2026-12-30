#!/usr/bin/env node
// The composer's quick chips with a learned habit and a try in the row:
// one shot per desktop size, plus checks that nothing scrolls sideways and
// that the row holds still under the pointer.
//
//   SHOTS_OUT=/tmp/habit-chips node ui/e2e/habit-chips-shot.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || "/tmp/habit-chips");
const PORT = Number(process.env.SHOTS_PORT || 5197);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");
const SIZES = [
  [1280, 720],
  [1920, 1080],
  [2560, 1440],
  [3440, 1440],
];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const up = () =>
  fetch(ORIGIN, { signal: AbortSignal.timeout(1500) }).then(
    (r) => r.ok,
    () => false,
  );

function check(ok, what) {
  if (!ok) throw new Error(what);
}

const child = spawn(process.execPath, [VITE, "--host", "127.0.0.1", "--port", String(PORT)], {
  cwd: ROOT,
  stdio: "ignore",
});
let browser = null;
try {
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined });
  for (let i = 0; i < 60 && !(await up()); i++) await sleep(500);
  mkdirSync(OUT, { recursive: true });
  for (const [width, height] of SIZES) {
    const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: 2 });
    await page.addInitScript(initScript("ops-dark"));
    await page.addInitScript(() => {
      const chip = (id, label, hint, primary = false) => ({ id, label, value: `/${label}`, action: "ask", hint, primary });
      window.__chipRow = [
        chip("home-brief", "Brief me on today", "You often start here", true),
        chip("habit-morning-tidy-up", "Tidy up", "You often run this in the morning"),
        chip("habit-morning-water-plants", "Water plants", "Trying this: you sometimes run it in the morning"),
      ];
      const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
      window.__TAURI_INTERNALS__.invoke = async (cmd, args) =>
        cmd === "quick_chips" ? window.__chipRow : orig(cmd, args || {});
    });
    await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
    await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Chat", exact: true }).click();
    const row = page.locator(".composer-chips");
    const labels = () => row.locator(".quick-chips-items .quick-chip-label").allTextContents();
    await row.getByRole("button", { name: "Brief me on today", exact: true }).waitFor();
    await sleep(400);
    const layout = await page.evaluate(() => {
      const traps = [...document.querySelectorAll(".composer, .composer *")].filter((el) => {
        const y = getComputedStyle(el).overflowY;
        return (y === "auto" || y === "scroll") && el.scrollHeight > el.clientHeight + 1;
      });
      return {
        sideways: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        traps: traps.length,
      };
    });
    check(layout.sideways <= 0, `${width}: the page scrolls sideways by ${layout.sideways}px`);
    check(layout.traps === 0, `${width}: ${layout.traps} nested scroll areas in the composer`);
    // A narrow composer keeps the rest under +N, which opens over the chat.
    const more = row.locator(".composer-chip-more");
    if (await more.count()) await more.click();
    await row.getByRole("button", { name: "Tidy up", exact: true }).last().waitFor();
    await sleep(200);
    await page.screenshot({ path: join(OUT, `habit-chips-${width}x${height}.png`) });
    if (await more.count()) await more.click();

    // Pointing at the row: typing changes the row only after the pointer goes.
    const before = await labels();
    await row.getByRole("button", { name: "Brief me on today", exact: true }).hover();
    await page.evaluate(() => {
      window.__chipRow = [...window.__chipRow].reverse();
    });
    await page.locator(".composer textarea").first().focus();
    await page.keyboard.type("plan");
    await sleep(700);
    const during = await labels();
    check(during.join() === before.join(), `${width}: the row moved under the pointer: ${during}`);
    await page.mouse.move(width / 2, 200);
    await sleep(700);
    const after = await labels();
    check(after.join() === [...before].reverse().join(), `${width}: the new row never came: ${after}`);
    console.log(`${width}x${height} ok: ${before.join(" | ")} -> ${after.join(" | ")}`);
    await page.close();
  }
} finally {
  await browser?.close();
  child.kill();
}
