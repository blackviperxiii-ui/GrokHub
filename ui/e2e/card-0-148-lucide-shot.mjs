#!/usr/bin/env node
// Before/after shots for Order 0.148: lucide icons on settings, empty, chat.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-148 \
//     SHOT_MODE=before|after npm run shot:card-0-148 --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-148",
);
const PORT = Number(process.env.SHOTS_PORT || 5198);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");
const MODE = process.env.SHOT_MODE === "after" ? "after" : "before";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

async function withBrowser(fn) {
  const browser = await chromium.launch({ headless: true });
  try {
    await fn(browser);
  } finally {
    await browser.close();
  }
}

async function pageFor(browser) {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  const errors = [];
  page.on("pageerror", (err) => errors.push(err.message));
  await page.addInitScript(initScript("ops-dark"));
  // Empty Library → Artifacts; idle shell-update so Chat can mount.
  await page.addInitScript(() => {
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "list_chat_artifacts") return [];
      if (cmd === "get_imagine") return [];
      if (cmd === "get_shell_update_phase") return { kind: "idle" };
      return orig(cmd, args || {});
    };
  });
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await page.keyboard.press("Escape").catch(() => {});
  return { page, errors };
}

async function shot(page, name) {
  mkdirSync(OUT, { recursive: true });
  const path = join(OUT, `${MODE}-${name}.png`);
  await page.screenshot({ path, fullPage: false });
  console.log(`wrote ${path}`);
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
    if (!(await viteUp())) throw new Error(`vite did not start on ${ORIGIN}`);
  }

  try {
    await withBrowser(async (browser) => {
      // Settings back control.
      {
        const { page, errors } = await pageFor(browser);
        const views = page.getByRole("navigation", { name: "Views" });
        await views.getByRole("button", { name: "Settings", exact: true }).click();
        await page.getByRole("button", { name: /Back to/i }).waitFor({ timeout: 15_000 });
        await sleep(300);
        await shot(page, "settings");
        if (errors.length) writeFileSync(join(OUT, `${MODE}-settings-errors.txt`), errors.join("\n"));
        await page.close();
      }

      // Chat composer actions (mic, attach +) and empty-ish hangout.
      {
        const { page, errors } = await pageFor(browser);
        const views = page.getByRole("navigation", { name: "Views" });
        await views.getByRole("button", { name: "Chat", exact: true }).click();
        await page.locator(".composer, .attach-plus, textarea, [contenteditable]").first().waitFor({
          timeout: 20_000,
        });
        await sleep(500);
        await shot(page, "chat-actions");
        if (errors.length) writeFileSync(join(OUT, `${MODE}-chat-actions-errors.txt`), errors.join("\n"));
        await page.close();
      }

      // Library artifacts empty state.
      {
        const { page, errors } = await pageFor(browser);
        const views = page.getByRole("navigation", { name: "Views" });
        await views.getByRole("button", { name: "Library", exact: true }).click();
        await sleep(400);
        await page.getByRole("button", { name: "Artifacts", exact: true }).click({ timeout: 15_000 });
        await page.getByText("Nothing from chats yet", { exact: false }).waitFor({ timeout: 15_000 });
        await sleep(300);
        await shot(page, "empty-state");
        if (errors.length) writeFileSync(join(OUT, `${MODE}-empty-state-errors.txt`), errors.join("\n"));
        await page.close();
      }
    });
  } finally {
    if (child) child.kill("SIGTERM");
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
