#!/usr/bin/env node
// Card 0.1963: Header mic privacy indicator + WakeWordSettings toggles in ops-dark (1200x900).
//
//   SHOTS_OUT=.../shots-01963 node e2e/card-0-1963-voice-indicator-shot.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "..", "shots-01963"));
const PORT = Number(process.env.SHOTS_PORT || 5196);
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
    if (!(await viteUp())) throw new Error(`vite did not come up on ${ORIGIN}`);
  }

  const armedState = JSON.stringify({
    micConsent: true,
    enabled: true,
    phrases: ["hey loadout", "hey grok"],
    stopPhrases: ["stop listening", "cancel"],
    routes: [],
    defaultProfile: "",
    phase: "armed",
    voiceBusy: false,
    allowInGames: false,
    gameMuted: false,
    listeningActive: true,
    available: true,
    defaultPhrases: ["hey loadout", "hey grok"],
    defaultStop: ["stop listening", "that's enough", "cancel"],
    privacy:
      "Wake listening stays on this computer. Mic access is opt-in; audio for wake matching is never sent to the cloud.",
  });

  const browser = await chromium.launch({ headless: true });
  const errors = [];
  const consoleErrors = [];

  try {
    const page = await browser.newPage({ viewport: { width: 1200, height: 900 } });
    page.on("pageerror", (err) => errors.push(err.message));
    page.on("console", (msg) => {
      if (msg.type() === "error") consoleErrors.push(msg.text());
    });
    await page.addInitScript(initScript("ops-dark"));
    await page.addInitScript((state) => {
      localStorage.setItem("grokhub-mock-wake-word", state);
    }, armedState);

    await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
    const badge = page.getByText("Mic listening locally");
    await badge.waitFor({ timeout: 15_000 });
    await sleep(300);

    const shot1 = join(OUT, "voice-privacy-indicator-ops-dark.png");
    await page.screenshot({ path: shot1, fullPage: false });
    console.log(`wrote ${shot1}`);

    // Click the privacy indicator pill to open Settings -> Local AI -> Wake word
    await badge.click();
    const wakeHeading = page.getByRole("heading", { name: "Wake word" });
    await wakeHeading.waitFor({ timeout: 15_000 });
    await wakeHeading.scrollIntoViewIfNeeded();
    await sleep(300);

    const shot2 = join(OUT, "wake-settings-ops-dark.png");
    await page.screenshot({ path: shot2, fullPage: false });
    console.log(`wrote ${shot2}`);
  } finally {
    await browser.close();
    if (child) child.kill("SIGTERM");
  }

  if (errors.length || consoleErrors.length) {
    console.error("browser errors:", { errors, consoleErrors });
    process.exit(1);
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
