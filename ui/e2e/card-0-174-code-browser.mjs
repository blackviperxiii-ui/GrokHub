#!/usr/bin/env node
// Order 0.174: keyboard-only Code file browser + large-folder screenshot.
//
//   SHOTS_OUT=/opt/cursor/artifacts/card-0-174-code-browser npm run shot:card-0-174 --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || "/opt/cursor/artifacts/card-0-174-code-browser");
const PORT = Number(process.env.SHOTS_PORT || 5194);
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

const MANY = Array.from({ length: 80 }, (_, i) => {
  const n = String(i + 1).padStart(3, "0");
  return { name: `file-${n}.rs`, path: `file-${n}.rs`, dir: false };
});

async function goCodeEditor(page) {
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Code", exact: true })
    .click();
  await sleep(600);
  await page.getByRole("tab", { name: "Editor" }).click();
  await sleep(400);
  await page.getByRole("tablist", { name: "Project files" }).waitFor({ timeout: 15_000 });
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
  const page = await browser.newPage({ viewport: { width: 1200, height: 900 } });
  page.on("pageerror", (err) => errors.push(err.message));

  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(`() => { try { localStorage.setItem("code.sideTab", "editor"); } catch (_) {} }`);
  await page.addInitScript((many) => {
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "code_files_list") {
        const at = String((args && args.path) || "");
        if (at === "" || at === ".") {
          return {
            path: "",
            entries: [
              { name: "src", path: "src", dir: true },
              ...many,
            ],
            more: true,
          };
        }
        if (at === "src") {
          return {
            path: "src",
            entries: [{ name: "main.rs", path: "src/main.rs", dir: false }],
            more: false,
          };
        }
      }
      return orig(cmd, args || {});
    };
  }, MANY);
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await goCodeEditor(page);

  // Keyboard-only: filter, arrow keys, Ctrl+P quick-open.
  const filter = page.getByRole("searchbox", { name: "Filter files in this folder" });
  await filter.focus();
  await filter.fill("file-001");
  await sleep(150);
  const first = page.getByRole("tab", { name: "file-001.rs" });
  await first.waitFor({ timeout: 5_000 });
  await first.focus();
  await page.keyboard.press("ArrowDown");
  // Only one match — focus stays; clear filter and arrow through the list.
  await filter.fill("");
  await sleep(150);
  const src = page.getByRole("tab", { name: "src/" });
  await src.focus();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Control+p");
  const dialog = page.getByRole("dialog", { name: "Quick open" });
  await dialog.waitFor({ state: "visible", timeout: 10_000 });
  await page.getByRole("combobox", { name: "Open a file by name" }).fill("main");
  await sleep(200);
  await page.getByRole("option", { name: "src/main.rs" }).waitFor({ timeout: 5_000 });
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "hidden", timeout: 5_000 });

  const shot = join(OUT, "large-folder-ops-dark.png");
  await page.locator(".code-browser").screenshot({ path: shot });
  console.log(`wrote ${shot}`);
  console.log("keyboard path ok: filter, ArrowDown, Ctrl+P, Escape");

  writeFileSync(
    join(OUT, "README.md"),
    `# Order 0.174 Code file browser

- large-folder-ops-dark.png — filter + breadcrumb + long folder list (\`more\` note)
- Keyboard path exercised in this script: filter, ArrowDown, Ctrl+P quick-open, Escape
`,
  );

  await browser.close();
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
