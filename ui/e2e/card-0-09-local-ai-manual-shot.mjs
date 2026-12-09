#!/usr/bin/env node
// Real rendered Settings → Local AI shots for Order 0.09 (manual model selector).
// Boots Vite + stubbed Tauri, overrides get_local_ai / get_privacy per state.
//
//   SHOTS_OUT=/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-09-manual-model \
//     npm run shot:card-0-09 --prefix ui

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { copyFileSync, mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(
  process.env.SHOTS_OUT ||
    "/cursor/stores/bc-2fda8179-105b-4d42-8cd4-02d15ad229ee/media/card-0-09-manual-model",
);
const ARTIFACTS = resolve("/opt/cursor/artifacts");
const PORT = Number(process.env.SHOTS_PORT || 5192);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const VITE = join(ROOT, "node_modules", "vite", "bin", "vite.js");

const CHOICES = [
  { id: "hf:google/gemma-4-E2B-it-Q4_K_M", name: "Gemma 4 E2B" },
  { id: "hf:google/gemma-4-E4B-it-Q4_K_M", name: "Gemma 4 E4B" },
];

const BASE_LOCAL = {
  config: {
    mode: "auto",
    pauseForGames: true,
    useIdleTime: true,
    throttleOnBattery: true,
    autoSwitchTooSlow: false,
    manual: {
      backend: "auto",
      ngl: null,
      ctx: null,
      threads: null,
      kv: "auto",
      idleMinutes: 10,
      caps: { rampUp: 90, normal: 80, throttle: 50 },
      neverUnload: false,
      allowApps: [],
      denyApps: [],
    },
    localModel: { selected: "" },
    ownFiles: [],
    noticeSeen: [],
    preferredModel: "",
  },
  status: {
    tier: "T2",
    model: "Gemma 4 E2B",
    state: "Normal",
    reason: "normal use",
    tokS: "about 40 tok/s",
    memory: "8 GB of GPU memory",
  },
  picker: { models: [], onThisPc: [], selected: "" },
  limits: [],
  maxThreads: 16,
  engine: {
    state: "ready",
    version: "b11602",
    sizeLabel: "",
    hint: "llama-server is ready at /home/user/.config/Loadout/bin/llama-server",
    button: "",
    progress: null,
    error: null,
  },
  draftOffer: null,
  draftOffers: [],
  draftProgress: null,
  running: {
    lines: ["Running now: nothing. The model loads with the next reply."],
    loaded: false,
    keptLoaded: false,
    dynamic: true,
    dynamicHint: "On: each task runs on the model on disk that's best at it.",
  },
  localUse: {
    on: true,
    hint: "On. While the model is loaded, small background jobs run on this computer, and chats use it when you're offline or the cloud can't answer.",
  },
  tidy: {
    on: false,
    available: true,
    hint: "Off. Your messages go to the model exactly as you type them.",
  },
  modelChoices: CHOICES,
  forcedLabel: null,
  loadError: null,
  loadingModel: false,
};

const STATES = {
  auto: {
    localAi: {
      ...BASE_LOCAL,
      config: { ...BASE_LOCAL.config, preferredModel: "" },
      forcedLabel: null,
      loadError: null,
      loadingModel: false,
    },
    privacy: null,
    focus: "settings",
  },
  manual: {
    localAi: {
      ...BASE_LOCAL,
      config: {
        ...BASE_LOCAL.config,
        preferredModel: CHOICES[1].id,
      },
      running: {
        ...BASE_LOCAL.running,
        lines: ["Running now: Gemma 4 E4B · Keep loaded."],
        loaded: true,
        keptLoaded: true,
      },
      forcedLabel: "Gemma 4 E4B",
      loadError: null,
      loadingModel: false,
    },
    privacy: null,
    focus: "settings",
  },
  loading: {
    localAi: {
      ...BASE_LOCAL,
      config: {
        ...BASE_LOCAL.config,
        preferredModel: CHOICES[1].id,
      },
      forcedLabel: null,
      loadError: null,
      loadingModel: true,
    },
    privacy: null,
    focus: "settings",
  },
  "local-chip": {
    localAi: {
      ...BASE_LOCAL,
      config: {
        ...BASE_LOCAL.config,
        preferredModel: CHOICES[1].id,
      },
      running: {
        ...BASE_LOCAL.running,
        lines: ["Running now: Gemma 4 E4B · Keep loaded."],
        loaded: true,
        keptLoaded: true,
      },
      forcedLabel: "Gemma 4 E4B",
      loadError: null,
      loadingModel: false,
    },
    privacy: {
      offlineOnly: false,
      localReady: true,
      forcedLocal: "Gemma 4 E4B",
      sent: "0 calls sent off-device this week",
      sentCalls: 0,
      hosts: [],
      encrypted: true,
      encryptedNote: "Personal memory and the logs are sealed with your keyring.",
      dataFolder: "/home/user/.config/GrokHub",
      filesFolder: "/home/user/Documents/Loadout",
      canOpenFolder: true,
    },
    focus: "chat",
  },
  failed: {
    localAi: {
      ...BASE_LOCAL,
      config: {
        ...BASE_LOCAL.config,
        preferredModel: CHOICES[1].id,
      },
      forcedLabel: "Gemma 4 E4B",
      loadError: "Not enough memory to load this model.",
      loadingModel: false,
    },
    privacy: null,
    focus: "settings",
  },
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

async function openLocalAi(page) {
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await sleep(300);
  const cats = page.getByRole("navigation", { name: "Settings categories" });
  await cats.getByRole("button", { name: "AI & chat", exact: true }).click({ timeout: 15_000 });
  await sleep(200);
  const sections = page.getByRole("navigation", { name: "Settings sections" });
  await sections.getByRole("button", { name: "Local AI", exact: true }).click({ timeout: 15_000 });
  await page.getByRole("group", { name: "Local model" }).waitFor({ timeout: 15_000 });
  await page.getByRole("group", { name: "Local model" }).evaluate((el) => {
    el.scrollIntoView({ block: "center" });
  });
  await sleep(300);
}

async function shot(name, state) {
  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 } });
  const errors = [];
  page.on("pageerror", (err) => errors.push(err.message));
  await page.addInitScript(initScript("ops-dark"));
  await page.addInitScript(
    ({ localAi, privacy }) => {
      const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
      window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
        if (cmd === "get_local_ai" || cmd === "set_local_preferred") {
          return localAi;
        }
        if (privacy && cmd === "get_privacy") {
          return privacy;
        }
        return orig(cmd, args || {});
      };
    },
    { localAi: state.localAi, privacy: state.privacy },
  );
  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });

  mkdirSync(OUT, { recursive: true });
  mkdirSync(ARTIFACTS, { recursive: true });

  let path;
  if (state.focus === "chat") {
    await page.getByRole("button", { name: "Chat", exact: true }).click();
    await sleep(400);
    await page.getByRole("button", { name: /^Local:/ }).waitFor({ timeout: 15_000 });
    path = join(OUT, `state-${name}.png`);
    await page.screenshot({ path, fullPage: false });
  } else {
    await openLocalAi(page);
    path = join(OUT, `state-${name}.png`);
    const panel = page.locator("section.local-ai");
    await panel.waitFor({ timeout: 15_000 });
    await panel.screenshot({ path });
  }

  const artifact = join(ARTIFACTS, `local-ai-manual-${name}.png`);
  copyFileSync(path, artifact);
  if (errors.length) {
    writeFileSync(join(OUT, `state-${name}-errors.txt`), errors.join("\n"));
  }
  console.log(`wrote ${path}`);
  console.log(`wrote ${artifact}`);
  await browser.close();
  return { name, path, artifact, errors };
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
  const manifest = [];
  try {
    for (const [name, state] of Object.entries(STATES)) {
      manifest.push(await shot(name, state));
    }
    // Keep legacy before/after names pointing at Auto vs manual pick.
    copyFileSync(join(OUT, "state-auto.png"), join(OUT, "before.png"));
    copyFileSync(join(OUT, "state-manual.png"), join(OUT, "after.png"));
    copyFileSync(join(OUT, "state-auto.png"), join(ARTIFACTS, "local-ai-manual-before.png"));
    copyFileSync(join(OUT, "state-manual.png"), join(ARTIFACTS, "local-ai-manual-after.png"));
    writeFileSync(
      join(OUT, "manifest.json"),
      JSON.stringify(
        {
          kind: "real-vite-playwright",
          theme: "ops-dark",
          states: Object.keys(STATES),
          files: manifest,
        },
        null,
        2,
      ) + "\n",
    );
  } finally {
    if (child) child.kill("SIGTERM");
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
