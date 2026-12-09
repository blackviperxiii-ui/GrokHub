#!/usr/bin/env node
// Order 0.181: keyboard-only Pulse feed navigation + shortcut sheet screenshot.
//
//   SHOTS_OUT=/home/user/artifacts/card-0-181 node ui/e2e/card-0-181-pulse-keyboard.mjs

import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { initScript } from "./mock-tauri.mjs";

const { chromium } = createRequire(import.meta.url)("playwright");

const ROOT = resolve(import.meta.dirname, "..");
const OUT = resolve(process.env.SHOTS_OUT || join(ROOT, "test-results", "card-0-181"));
const PORT = Number(process.env.SHOTS_PORT || 5195);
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

const PULSE_FIXTURE = {
  feed: [
    {
      id: "kb-post-1",
      source: "Rust Blog",
      title: "First keyboard post",
      summary: "Navigate Pulse posts with j and k, open with Enter, love with l, save with s.",
      because: "You follow Rust",
      icon: "🦀",
      why: "You follow Rust.",
      images: [],
      createdAt: Date.now() - 60_000,
      ago: "1m ago",
      link: "https://example.com/1",
      model: "",
      loved: false,
      verdict: null,
      more: "Full report details for the first post.",
      items: [],
      chips: [],
      snooze: false,
      delete: false,
      save: true,
      saved: false,
    },
    {
      id: "kb-post-2",
      source: "Release Notes",
      title: "Second keyboard post",
      summary: "Another post in the feed list.",
      because: "",
      icon: "🚀",
      why: "Harness fixture.",
      images: [],
      createdAt: Date.now() - 120_000,
      ago: "2m ago",
      link: "https://example.com/2",
      model: "",
      loved: false,
      verdict: null,
      more: "Full report details for the second post.",
      items: [],
      chips: [],
      snooze: false,
      delete: false,
      save: true,
      saved: false,
    },
  ],
  today: 2,
  note: "",
  ideas: [],
};

async function assert(cond, msg) {
  if (!cond) throw new Error(`Assertion failed: ${msg}`);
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
  await page.addInitScript((initialPulse) => {
    const state = structuredClone(initialPulse);
    const acts = [];
    window.__PULSE_ACTS__ = acts;
    const orig = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
    window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "get_pulse" || cmd === "pulse_page" || cmd === "list_pulse") {
        return structuredClone(state);
      }
      if (cmd === "pulse_act") {
        acts.push({ id: args?.id, act: args?.act });
        const post = state.feed.find((p) => p.id === args?.id);
        if (post) {
          if (args?.act === "love") post.loved = true;
          if (args?.act === "unlove") post.loved = false;
          if (args?.act === "save") post.saved = true;
        }
        return structuredClone(state);
      }
      if (cmd === "get_feed_prompt") {
        return { text: "Rust news", isDefault: false, note: "" };
      }
      return orig(cmd, args || {});
    };
  }, PULSE_FIXTURE);

  await page.goto(ORIGIN, { waitUntil: "networkidle", timeout: 60_000 });
  await page.keyboard.press("Escape").catch(() => undefined);

  // Open Pulse using keyboard only via Command palette.
  await page.keyboard.press("Control+k");
  await page.getByRole("combobox", { name: "Search pages and commands" }).fill("Pulse");
  await page.keyboard.press("Enter");

  const card1 = page.getByRole("listitem", { name: "First keyboard post" });
  const card2 = page.getByRole("listitem", { name: "Second keyboard post" });
  await card1.waitFor({ state: "visible", timeout: 15_000 });
  await card2.waitFor({ state: "visible", timeout: 15_000 });

  // Move down with j, then back up with k.
  await page.keyboard.press("j");
  await assert(await card1.evaluate((el) => document.activeElement === el), "j selects card 1");
  await page.keyboard.press("j");
  await assert(await card2.evaluate((el) => document.activeElement === el), "j moves to card 2");
  await page.keyboard.press("k");
  await assert(await card1.evaluate((el) => document.activeElement === el), "k moves back to card 1");

  // Open and collapse with Enter.
  await page.keyboard.press("Enter");
  await page.getByText("Full report details for the first post.").waitFor({ state: "visible", timeout: 5_000 });
  await page.keyboard.press("Enter");
  await page.getByText("Full report details for the first post.").waitFor({ state: "hidden", timeout: 5_000 });

  // Love with l and save with s.
  await page.keyboard.press("l");
  await sleep(100);
  const likePressed = await card1.getByRole("button", { name: "Like" }).getAttribute("aria-pressed");
  await assert(likePressed === "true", "l sets Like aria-pressed=true");

  await page.keyboard.press("s");
  await page.getByRole("status").filter({ hasText: "Saved. It's on the Saved page." }).waitFor({
    state: "visible",
    timeout: 5_000,
  });

  // Open shortcut sheet with ? and capture screenshot.
  await page.keyboard.press("?");
  const sheet = page.getByRole("dialog", { name: "Pulse keyboard shortcuts" });
  await sheet.waitFor({ state: "visible", timeout: 5_000 });
  await sleep(200);
  const shot = join(OUT, "pulse-shortcut-sheet.png");
  await page.screenshot({ path: shot, fullPage: false });

  // Close with Escape and verify focus restores to card 1.
  await page.keyboard.press("Escape");
  await sheet.waitFor({ state: "hidden", timeout: 5_000 });
  await assert(await card1.evaluate((el) => document.activeElement === el), "Escape restores focus to card 1");

  // Open Edit feed instructions and verify typing j/k/l/s/? in textarea does not fire shortcuts.
  await page.getByRole("button", { name: "Edit feed instructions" }).focus();
  await page.keyboard.press("Enter");
  const prompt = page.getByLabel("What should your feed cover?");
  await prompt.waitFor({ state: "visible", timeout: 5_000 });
  await prompt.focus();
  await page.keyboard.type("jkls?");
  await assert((await prompt.inputValue()).endsWith("jkls?"), "textarea receives typed shortcut characters");
  await assert(!(await sheet.isVisible()), "shortcut sheet stays closed while typing in textarea");
  await page.keyboard.press("Escape");

  const acts = await page.evaluate(() => window.__PULSE_ACTS__);
  await browser.close();
  if (child) child.kill("SIGTERM");

  if (errors.length) {
    console.error("page errors:", errors);
    process.exit(1);
  }
  console.log(JSON.stringify({ ok: true, shot, acts, errors }));
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
