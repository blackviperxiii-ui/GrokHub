#!/usr/bin/env node
// Order 0.173: Code editor find panel in two themes.
//
//   SHOTS_OUT=/opt/cursor/artifacts/card-0-173-search npm run shot:card-0-173 --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || "/opt/cursor/artifacts/card-0-173-search");
const PORT = Number(process.env.SHOTS_PORT || 5193);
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

async function openFind(page, theme) {
  await page.addInitScript(initScript(theme));
  await page.addInitScript(`() => { try { localStorage.setItem("code.sideTab", "editor"); } catch (_) {} }`);
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Code", exact: true })
    .click();
  await sleep(600);
  await page.getByRole("tab", { name: "Editor" }).click();
  await sleep(400);
  const readme = page.getByRole("button", { name: "README.md" });
  await readme.waitFor({ timeout: 15_000 });
  await readme.click();
  await page.locator(".cm-content").waitFor({ timeout: 15_000 });
  await page.locator(".cm-content").click();
  await page.keyboard.press("Control+f");
  await page.locator(".cm-panel.cm-search").waitFor({ timeout: 5_000 });
  await page.locator('.cm-panel.cm-search input[name="search"]').fill("Demo");
  await sleep(200);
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
  for (const theme of ["ops-dark", "light"]) {
    const page = await browser.newPage({ viewport: { width: 1200, height: 900 } });
    page.on("pageerror", (err) => errors.push(`${theme}: ${err.message}`));
    await openFind(page, theme);
    const shot = join(OUT, `find-${theme}.png`);
    await page.screenshot({ path: shot, fullPage: false });
    console.log(`wrote ${shot}`);
    await page.close();
  }
  await browser.close();

  writeFileSync(
    join(OUT, "README.md"),
    `# Order 0.173 find panel shots

- find-ops-dark.png — Ops Dark with Ctrl+F open, query "Demo"
- find-light.png — Light with Ctrl+F open, query "Demo"
`,
  );

  if (child) child.kill("SIGTERM");
  if (errors.length) {
    console.error("page errors:", errors);
    process.exit(1);
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
