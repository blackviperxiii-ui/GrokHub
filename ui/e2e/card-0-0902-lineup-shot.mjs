#!/usr/bin/env node
// Proof shots for Order 0.0902: lineup Cancel progress, AMD Performance/Video,
// and next-action inside the completed lineup card.
//
//   SHOTS_OUT=/opt/cursor/artifacts/card-0-0902 npm run shot:card-0-0902 --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || "/opt/cursor/artifacts/card-0-0902");
const PORT = Number(process.env.SHOTS_PORT || 5192);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");

const idle = { job: null, queued: 0, message: null, errors: {}, running: false };

function baseLibrary() {
  return {
    tabs: [
      {
        label: "Chat",
        rows: [
          {
            id: "e2b",
            name: "Gemma 4 E2B",
            line: "Gemma 4 E2B · 3.2 GB · Fast · General chat",
            useCase: "General chat",
            about: "Quick chats.",
            bucket: "fast",
            state: "downloaded",
          },
          {
            id: "e4b",
            name: "Gemma 4 E4B",
            line: "Gemma 4 E4B · 5.9 GB · Fast · General chat",
            useCase: "General chat",
            about: "Everyday.",
            bucket: "fast",
            state: "downloaded",
          },
          {
            id: "g31",
            name: "Gemma 4 31B",
            line: "Gemma 4 31B · 18.5 GB · OK · General chat",
            useCase: "General chat",
            about: "Stronger answers.",
            bucket: "ok",
            state: "download",
          },
        ],
        empty: null,
        all: null,
      },
      { label: "Drafts", rows: [], empty: null, all: null },
      {
        label: "Image",
        rows: [
          {
            id: "zimg",
            name: "Z-Image Turbo",
            line: "Z-Image Turbo · 6.2 GB · Fits this PC · Pictures",
            useCase: "Pictures",
            about: "Local pictures.",
            state: "download",
          },
        ],
        empty: null,
        all: null,
      },
      { label: "Voice", rows: [], empty: null, all: null },
      { label: "Other", rows: [], empty: null, all: null },
    ],
    lineup: {
      ids: ["zimg"],
      line: "Downloads 1 model (Z-Image Turbo), 6.2 GB. Speed: Gemma 4 E2B (downloaded) · Everyday: Gemma 4 E4B (downloaded) · Performance: Gemma 4 31B · Image: Z-Image Turbo · Video: Fits, but AMD video on Windows isn't supported yet",
      roles: [
        "Speed: Gemma 4 E2B (downloaded)",
        "Everyday: Gemma 4 E4B (downloaded)",
        "Performance: Gemma 4 31B",
        "Image: Z-Image Turbo",
        "Video: Fits, but AMD video on Windows isn't supported yet",
      ],
      reason: "Picked Gemma 4 31B for AMD Radeon RX 9070 XT (16 GB VRAM).",
    },
    everything: {
      ids: ["g31", "zimg"],
      line: "2 models, 24.7 GB in all.",
      freeDisk: "480 GB free on the install drive",
    },
    status: idle,
    retired: [],
    notices: [],
  };
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function viteUp() {
  try {
    const res = await fetch(ORIGIN, { signal: AbortSignal.timeout(1500) });
    return res.ok || res.status === 404;
  } catch {
    return false;
  }
}

async function shot(library, name) {
  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  await page.addInitScript(initScript("ops-dark"));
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
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await sleep(300);
  const cats = page.getByRole("navigation", { name: "Settings categories" });
  await cats.getByRole("button", { name: "AI & chat", exact: true }).click({ timeout: 15_000 });
  await sleep(200);
  const sections = page.getByRole("navigation", { name: "Settings sections" });
  await sections.getByRole("button", { name: "Local AI", exact: true }).click({ timeout: 15_000 });
  const panel = page.getByRole("region", { name: "Best lineup for this PC" });
  await panel.waitFor({ timeout: 15_000 });
  await panel.evaluate((el) => el.scrollIntoView({ block: "start" }));
  await sleep(200);
  mkdirSync(OUT, { recursive: true });
  const path = join(OUT, `${name}.png`);
  await panel.screenshot({ path });
  await browser.close();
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
    const base = baseLibrary();
    await shot(base, "01-amd-performance-and-video");

    const downloading = structuredClone(base);
    downloading.status = {
      job: { id: "zimg", line: "Downloading Z-Image Turbo: 2.6 of 6.2 GB", pct: 42 },
      queued: 0,
      message: null,
      errors: {},
      running: true,
    };
    downloading.tabs[2].rows[0].state = "downloading";
    await shot(downloading, "02-download-cancel-progress");

    const done = structuredClone(base);
    done.lineup = {
      ids: [],
      line: "This PC has its best lineup. Speed: Gemma 4 E2B (downloaded) · Everyday: Gemma 4 E4B (downloaded) · Performance: Gemma 4 31B (downloaded) · Image: Z-Image Turbo (downloaded) · Video: Fits, but AMD video on Windows isn't supported yet",
      roles: [
        "Speed: Gemma 4 E2B (downloaded)",
        "Everyday: Gemma 4 E4B (downloaded)",
        "Performance: Gemma 4 31B (downloaded)",
        "Image: Z-Image Turbo (downloaded)",
        "Video: Fits, but AMD video on Windows isn't supported yet",
      ],
      reason: "Picked Gemma 4 31B for AMD Radeon RX 9070 XT (16 GB VRAM).",
    };
    done.everything = {
      ids: ["g31-extra"],
      line: "17 models, 321 GB in all.",
      freeDisk: "480 GB free on the install drive",
    };
    done.status = { ...idle, message: "Downloaded Z-Image Turbo pictures." };
    await shot(done, "03-lineup-next-action");

    const wont = structuredClone(done);
    wont.everything = {
      ids: [],
      line: "17 models, 321 GB in all.",
      freeDisk: "1.0 GB free on the install drive",
      blocked: "Needs 320 GB more free disk for everything that fits.",
    };
    wont.status = idle;
    await shot(wont, "04-wont-fit-disk");
  } finally {
    if (child) child.kill("SIGTERM");
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
