#!/usr/bin/env node
// Before/after shots for Order 0.158: palette exact, synonym, and typo queries.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-158 \
//     SHOT_MODE=before|after npm run shot:card-0-158 --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-158",
);
const PORT = Number(process.env.SHOTS_PORT || 5198);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");
const MODE = process.env.SHOT_MODE === "before" ? "before" : "after";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

async function prep(page) {
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(() => {
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "get_shell_update_phase") return { kind: "idle" };
      return orig(cmd, args || {});
    };
  });
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await page.keyboard.press("Escape").catch(() => {});
}

async function openPalette(page, query) {
  await page.keyboard.press("Control+K");
  const input = page.getByLabel("Search pages and commands");
  await input.waitFor({ state: "visible", timeout: 15_000 });
  await input.fill("");
  await input.type(query, { delay: 20 });
  await sleep(200);
  const dialog = page.getByRole("dialog");
  await dialog.waitFor({ state: "visible" });
  return dialog;
}

async function shotPalette(page, name, query) {
  const dialog = await openPalette(page, query);
  mkdirSync(OUT, { recursive: true });
  const path = join(OUT, `${MODE}-${name}.png`);
  await dialog.screenshot({ path });
  console.log(`wrote ${path}`);
  await page.keyboard.press("Escape");
  await sleep(150);
}

async function main() {
  mkdirSync(OUT, { recursive: true });
  let child = null;
  if (!(await viteUp())) {
    child = spawn(process.execPath, [VITE, "--host", "127.0.0.1", "--port", String(PORT)], {
      cwd: ROOT,
      stdio: "ignore",
      env: { ...process.env, BROWSER: "none" },
    });
    for (let i = 0; i < 60; i++) {
      if (await viteUp()) break;
      await sleep(500);
    }
  }

  const browser = await chromium.launch({ headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 1100, height: 720 } });
    await prep(page);
    await shotPalette(page, "exact-halt", "Halt");
    await shotPalette(page, "synonym-feed", "feed");
    await shotPalette(page, "typo-settngs", "Settngs");
  } finally {
    await browser.close();
    if (child) child.kill("SIGTERM");
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
