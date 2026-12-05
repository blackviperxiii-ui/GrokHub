#!/usr/bin/env node
// Dirty Code editor close prompt: Save / Discard / Cancel.
//
//   SHOTS_OUT=/opt/cursor/artifacts/code-dirty-close npm run shot:code-dirty-close --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || "/opt/cursor/artifacts/code-dirty-close");
const PORT = Number(process.env.SHOTS_PORT || 5191);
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
  const page = await browser.newPage({ viewport: { width: 1200, height: 900 } });
  const errors = [];
  page.on("pageerror", (err) => errors.push(err.message));
  await page.addInitScript(initScript("ops-dark"));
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
  await page.keyboard.type("DIRTY ");
  await page.getByText("· unsaved").waitFor({ timeout: 5_000 });

  await page.evaluate(() => window.__GROKHUB_CLOSE_DIRTY__?.());
  const prompt = page.getByRole("alertdialog", { name: "Save unsaved edits before closing?" });
  await prompt.waitFor({ timeout: 5_000 });
  await prompt.getByRole("button", { name: "Save" }).waitFor();
  await prompt.getByRole("button", { name: "Discard" }).waitFor();
  await prompt.getByRole("button", { name: "Cancel" }).waitFor();

  const shot = join(OUT, "code-dirty-close.png");
  await page.screenshot({ path: shot, fullPage: false });
  console.log(`wrote ${shot}`);

  await prompt.getByRole("button", { name: "Cancel" }).click();
  await prompt.waitFor({ state: "detached", timeout: 5_000 });

  // After save the shared dirty flag is clear: the harness hook must not ask.
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await page.getByText("Saved README.md.").waitFor({ timeout: 5_000 });
  await page.evaluate(() => window.__GROKHUB_CLOSE_DIRTY__?.());
  await sleep(200);
  if (await page.getByRole("alertdialog", { name: "Save unsaved edits before closing?" }).count()) {
    throw new Error("clean close still showed the prompt after save");
  }
  writeFileSync(
    join(OUT, "proof.txt"),
    [
      "dirty close: prompt shown with Save / Discard / Cancel",
      "clean close after save: no prompt",
      `screenshot: ${shot}`,
      `page errors: ${errors.length ? errors.join(" | ") : "none"}`,
    ].join("\n") + "\n",
  );

  await browser.close();
  if (child) child.kill("SIGTERM");
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
