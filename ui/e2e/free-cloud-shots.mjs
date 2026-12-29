#!/usr/bin/env node
// The free cloud lane at laptop, 1080p, 1440p and ultrawide sizes: the once-only
// question, the switch in Settings and the Free pill with its tip. Fails when
// one of them is cut off or makes the page scroll sideways.
//
//   SHOTS_OUT=/tmp/free-cloud node ui/e2e/free-cloud-shots.mjs
// SHOTS_CHROMIUM names a browser when Playwright has none of its own.

import { spawn } from "node:child_process";
import { mkdirSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");
const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || "/tmp/free-cloud");
const PORT = Number(process.env.SHOTS_PORT || 5197);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const SIZES = [
  [1280, 720],
  [1366, 768],
  [1920, 1080],
  [2560, 1440],
  [3440, 1440],
];
const LINE = {
  kind: "modelLine",
  text: "GLM 5.2",
  model: "z-ai/glm-5.2:free",
  place: "free",
  reason: "cost:free_local_cold",
  why: "",
  savedTokens: 3400,
};
const issues = [];

async function up() {
  try {
    return (await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) })).ok;
  } catch {
    return false;
  }
}

/** Notes when `target` isn't wholly on screen, or the page scrolls sideways. */
async function check(page, name, target) {
  const { width, height } = page.viewportSize();
  const box = await target.boundingBox();
  if (!box) issues.push(`${name}: not shown`);
  else if (box.x < 0 || box.y < 0 || box.x + box.width > width || box.y + box.height > height)
    issues.push(`${name}: off screen ${JSON.stringify(box)}`);
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  if (wide > 0) issues.push(`${name}: scrolls sideways by ${wide}px`);
}

const shot = (page, name) => page.screenshot({ path: join(OUT, `${name}.png`) });
const view = (page, name) =>
  page.getByRole("navigation", { name: "Views" }).getByRole("button", { name, exact: true });

async function size(browser, [width, height]) {
  const at = `${width}x${height}`;
  const context = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 2 });
  const page = await context.newPage();
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript((line) => {
    window.__GROKHUB_FREE_CLOUD_ASK__ = "now";
    window.__GROKHUB_MODEL_LINE__ = line;
  }, LINE);
  await page.goto(ORIGIN, { waitUntil: "load", timeout: 60_000 });

  await page.getByRole("button", { name: /notification/i }).first().click();
  const question = page.getByText("Use free cloud models?");
  await question.waitFor({ timeout: 30_000 });
  await check(page, `${at} question`, question);
  await shot(page, `question-${at}`);
  await page.getByRole("button", { name: "Yes", exact: true }).click();
  await question.waitFor({ state: "detached" });
  await page.keyboard.press("Escape");

  await view(page, "Chat").click();
  const box = page.locator("textarea").first();
  await box.fill("What is a monad?");
  await box.press("Enter");
  const pill = page.locator(".route-pill").last();
  await pill.waitFor();
  await pill.focus();
  const tip = page.getByRole("tooltip").filter({ hasText: "frontier" }).last();
  await tip.waitFor();
  await check(page, `${at} pill`, pill);
  await check(page, `${at} tip`, tip);
  await shot(page, `pill-${at}`);

  await view(page, "Settings").click();
  const tabs = page.getByRole("navigation", { name: "Settings categories" }).getByRole("button");
  const section = page
    .getByRole("navigation", { name: "Settings sections" })
    .getByRole("button", { name: "AI models" });
  await tabs.first().waitFor();
  for (let i = 0; i < (await tabs.count()) && (await section.count()) === 0; i++) await tabs.nth(i).click();
  await section.click();
  const toggle = page.getByRole("switch", { name: "Use free cloud models to save cost" });
  await toggle.scrollIntoViewIfNeeded();
  await check(page, `${at} switch`, toggle);
  if (!(await toggle.isChecked())) issues.push(`${at} switch: off by default`);
  await shot(page, `settings-${at}`);
  await context.close();
  console.log(`${at} done`);
}

mkdirSync(OUT, { recursive: true });
const vite = spawn(
  process.execPath,
  [join(ROOT, "node_modules", "vite", "bin", "vite.js"), "--host", "127.0.0.1", "--port", String(PORT)],
  { cwd: ROOT, stdio: "ignore", env: { ...process.env, BROWSER: "none" } },
);
try {
  for (let i = 0; i < 60 && !(await up()); i++) await new Promise((r) => setTimeout(r, 500));
  const browser = await chromium.launch({ executablePath: process.env.SHOTS_CHROMIUM || undefined });
  for (const one of SIZES) await size(browser, one);
  await browser.close();
} finally {
  vite.kill();
}
for (const issue of issues) console.error(issue);
if (issues.length > 0) process.exitCode = 1;
else console.log("no layout problems");
