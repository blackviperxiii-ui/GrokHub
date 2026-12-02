#!/usr/bin/env node
// Hallmark before/after: Settings → Error reports (Order 0.098).
// Before = Help & updates without Error reports (About + Labs only).
// After = Error reports page with a redacted sample row.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media \
//     node ui/e2e/error-reports-hallmark-shot.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media",
);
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

/** Hide Error reports from Settings nav for the before shot. */
const HIDE_ERROR_REPORTS = `
(() => {
  const strip = () => {
    for (const btn of document.querySelectorAll("button")) {
      const t = (btn.textContent || "").replace(/\\s+/g, " ").trim();
      if (t === "Error reports") btn.remove();
    }
  };
  const obs = new MutationObserver(strip);
  obs.observe(document.documentElement, { childList: true, subtree: true });
  setInterval(strip, 50);
  strip();
})();
`;

const SAMPLE_REPORTS = `
(() => {
  const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
  window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
    if (cmd === "get_error_reports") {
      return {
        note: "Local only. Reports never include chat, prompts, or file contents. Paths, usernames, tokens and emails are redacted. Nothing is sent off this computer.",
        reports: [
          {
            id: "er-shot-1",
            fingerprint: "fp-ui",
            category: "ui",
            message: "pane died",
            stack: "[path]",
            occurredAtMs: 1732902000000,
            appVersion: "3.7.0-beta.1",
            commit: "c68b5dc8e0ea",
            os: "linux",
            arch: "x86_64",
            hardware: "8 logical CPUs",
            healAttempts: [
              { atMs: 1732902000100, action: "Reload UI pane", outcome: "healed", detail: "ok" },
            ],
            outcome: "healed",
            count: 2,
          },
        ],
      };
    }
    if (cmd === "get_error_report") {
      return {
        id: "er-shot-1",
        fingerprint: "fp-ui",
        category: "ui",
        message: "pane died",
        stack: "[path]",
        occurredAtMs: 1732902000000,
        appVersion: "3.7.0-beta.1",
        commit: "c68b5dc8e0ea",
        os: "linux",
        arch: "x86_64",
        hardware: "8 logical CPUs",
        healAttempts: [
          { atMs: 1732902000100, action: "Reload UI pane", outcome: "healed", detail: "ok" },
        ],
        outcome: "healed",
        count: 2,
      };
    }
    return orig(cmd, args || {});
  };
})();
`;

function startVite() {
  const child = spawn(
    process.execPath,
    [VITE, "--host", "127.0.0.1", "--port", String(PORT), "--strictPort"],
    {
      cwd: ROOT,
      stdio: ["ignore", "pipe", "pipe"],
      env: { ...process.env, BROWSER: "none" },
    },
  );
  return child;
}

async function openSettings(page, section) {
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Settings", exact: true })
    .click({ timeout: 15_000 });
  await sleep(400);
  await page
    .getByRole("navigation", { name: "Settings categories" })
    .getByRole("button", { name: "Help & updates", exact: true })
    .click({ timeout: 15_000 });
  await sleep(200);
  await page
    .getByRole("navigation", { name: "Settings sections" })
    .getByRole("button", { name: section, exact: true })
    .click({ timeout: 15_000 });
  await sleep(500);
  await page
    .getByRole("heading", { name: section, exact: true })
    .waitFor({ timeout: 10_000 })
    .catch(() => {});
}

async function main() {
  mkdirSync(OUT, { recursive: true });
  let child = null;
  if (!(await viteUp())) {
    child = startVite();
    for (let i = 0; i < 60; i++) {
      if (await viteUp()) break;
      await sleep(500);
    }
    if (!(await viteUp())) throw new Error("vite did not start");
  }

  const browser = await chromium.launch({ headless: true });
  const files = [];

  {
    const context = await browser.newContext({
      viewport: { width: 1280, height: 800 },
      deviceScaleFactor: 1,
    });
    const page = await context.newPage();
    await page.addInitScript(initScript("ops-dark"));
    await page.addInitScript(HIDE_ERROR_REPORTS);
    await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
    await sleep(800);
    await page.keyboard.press("Escape").catch(() => {});
    await openSettings(page, "About");
    await page.evaluate(() => {
      for (const btn of document.querySelectorAll("button")) {
        if ((btn.textContent || "").replace(/\s+/g, " ").trim() === "Error reports") {
          btn.remove();
        }
      }
    });
    await sleep(200);
    const before = join(OUT, "order-0098-error-reports-before.png");
    await page.screenshot({ path: before, fullPage: false });
    files.push(before);
    await context.close();
  }

  {
    const context = await browser.newContext({
      viewport: { width: 1280, height: 800 },
      deviceScaleFactor: 1,
    });
    const page = await context.newPage();
    await page.addInitScript(initScript("ops-dark"));
    await page.addInitScript(SAMPLE_REPORTS);
    await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
    await sleep(800);
    await page.keyboard.press("Escape").catch(() => {});
    await openSettings(page, "Error reports");
    const after = join(OUT, "order-0098-error-reports-after.png");
    await page.screenshot({ path: after, fullPage: false });
    files.push(after);
    await context.close();
  }

  await browser.close();
  if (child) child.kill("SIGTERM");

  writeFileSync(
    join(OUT, "order-0098-hallmark-checklist.md"),
    `# Hallmark checklist (Order 0.098 Error reports)

- Before: Settings → Help & updates → About, without Error reports in the nav.
- After: Settings → Error reports with a redacted local sample row (healed UI).
- Paths:
  - \`${files[0]}\`
  - \`${files[1]}\`
- Running app via Vite + mock-tauri (ops-dark, 1280×800).
`,
  );
  console.log(files.join("\n"));
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
