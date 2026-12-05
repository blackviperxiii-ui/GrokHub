#!/usr/bin/env node
// Before/after shots for Order 0.139: Best lineup panel at top of AI models.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-139 \
//     SHOT_MODE=before|after npm run shot:card-0-139 --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-139",
);
const PORT = Number(process.env.SHOTS_PORT || 5191);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");
const MODE = process.env.SHOT_MODE === "after" ? "after" : "before";

const LINEUP = {
  ids: ["g12", "zimg"],
  // Before: trailing period after a role that already ends with "." → "..".
  line: "2 models, 8.1 GB in all. Speed: Gemma 4 E2B (downloaded) · Everyday: Gemma 4 12B · Performance: Everyday is already the strongest model that runs well here. · Image: Z-Image Turbo pictures · Video: No video model fits this PC..",
  roles: [
    "Speed: Gemma 4 E2B (downloaded)",
    "Everyday: Gemma 4 12B",
    "Performance: Everyday is already the strongest model that runs well here.",
    "Image: Z-Image Turbo pictures",
    "Video: No video model fits this PC.",
  ],
};

const LIBRARY = {
  tabs: [
    {
      label: "Chat",
      rows: [
        {
          id: "e2b",
          name: "Gemma 4 E2B",
          line: "Gemma 4 E2B · 3.2 GB · Fits this PC · General chat",
          useCase: "General chat",
          about: "Quick chats.",
          state: "inUse",
        },
        {
          id: "g12",
          name: "Gemma 4 12B",
          line: "Gemma 4 12B · 6.9 GB · Fits this PC · General chat",
          useCase: "General chat",
          about: "Longer tasks.",
          state: "download",
        },
      ],
      empty: null,
      all: { ids: ["g12"], line: "1 model, 6.9 GB." },
    },
    { label: "Drafts", rows: [], empty: null, all: null },
    { label: "Image", rows: [], empty: "No image models yet.", all: null },
    { label: "Voice", rows: [], empty: "No voice models yet.", all: null },
    { label: "Other", rows: [], empty: "Nothing here yet.", all: null },
  ],
  lineup: LINEUP,
  everything: { ids: ["g12", "zimg"], line: "2 models, 8.1 GB in all." },
  status: { job: null, queued: 0, message: null, errors: {}, running: false },
  retired: [],
  notices: [],
};

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

async function shot(viewport, name) {
  const browser = await chromium.launch({ headless: true });
  // Open Settings at a mid size so Local AI is reachable, then shrink.
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  const errors = [];
  page.on("pageerror", (err) => errors.push(err.message));
  await page.addInitScript(initScript("ops-dark"));
  const library =
    MODE === "after"
      ? {
          ...LIBRARY,
          lineup: {
            ...LINEUP,
            line: "2 models, 8.1 GB in all. Speed: Gemma 4 E2B (downloaded) · Everyday: Gemma 4 12B · Performance: Everyday is already the strongest model that runs well here. · Image: Z-Image Turbo pictures · Video: No video model fits this PC.",
          },
        }
      : LIBRARY;
  await page.addInitScript(
    ({ library }) => {
      const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
      window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
        if (
          cmd === "get_model_library" ||
          cmd === "download_models" ||
          cmd === "remove_library_model" ||
          cmd === "remove_retired_model"
        ) {
          return library;
        }
        return orig(cmd, args || {});
      };
    },
    { library },
  );
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  // ModelLibrary (Chat / Drafts / Image / Voice / Other) lives under
  // Settings → Local AI → Download models.
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await sleep(300);
  const cats = page.getByRole("navigation", { name: "Settings categories" });
  await cats.getByRole("button", { name: "AI & chat", exact: true }).click({ timeout: 15_000 });
  await sleep(200);
  const sections = page.getByRole("navigation", { name: "Settings sections" });
  await sections.getByRole("button", { name: "Local AI", exact: true }).click({ timeout: 15_000 });
  await page.getByLabel("Download models").waitFor({ timeout: 15_000 });
  if (viewport.width !== 1100 || viewport.height !== 900) {
    await page.setViewportSize(viewport);
    await sleep(200);
  }
  await page.getByLabel("Download models").evaluate((el) => el.scrollIntoView({ block: "start" }));
  await sleep(300);
  mkdirSync(OUT, { recursive: true });
  const path = join(OUT, `${MODE}-${name}.png`);
  await page.screenshot({ path, fullPage: false });
  await browser.close();
  if (errors.length) {
    writeFileSync(join(OUT, `${MODE}-${name}-errors.txt`), errors.join("\n"));
  }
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
    if (!(await viteUp())) throw new Error(`vite did not come up on ${ORIGIN}`);
  }
  try {
    await shot({ width: 1100, height: 900 }, "wide");
    await shot({ width: 900, height: 700 }, "mid");
    await shot({ width: 800, height: 600 }, "small");
  } finally {
    if (child) child.kill("SIGTERM");
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
