#!/usr/bin/env node
import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "test-results", "card-0-179"));
const PORT = Number(process.env.SHOTS_PORT || 5198);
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

  const browser = await chromium.launch({ headless: true });
  const errors = [];
  const page = await browser.newPage({ viewport: { width: 1360, height: 900 } });
  page.on("pageerror", (err) => errors.push(err.message));

  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(() => {
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "get_home" || cmd === "get_home_layout" || cmd === "home_view") {
        await new Promise((r) => setTimeout(r, 8000));
      }
      return orig(cmd, args);
    };
  });

  try {
    await page.goto(ORIGIN, { waitUntil: "domcontentloaded" });
    await page.getByRole("button", { name: /^Home/ }).click();
    const list = page.getByRole("list", { name: "Loading tiles" });
    await list.waitFor({ state: "visible", timeout: 10000 });
    const metrics = await page.evaluate(() => {
      const tiles = [...document.querySelectorAll(".home-tile.skeleton")];
      return tiles.map((t) => ({
        className: t.className,
        rect: t.getBoundingClientRect(),
        lines: [...t.querySelectorAll(".skeleton-line")].map((l) => ({
          className: l.className,
          height: l.getBoundingClientRect().height,
          width: l.getBoundingClientRect().width,
        })),
      }));
    });
    const path = join(OUT, "home-skeleton-loading.png");
    await page.screenshot({ path });
    await page.emulateMedia({ reducedMotion: "reduce" });
    const reducedAnimation = await page.evaluate(() => {
      const el = document.querySelector(".home-tile.skeleton .skeleton-line");
      return el ? getComputedStyle(el).animationName : null;
    });
    console.log(JSON.stringify({ ok: true, path, metrics, reducedAnimation, errors }));
  } finally {
    await browser.close();
    child?.kill();
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
