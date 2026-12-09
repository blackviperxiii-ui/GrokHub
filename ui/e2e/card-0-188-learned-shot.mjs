#!/usr/bin/env node
// Order 0.188: Settings -> Privacy & data -> Learned screenshot (before/after).
//
//   SHOT_NAME=learned-before.png SHOTS_OUT=/home/user/artifacts/card-0-188 node ui/e2e/card-0-188-learned-shot.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "test-results", "card-0-188"));
const SHOT_NAME = process.env.SHOT_NAME || "learned-after.png";
const CHECK_DETAILS = process.env.CHECK_DETAILS === "1";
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

const LEARNED_FIXTURE = {
  rows: [
    {
      key: "card:suggestion",
      title: "Suggestion cards",
      says: "You take these about 8 times in 10.",
      evidence: 10,
      sure: 54,
      stage: "suggesting",
      lastMs: 1_800_000_000_000,
    },
  ],
  singleChips: 4,
  paused: false,
  trust: {
    dials: [
      {
        area: "settings",
        label: "Settings",
        dial: "act",
        went: null,
        before: null,
        trend: "too_early",
        resting: false,
      },
      {
        area: "router",
        label: "Model choice",
        dial: "watch",
        went: null,
        before: null,
        trend: "too_early",
        resting: false,
      },
    ],
    goals: [],
    now: { quiet: false, busy: false, halted: false, gaming: false, onBattery: false },
    askingFirst: false,
    leftToday: 5,
    asks: [
      {
        key: "rule:router/chat:default/order",
        title: "Router: which model goes first for chat:default",
        why: "This area is set to offer only.",
      },
    ],
    decisions: [
      {
        atMs: 1_800_000_060_000,
        title: "Skill tidy in the morning",
        did: "Did it",
        why: "It was sure, you said yes to this before, and it can be undone.",
      },
    ],
  },
};

const MEMORY_FIXTURE = {
  global: "",
  workspace: "",
  globalPath: "/home/user/.config/nyx/memory/MEMORY.md",
  workspacePath: "/home/user/workspace/MEMORY.md",
  amr: true,
  writesOn: true,
  rows: [
    {
      id: "ctx-loop-1",
      text: "Verify builds with full test runs before replying",
      source: "reflected from chat",
      updated: "2026-12-02T00:00:00Z",
      proposed: false,
      paused: false,
      group: "How you like things done",
      corrects: "",
      category: "workflow",
      aliases: [],
      whySaved: "User rejects unverified edits",
      learned: "Run lint, build, and tests in one pass",
      continueLearning: "Check which command catches regressions fastest",
    },
  ],
  cleanup: null,
};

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
  await page.addInitScript(
    ({ learned, memory }) => {
      const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
      window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
        if (cmd === "get_learned") return learned;
        if (cmd === "get_memory") return memory;
        return orig(cmd, args || {});
      };
    },
    { learned: LEARNED_FIXTURE, memory: MEMORY_FIXTURE },
  );

  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await page.keyboard.press("Escape").catch(() => undefined);
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Chat", exact: true })
    .waitFor({ timeout: 15_000 });

  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("button", { name: "Settings", exact: true })
    .click();
  await page.getByRole("button", { name: "Privacy & safety" }).click();
  await page.getByRole("button", { name: "Privacy & data" }).click();

  const learnedGroup = page.getByRole("group", { name: "What the app learned" });
  await learnedGroup.getByRole("heading", { name: "How far it may go" }).waitFor({
    state: "visible",
    timeout: 15_000,
  });
  await learnedGroup.getByRole("heading", { name: "Waiting for your yes" }).waitFor({
    state: "visible",
    timeout: 15_000,
  });

  if (CHECK_DETAILS) {
    const details = learnedGroup.locator("details.learned-details");
    await details.waitFor({ state: "visible", timeout: 5_000 });
    const isOpen = await details.evaluate((el) => el.open);
    if (isOpen) throw new Error("Expected details.learned-details to start closed");
  }

  await learnedGroup.getByRole("heading", { name: "How far it may go" }).evaluate((el) => {
    el.scrollIntoView({ block: "start" });
  });
  await sleep(150);

  const shot = join(OUT, SHOT_NAME);
  await page.screenshot({ path: shot, fullPage: false });

  await browser.close();
  if (child) child.kill("SIGTERM");

  if (errors.length) {
    console.error("page errors:", errors);
    process.exit(1);
  }
  console.log(JSON.stringify({ ok: true, shot, errors }));
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
