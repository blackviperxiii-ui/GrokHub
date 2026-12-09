#!/usr/bin/env node
// Before/after shots for Order 0.154: rail tooltips on hover, focus, narrow.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-154 \
//     SHOT_MODE=before|after npm run shot:card-0-154 --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-154",
);
const PORT = Number(process.env.SHOTS_PORT || 5194);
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
  if (MODE === "before") {
    // Native title= tips are not painted by Chromium; hide our tip layer so the
    // before frames match the old chrome (focus ring / hover only).
    await page.addStyleTag({
      content: ".gh-tooltip{display:none!important;visibility:hidden!important;opacity:0!important}",
    });
  }
}

async function shotClip(page, name, clip) {
  mkdirSync(OUT, { recursive: true });
  const path = join(OUT, `${MODE}-${name}.png`);
  await page.screenshot({ path, clip });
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
  }

  const browser = await chromium.launch({ headless: true });
  try {
    // Mid width: rail labels are visually clipped, so the tip carries the name.
    {
      const page = await browser.newPage({ viewport: { width: 900, height: 800 } });
      await prep(page);
      const nav = page.getByRole("navigation", { name: "Views" });
      const chat = nav.getByRole("button", { name: "Chat" });
      const navBox = await nav.boundingBox();
      const clip = navBox
        ? {
            x: Math.max(0, navBox.x - 8),
            y: Math.max(0, navBox.y - 8),
            width: Math.min(navBox.width + 160, 420),
            height: Math.min(navBox.height + 16, 640),
          }
        : undefined;

      await chat.hover();
      if (MODE === "after") {
        await page.getByRole("tooltip", { name: "Chat" }).waitFor({ state: "visible", timeout: 3000 });
      } else {
        await sleep(200);
      }
      if (clip) await shotClip(page, "hover", clip);
      else await shotClip(page, "hover", { x: 0, y: 0, width: 420, height: 640 });

      await page.mouse.move(0, 0);
      await sleep(100);
      await chat.focus();
      if (MODE === "after") {
        await page.getByRole("tooltip", { name: "Chat" }).waitFor({ state: "visible", timeout: 3000 });
      } else {
        await sleep(200);
      }
      if (clip) await shotClip(page, "focus", clip);
      else await shotClip(page, "focus", { x: 0, y: 0, width: 420, height: 640 });
      await page.close();
    }

    // Narrow / touch width — bottom rail icons + tip above them
    {
      const page = await browser.newPage({
        viewport: { width: 390, height: 844 },
        hasTouch: true,
        isMobile: true,
      });
      await prep(page);
      const chat = page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Chat" });
      await chat.focus();
      if (MODE === "after") {
        await page.getByRole("tooltip", { name: "Chat" }).waitFor({ state: "visible", timeout: 3000 });
      } else {
        await sleep(250);
      }
      await shotClip(page, "narrow-focus", { x: 0, y: 680, width: 390, height: 164 });
      await page.close();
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
