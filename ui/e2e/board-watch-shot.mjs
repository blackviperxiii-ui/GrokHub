#!/usr/bin/env node
// Before/after shots of the Code tab board watcher (Order 0.085 S2).
// SHOTS_OUT defaults to the store media folder when that path exists.

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT || "/cursor/stores/self/media/order-0.085",
);
const PORT = Number(process.env.SHOTS_PORT || 5181);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

async function shot(mode, file) {
  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1100, height: 1400 } });
  const errors = [];
  page.on("pageerror", (err) => errors.push(err.message));
  await page.addInitScript((name) => {
    localStorage.setItem("grokhub-board-shot", name);
  }, mode);
  await page.addInitScript(initScript("ops-dark"));
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Code", exact: true })
    .click();
  await page.getByRole("tab", { name: "Settings" }).click();
  const panel = page.getByRole("region", { name: "Board watcher", exact: true });
  await panel.waitFor({ timeout: 15_000 });
  await sleep(300);
  await page.evaluate(() => {
    for (const node of document.querySelectorAll(".code-side-panel, .code, .code-tab, .views")) {
      node.style.overflow = "visible";
      node.style.maxHeight = "none";
      node.style.height = "auto";
    }
  });
  await panel.screenshot({ path: join(OUT, file) });
  const toggle = panel.getByRole("switch", { name: "Watch the board for cards assigned to mine" });
  const checked = await toggle.getAttribute("aria-checked");
  const text = await toggle.innerText();
  await browser.close();
  if (errors.length) throw new Error(errors.join("\n"));
  return { checked, text };
}

const child = spawn(process.execPath, [VITE, "--host", "127.0.0.1", "--port", String(PORT), "--strictPort"], {
  cwd: ROOT,
  stdio: "ignore",
  env: { ...process.env, BROWSER: "none" },
});

try {
  const start = Date.now();
  while (!(await viteUp())) {
    if (child.exitCode !== null) throw new Error(`vite exited ${child.exitCode}`);
    if (Date.now() - start > 60_000) throw new Error("vite did not start");
    await sleep(250);
  }
  mkdirSync(OUT, { recursive: true });
  const before = await shot("before", "before-board-watcher.png");
  const after = await shot("after", "after-board-watcher.png");
  if (before.checked !== "false" || before.text !== "Off") {
    throw new Error(`before toggle was ${before.checked} ${before.text}`);
  }
  if (after.checked !== "true" || after.text !== "On") {
    throw new Error(`after toggle was ${after.checked} ${after.text}`);
  }
  console.log(JSON.stringify({ out: OUT, before, after }));
} finally {
  child.kill("SIGTERM");
}
