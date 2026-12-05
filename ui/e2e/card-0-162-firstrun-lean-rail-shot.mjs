#!/usr/bin/env node
// Shots for Order 0.162: lean Core+You rail and the one-screen first-run.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-162 \
//     npm run shot:card-0-162 --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-162",
);
const PORT = Number(process.env.SHOTS_PORT || 5192);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");

const THEMES = ["ops-dark", "light", "oled-black"];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

async function boot(page, theme, { firstRun = false } = {}) {
  await page.addInitScript(initScript(theme));
  await page.addInitScript(
    ({ firstRun }) => {
      const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
      window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
        if (cmd === "get_shell_update_phase") return { kind: "idle" };
        if (cmd === "get_capabilities") {
          const caps = await orig(cmd, args || {});
          return { ...caps, autoSetup: true, localAi: true };
        }
        if (cmd === "auto_setup") {
          const reply = await orig(cmd, args || {});
          return {
            ...reply,
            firstRun,
            textSize: 100,
            question: null,
            summary: false,
            made: [],
            offered: [],
            note: null,
            rows: [],
            said: null,
          };
        }
        return orig(cmd, args || {});
      };
    },
    { firstRun },
  );
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  if (!firstRun) await page.keyboard.press("Escape").catch(() => {});
  await sleep(400);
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
    for (const theme of THEMES) {
      const railPage = await browser.newPage({ viewport: { width: 1100, height: 720 } });
      await boot(railPage, theme, { firstRun: false });
      const railPath = join(OUT, `after-rail-${theme}.png`);
      await railPage.screenshot({ path: railPath, fullPage: false });
      console.log(`wrote ${railPath}`);

      await railPage.getByRole("button", { name: "More" }).click();
      await sleep(250);
      const morePath = join(OUT, `after-rail-more-${theme}.png`);
      await railPage.screenshot({ path: morePath, fullPage: false });
      console.log(`wrote ${morePath}`);
      await railPage.close();

      const firstPage = await browser.newPage({ viewport: { width: 1100, height: 720 } });
      await boot(firstPage, theme, { firstRun: true });
      await firstPage.getByRole("button", { name: "Get started" }).waitFor({ timeout: 15_000 });
      const firstPath = join(OUT, `after-firstrun-${theme}.png`);
      await firstPage.screenshot({ path: firstPath, fullPage: false });
      console.log(`wrote ${firstPath}`);
      await firstPage.close();
    }
  } finally {
    await browser.close();
    if (child) child.kill("SIGTERM");
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
